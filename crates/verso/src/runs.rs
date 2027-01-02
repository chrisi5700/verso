//! Running programs, tests, builds and shells, and the panel with their
//! terminals.
//!
//! Heavy steps take their turn in the queue that agents use too, but go before
//! everything that waits there.

use crate::builds;
use crate::command::{ChooseMode, Command};
use crate::debug::{self, DebugView, Part, Plan};
use crate::frame::Edge;
use crate::reviewed::Fingerprint;
use crate::search::repo_path;
use crate::settings;
use crate::terminal::{TerminalEvent, TerminalView, palette};
use crate::theme::{self, rgb, ui};
use crate::window::{VersoWindow, command_icon, ellipsis, icon, segments, warn};
use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{
    AnyElement, Context, Entity, FontWeight, IntoElement, ParentElement, PromptLevel, Styled,
    Subscription, Task as Job, Window, div, prelude::*, svg,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use verso_agent::{Queue, READER, Step};
use verso_debug::Phase;
use verso_run::{Choice, Chosen, Kind, Spot, Task, What};
use verso_syntax::{Runnable, Runs as Found};
use verso_terminal::{Kept, Terminal};

/// The least time between drawing new output.
const PAUSE: Duration = Duration::from_millis(16);
/// How many lines an agent gets around the first problem, and from the end.
const SENT: (usize, usize) = (120, 40);
/// The colours of what Verso itself says in a terminal: blue and red.
pub(crate) const COMMAND: u8 = 4;
pub(crate) const PROBLEM: u8 = 1;

/// Has what changed drawn. It can be called from any thread.
pub(crate) type Changed = Arc<dyn Fn() + Send + Sync>;

/// The file, and what in it something was started from.
type Origin = (PathBuf, Found);

/// How to run something.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum Way {
    #[default]
    Run,
    Debug,
    /// Debug a program that already runs, by its number and with this
    /// debugger.
    Attach(u32, String),
}

#[derive(Clone)]
struct Last {
    task: Task,
    /// The modes it was made for.
    chosen: Chosen,
    origin: Option<Origin>,
}

/// What runs in one worktree, and what ran last.
#[derive(Default)]
pub(crate) struct Runs {
    all: Vec<Run>,
    current: usize,
    /// Whether the panel is visible.
    open: bool,
    last: Option<Last>,
    last_id: u64,
    /// Finds out how to run a place in the code.
    finding: Option<Job<()>>,
    /// The modes there are, for the menu.
    choices: Vec<Choice>,
    /// What the reader chose of them, and where that is kept.
    chosen: Chosen,
    kept: Option<PathBuf>,
    /// The same for the main worktree, which counts for the whole project.
    shared: Option<PathBuf>,
    reading: Option<Job<()>>,
    /// What to run once this one has configured the project.
    next: Option<(u64, Next)>,
}

type Next = Box<dyn FnOnce(&mut VersoWindow, &mut Window, &mut Context<VersoWindow>)>;

/// Where the modes of a worktree are kept.
fn modes_file(directory: &Path, root: &Path) -> PathBuf {
    let name = Fingerprint::new([root.as_os_str().as_encoded_bytes()]);
    directory.join(format!("{name}.json"))
}

fn read_modes(file: &Path) -> Option<Chosen> {
    serde_json::from_slice(&std::fs::read(file).ok()?).ok()
}

/// The last choice that was made for a project, in whichever worktree.
fn newest_modes(files: &[Option<PathBuf>]) -> Option<Chosen> {
    let files = files.iter().flatten();
    let files = files.filter_map(|file| {
        let changed = std::fs::metadata(file).ok()?.modified().ok()?;
        Some((changed, read_modes(file)?))
    });
    Some(files.max_by_key(|(changed, _)| *changed)?.1)
}

impl Runs {
    pub(crate) fn open(directory: Option<&Path>, root: &Path) -> Self {
        let kept = directory.map(|directory| modes_file(directory, root));
        let chosen = kept.as_deref().and_then(read_modes);
        Self {
            chosen: chosen.unwrap_or_default(),
            kept,
            ..Self::default()
        }
    }

    pub(crate) fn choices(&self) -> &[Choice] {
        &self.choices
    }

    pub(crate) fn chosen(&self) -> &Chosen {
        &self.chosen
    }

    fn save_modes(&self) -> std::io::Result<()> {
        for path in [&self.kept, &self.shared].into_iter().flatten() {
            if let Some(directory) = path.parent() {
                std::fs::create_dir_all(directory)?;
            }
            let temporary = path.with_extension("new");
            std::fs::write(&temporary, serde_json::to_vec(&self.chosen)?)?;
            std::fs::rename(temporary, path)?;
        }
        Ok(())
    }
}

struct Run {
    id: u64,
    task: Task,
    /// The modes it was made for.
    chosen: Chosen,
    /// Whether it is nothing to run again: a shell, or what prepares a mode.
    aside: bool,
    origin: Option<Origin>,
    debug: Option<Debugged>,
    queue: Queue,
    log: Arc<Mutex<Log>>,
    terminal: Terminal,
    view: Entity<TerminalView>,
    _events: Subscription,
    _reading: Job<()>,
}

/// What there is besides if it is debugged.
struct Debugged {
    plan: Arc<Plan>,
    view: Entity<DebugView>,
    _events: Subscription,
}

/// How a run is going. It is written on the thread that runs it.
pub(crate) struct Log {
    state: State,
    /// What was started last.
    step: String,
    passed: usize,
    failed: usize,
    /// The first line that says what went wrong.
    problem: Option<String>,
    started: Option<Instant>,
    took: Option<Duration>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum State {
    Waiting,
    Running,
    Stopped,
    /// With whether it went well.
    Ended(bool),
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn is_problem(text: &str) -> bool {
    let start = text.trim_start();
    let is = |word: &str| start.starts_with(word) || text.contains(&format!(": {word}"));
    is("error") || is("fatal error") || text.contains("panicked at") || text.contains(": Failure")
}

impl Log {
    fn new() -> Self {
        Self {
            state: State::Waiting,
            step: String::new(),
            passed: 0,
            failed: 0,
            problem: None,
            started: None,
            took: None,
        }
    }

    /// Takes in a line of output.
    pub fn read(&mut self, text: String, task: &Task) {
        let outcome = task.system.and_then(|system| system.outcome(&text));
        let problem = match outcome {
            Some(outcome) if outcome.passed => {
                self.passed += 1;
                false
            }
            Some(_) => {
                self.failed += 1;
                true
            }
            None => is_problem(&text),
        };
        if problem {
            self.problem.get_or_insert(text);
        }
    }

    /// What there is to say about the state.
    fn summary(&self, task: &Task) -> String {
        let tests = match (self.failed, self.passed) {
            (0, 0) => None,
            (0, passed) => Some(format!("{passed} passed")),
            (failed, passed) => Some(format!("{failed} failed, {passed} passed")),
        };
        let State::Ended(good) = self.state else {
            let state = match self.state {
                State::Waiting => "Waiting",
                State::Stopped => "Stopped",
                _ => "Running",
            };
            let tests = tests.map(|tests| format!(", {tests}"));
            return format!("{state}{}", tests.unwrap_or_default());
        };
        let result = tests.unwrap_or_else(|| {
            match (task.kind, good) {
                (Kind::Tests, true) => "No test ran",
                (_, true) => "Done",
                (_, false) => "Failed",
            }
            .into()
        });
        match self.took.unwrap_or_default().as_secs() {
            0 => result,
            seconds @ 1..60 => format!("{result} in {seconds} s"),
            seconds => format!("{result} in {} min {} s", seconds / 60, seconds % 60),
        }
    }
}

/// What an agent needs to see of the output, around the line with the problem.
fn excerpt(lines: &[String], problem: Option<&str>) -> String {
    let count = lines.len();
    let (around, end) = SENT;
    // Tabs are not the same on the screen.
    let same = |line: &String, other: &str| line.split_whitespace().eq(other.split_whitespace());
    let first = problem.and_then(|problem| lines.iter().position(|line| same(line, problem)));
    let first = first.unwrap_or(0).saturating_sub(2);
    let first = first.min(count.saturating_sub(around + end));
    let tail = count.saturating_sub(end).max(first);
    if first + around >= tail {
        return lines[first..].join("\n");
    }
    let head = lines[first..first + around].join("\n");
    format!("{head}\n[\u{2026}]\n{}", lines[tail..].join("\n"))
}

impl Run {
    fn is_over(&self) -> bool {
        matches!(lock(&self.log).state, State::Stopped | State::Ended(_))
    }

    fn is_shell(&self) -> bool {
        self.task.kind == Kind::Shell
    }

    /// Whether something would be lost by ending it.
    fn is_busy(&self) -> bool {
        match self.is_shell() {
            true => self.terminal.is_busy(),
            false => !self.is_over(),
        }
    }

    fn stop(&self) {
        if let Some(debug) = &self.debug {
            debug.plan.stop();
        }
        self.queue.cut(READER, Some(&self.id.to_string()));
        self.terminal.stop();
        // If it still waits, it never runs.
        if lock(&self.log).state == State::Waiting {
            self.queue.leave(READER, &self.id.to_string(), true);
        }
    }

    /// How it is going, in words, and whether it is paused.
    fn summary(&self) -> (String, bool) {
        let log = lock(&self.log);
        if let (Some(debug), State::Running) = (&self.debug, &log.state) {
            let session = debug.plan.session();
            let now = session.as_ref().and_then(debug::summary);
            return now.unwrap_or(("Building".into(), false));
        }
        (log.summary(&self.task), false)
    }

    /// The mark of a line that it was started from.
    fn mark(&self) -> Option<(&'static str, theme::Color)> {
        let state = lock(&self.log).state.clone();
        let paused = || self.summary().1;
        match state {
            State::Waiting => Some(("clock", theme::MUTED)),
            State::Running if paused() => Some(("pause", theme::PARTIAL)),
            State::Running => match &self.debug {
                Some(debug) if debug.plan.session().is_none() => Some(("hammer", theme::MUTED)),
                Some(_) => Some(("bug", theme::ADDED)),
                None => Some(("loader", theme::ACCENT)),
            },
            State::Stopped | State::Ended(_) => None,
        }
    }

    fn name(&self) -> String {
        if self.is_shell() {
            return self.terminal.title().unwrap_or(self.task.name.clone());
        }
        let about = self.task.about();
        match about.is_empty() {
            true => self.task.name.clone(),
            false => format!("{} ({about})", self.task.name),
        }
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Runs a task to its end, on a thread of its own.
struct Worker {
    task: Task,
    root: PathBuf,
    id: String,
    terminal: Terminal,
    queue: Queue,
    log: Arc<Mutex<Log>>,
    changed: Changed,
    debug: Option<Arc<Plan>>,
}

impl Worker {
    fn work(&self) {
        let end = match &self.debug {
            Some(plan) => self.debug(plan).unwrap_or_else(|problem| {
                for line in problem.lines().filter(|line| !line.trim().is_empty()) {
                    self.terminal.say(line, Some(PROBLEM));
                }
                let mut log = lock(&self.log);
                log.problem = problem.lines().next().map(String::from);
                State::Ended(false)
            }),
            None => self.run(&self.task.steps),
        };
        {
            let mut log = lock(&self.log);
            log.took = log.started.map(|started| started.elapsed());
            log.state = end;
        }
        (self.changed)();
    }

    /// Builds what there is to debug and debugs it.
    fn debug(&self, plan: &Plan) -> Result<State, String> {
        // Building is in vain without one.
        let debugger = plan.debugger(&self.task, &self.root)?;
        let built = match plan.attach {
            Some(_) => State::Ended(true),
            None => self.run(&self.task.steps_before_debugging()),
        };
        if built != State::Ended(true) {
            return Ok(built);
        }
        {
            let mut log = lock(&self.log);
            log.started.get_or_insert_with(Instant::now);
            log.state = State::Running;
            log.step = format!("{} with {}", self.task.name, debugger.name);
        }
        (self.changed)();
        let ran = plan.run(
            &debugger,
            &self.task,
            &self.root,
            &self.terminal,
            &self.log,
            &self.changed,
        );
        match plan.is_stopped() {
            true => Ok(State::Stopped),
            false => ran.map(State::Ended),
        }
    }

    fn run(&self, steps: &[verso_run::Step]) -> State {
        let mut holds = false;
        let end = self.run_steps(steps, &mut holds);
        if holds {
            self.queue.leave(READER, &self.id, true);
        }
        end
    }

    /// `holds` says whether it has its turn to use the whole computer.
    fn run_steps(&self, steps: &[verso_run::Step], holds: &mut bool) -> State {
        let Self {
            task,
            id,
            terminal,
            queue,
            log,
            changed,
            ..
        } = self;
        let shell = task.kind == Kind::Shell;
        for step in steps {
            if step.heavy && !*holds {
                lock(log).state = State::Waiting;
                changed();
                let (go, turn) = std::sync::mpsc::channel();
                let wanted = Step {
                    session: READER,
                    id: id.clone(),
                    command: step.to_string(),
                    about: String::new(),
                    root: self.root.clone(),
                };
                // Fails if it was stopped.
                queue.enter_first(wanted, move || {
                    let _ = go.send(());
                });
                *holds = true;
                if terminal.is_stopped() || turn.recv().is_err() {
                    return State::Stopped;
                }
            } else if *holds && !step.heavy {
                queue.leave(READER, id, true);
                *holds = false;
            }
            {
                let mut log = lock(log);
                log.started.get_or_insert_with(Instant::now);
                log.state = State::Running;
                log.step = step.to_string();
            }
            if !shell {
                terminal.say(&format!("> {step}"), Some(COMMAND));
            }
            changed();
            let ran = verso_run::run(step, terminal, &mut |lines| {
                if !shell && !lines.is_empty() {
                    let mut log = lock(log);
                    lines.into_iter().for_each(|line| log.read(line, task));
                }
                changed();
            });
            if terminal.is_stopped() {
                return State::Stopped;
            }
            if let Err(problem) = &ran {
                terminal.say(problem, Some(PROBLEM));
                lock(log).problem.get_or_insert(problem.clone());
            }
            // How the last command in a shell went says nothing about the
            // shell.
            if ran.is_err() || (ran == Ok(false) && !shell) {
                return State::Ended(false);
            }
        }
        State::Ended(true)
    }
}

impl VersoWindow {
    pub(crate) fn last_task(&self) -> Option<&Task> {
        self.runs.last.as_ref().map(|last| &last.task)
    }

    /// Everything that is or was debugged: what is on screen, then the latest.
    fn debugged(&self) -> impl Iterator<Item = &Debugged> {
        let others = self.runs.all.iter().rev();
        let all = self.current_run().into_iter().chain(others);
        all.filter_map(|run| run.debug.as_ref())
    }

    /// Tells what is being debugged about the text of a file.
    pub(crate) fn see_source(&self, path: &Path, text: &Arc<String>) {
        self.debugged().for_each(|debug| debug.plan.see(path, text));
    }

    pub(crate) fn debug_views(&self) -> impl Iterator<Item = &Entity<DebugView>> {
        self.debugged().map(|debug| &debug.view)
    }

    /// The panel of what is being debugged: the one on screen, or else the
    /// latest.
    pub(crate) fn debugging(&self) -> Option<&Entity<DebugView>> {
        let live = |debug: &&Debugged| {
            let session = debug.plan.session();
            session.is_some_and(|session| session.state().phase != Phase::Ended)
        };
        self.debugged().find(live).map(|debug| &debug.view)
    }

    /// Puts something that runs on screen.
    pub(crate) fn show_run(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(index) = self.runs.all.iter().position(|run| run.id == id) {
            self.runs.current = index;
            self.show_output(true, cx);
        }
    }

    /// How what was started from the lines of a file is doing.
    pub(crate) fn states_of_runs(
        &self,
        path: &Path,
        runnables: &[Runnable],
    ) -> HashMap<usize, (&'static str, theme::Color)> {
        let mut states = HashMap::new();
        for run in &self.runs.all {
            let Some((_, what)) = run.origin.as_ref().filter(|(from, _)| from == path) else {
                continue;
            };
            let line = runnables.iter().find(|runnable| runnable.what == *what);
            if let (Some(line), Some(mark)) = (line, run.mark()) {
                states.insert(line.line, mark);
            }
        }
        states
    }

    fn current_run(&self) -> Option<&Run> {
        self.runs.all.get(self.runs.current)
    }

    pub(crate) fn has_output(&self) -> bool {
        !self.runs.all.is_empty()
    }

    pub(crate) fn shows_output(&self) -> bool {
        self.runs.open
    }

    pub(crate) fn can_stop_run(&self) -> bool {
        self.current_run()
            .is_some_and(|run| !run.is_shell() && !run.is_over())
    }

    pub(crate) fn stop_run(&mut self, cx: &mut Context<Self>) {
        if let Some(run) = self.current_run() {
            run.stop();
        }
        cx.notify();
    }

    /// Stops what the queue knows by this name.
    pub(crate) fn stop_queued(&mut self, id: &str, cx: &mut Context<Self>) {
        let mut runs = self.runs.all.iter();
        if let Some(run) = runs.find(|run| run.id.to_string() == id) {
            run.stop();
        }
        cx.notify();
    }

    pub(crate) fn stop_all_runs(&self) {
        for run in &self.runs.all {
            run.stop();
        }
    }

    /// What still runs, by name.
    pub(crate) fn running(&self) -> Vec<String> {
        let busy = self.runs.all.iter().filter(|run| run.is_busy());
        busy.map(Run::name).collect()
    }

    /// Shows or hides the terminals. The first one is a shell.
    pub(crate) fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shows_output() {
            self.show_output(false, cx);
            self.focus_code();
            return;
        }
        self.restore_shells(window, cx);
        if !self.has_output() {
            self.new_shell(window, cx);
            return;
        }
        self.show_output(true, cx);
        self.focus_terminal(window, cx);
    }

    fn focus_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hidden = |run: &Run| {
            let debug = run.debug.as_ref();
            debug.is_some_and(|debug| debug.view.read(cx).part != Part::Terminal)
        };
        let focus = self
            .current_run()
            .filter(|run| !hidden(run))
            .map(|run| run.view.read(cx).focus.clone());
        if let Some(focus) = focus {
            self.wants_focus = false;
            focus.focus(window, cx);
        }
    }

    /// Keeps the focus in the panel when another part of it is shown, as keys
    /// do nothing if what has the focus is gone.
    pub(crate) fn keep_panel_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.refocus) {
            return;
        }
        let Some(run) = self.current_run() else {
            return;
        };
        let Some(debug) = &run.debug else {
            return;
        };
        let (view, terminal) = (debug.view.read(cx), &run.view.read(cx).focus);
        let (panel, terminal) = (view.focus.clone(), terminal.clone());
        let part = view.part;
        if terminal.is_focused(window) || panel.contains_focused(window, cx) {
            match part {
                Part::Terminal => terminal.focus(window, cx),
                _ => panel.focus(window, cx),
            }
        }
    }

    pub(crate) fn new_shell(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.new_shell_in(&self.root(), window, cx);
    }

    pub(crate) fn new_shell_in(
        &mut self,
        folder: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.restore_shells(window, cx);
        let shell = settings::get(cx).shell.clone();
        let task = Task::shell(&shell.command, &shell.arguments, folder);
        self.open_terminal(task, true, Way::Run, None, window, cx);
        self.focus_terminal(window, cx);
    }

    /// Starts a shell that goes on where an earlier one ended.
    pub(crate) fn add_shell(&mut self, kept: Kept, window: &mut Window, cx: &mut Context<Self>) {
        let shell = settings::get(cx).shell.clone();
        let root = self.root();
        // It may have been deleted since.
        let folder = if kept.folder.is_dir() {
            &kept.folder
        } else {
            &root
        };
        let task = Task::shell(&shell.command, &shell.arguments, folder);
        let terminal = Terminal::for_shell(palette(), Some(kept));
        self.add_terminal(task, terminal, true, Way::Run, None, window, cx);
    }

    /// The shells, and which of them is shown.
    pub(crate) fn shells(&self) -> (Vec<Terminal>, usize) {
        let all = self.runs.all.iter();
        let shells = all.clone().filter(|run| run.is_shell());
        let before = all.take(self.runs.current).filter(|run| run.is_shell());
        let current = before.count();
        let shells: Vec<_> = shells.map(|run| run.terminal.clone()).collect();
        let current = current.min(shells.len().saturating_sub(1));
        (shells, current)
    }

    /// What tells whether there is something new to remember of them.
    pub(crate) fn shells_state(&self) -> (Vec<(u64, u64)>, usize, bool) {
        let shells = self.runs.all.iter().filter(|run| run.is_shell());
        let shells = shells.map(|run| (run.id, run.terminal.marks()));
        (shells.collect(), self.shells().1, self.runs.open)
    }

    pub(crate) fn choose_shell(&mut self, index: usize) {
        let all = self.runs.all.iter().enumerate();
        let mut shells = all.filter(|(_, run)| run.is_shell());
        if let Some((index, _)) = shells.nth(index) {
            self.runs.current = index;
        }
    }

    /// Shows the panel without changing anything else.
    pub(crate) fn open_panel(&mut self) {
        self.runs.open = self.has_output();
    }

    #[cfg(test)]
    pub(crate) fn forget_runs(&mut self) {
        self.runs.all.clear();
        self.runs.open = false;
    }

    /// Closes a terminal, and asks first if something runs in it.
    fn close_run(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(run) = self.runs.all.iter().find(|run| run.id == id) else {
            return;
        };
        if !run.is_busy() {
            self.drop_run(id, cx);
            return;
        }
        let detail = format!("\"{}\" is still running.", run.name());
        let answer = window.prompt(
            PromptLevel::Warning,
            "Close the terminal?",
            Some(&detail),
            &["Close it", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                // Fails only if the window has closed.
                let _ = this.update(cx, |this, cx| this.drop_run(id, cx));
            }
        })
        .detach();
    }

    fn drop_run(&mut self, id: u64, cx: &mut Context<Self>) {
        let runs = &mut self.runs;
        let Some(index) = runs.all.iter().position(|run| run.id == id) else {
            return;
        };
        let shown = index == runs.current;
        // This also stops it.
        runs.all.remove(index);
        if index < runs.current || runs.current == runs.all.len() {
            runs.current = runs.current.saturating_sub(1);
        }
        if runs.all.is_empty() {
            runs.open = false;
        }
        if shown && self.is_active() {
            self.focus_code();
        }
        cx.notify();
    }

    pub(crate) fn show_output(&mut self, on: bool, cx: &mut Context<Self>) {
        self.runs.open = on && self.has_output();
        if on {
            self.show_code();
        }
        cx.notify();
    }

    pub(crate) fn run_again(&mut self, way: Way, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.current_run();
        let shown = shown.filter(|run| self.runs.open && !run.aside);
        let shown = shown.map(|run| Last {
            task: run.task.clone(),
            chosen: run.chosen.clone(),
            origin: run.origin.clone(),
        });
        let Some(last) = shown.or(self.runs.last.clone()) else {
            return;
        };
        let Last {
            task,
            chosen,
            origin,
        } = last;
        if chosen == self.runs.chosen {
            self.start(task, false, way, origin, window, cx);
            return;
        }
        let (root, chosen) = (self.root(), self.runs.chosen.clone());
        let found = move || verso_run::again(&root, &task, &chosen);
        self.run_when_found(found, way, origin, window, cx);
    }

    /// Whether what ran last can be debugged.
    pub(crate) fn can_debug_again(&self) -> bool {
        let shown = self
            .current_run()
            .filter(|run| self.runs.open && !run.aside);
        let task = shown.map(|run| &run.task).or(self.last_task());
        task.is_some_and(|task| task.language().is_some())
    }

    /// Debugs a program that already runs.
    pub(crate) fn attach(
        &mut self,
        id: u32,
        name: String,
        debugger: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let task = Task {
            name,
            detail: id.to_string(),
            mode: String::new(),
            kind: Kind::Program,
            steps: Vec::new(),
            spot: None,
            system: None,
        };
        self.start(task, true, Way::Attach(id, debugger), None, window, cx);
    }

    fn root(&self) -> PathBuf {
        self.repository.root().to_owned()
    }

    /// Reads again which modes there are.
    pub(crate) fn follow_modes(&mut self, cx: &mut Context<Self>) {
        let (root, repository) = (self.root(), self.repository.clone());
        let mut chosen = self.runs.chosen.clone();
        let kept = self.runs.kept.clone();
        let read = cx.background_executor().spawn(async move {
            // All worktrees of a project are built in the same mode.
            let shared = kept
                .as_deref()
                .and_then(Path::parent)
                .and_then(|directory| {
                    let trees = repository.worktrees().unwrap_or_default();
                    Some(modes_file(directory, &trees.first()?.path))
                });
            let files = [kept, shared];
            chosen = newest_modes(&files).unwrap_or(chosen);
            let [_, shared] = files;
            (verso_run::choices(&root, &chosen), chosen, shared)
        });
        self.runs.reading = Some(cx.spawn(async move |this, cx| {
            let (choices, chosen, shared) = read.await;
            // Fails only if the window has closed.
            let _ = this.update(cx, |this, cx| {
                this.runs.shared = shared;
                this.runs.chosen = chosen;
                if this.runs.choices != choices {
                    this.runs.choices = choices;
                    cx.notify();
                }
            });
        }));
    }

    /// Everything is built in this mode from now on.
    pub(crate) fn choose_mode(
        &mut self,
        choose: &ChooseMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ChooseMode { project, mode } = choose.clone();
        self.runs.chosen.insert(project.clone(), mode.clone());
        let mut choices = self.runs.choices.iter_mut();
        if let Some(choice) = choices.find(|choice| choice.project == project) {
            choice.current = Some(mode);
        }
        if let Err(error) = self.runs.save_modes() {
            let problem = error.to_string();
            warn("The choice could not be saved", &problem, window, cx);
        }
        self.follow_modes(cx);
        let (root, chosen) = (self.root(), self.runs.chosen.clone());
        let prepare = cx
            .background_executor()
            .spawn(async move { verso_run::prepare(&root, &project, &chosen) });
        self.runs.finding = Some(cx.spawn_in(window, async move |this, cx| {
            let Some(task) = prepare.await else {
                return;
            };
            // Fails only if the window has closed.
            let _ = this.update_in(cx, |this, window, cx| {
                this.map_open = false;
                this.start(task, true, Way::Run, None, window, cx);
            });
        }));
        cx.notify();
    }

    pub(crate) fn can_configure(&self) -> bool {
        self.runs.choices.iter().any(|choice| choice.configures)
    }

    /// Configures the project in the mode that is chosen.
    pub(crate) fn configure(&mut self, anew: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (root, chosen) = (self.root(), self.runs.chosen.clone());
        let found = cx
            .background_executor()
            .spawn(async move { verso_run::configure(&root, &chosen, anew) });
        self.runs.finding = Some(cx.spawn_in(window, async move |this, cx| {
            let found = found.await;
            // Fails only if the window has closed.
            let _ = this.update_in(cx, |this, window, cx| match found {
                Ok(tasks) => {
                    for task in tasks {
                        this.start(task, true, Way::Run, None, window, cx);
                    }
                }
                Err(problem) => warn("This could not be configured", &problem, window, cx),
            });
        }));
    }

    /// Runs something. The same thing that still runs is stopped, and other
    /// output is dropped unless it is still coming.
    pub(crate) fn run_task(
        &mut self,
        task: Task,
        way: Way,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start(task, false, way, None, window, cx);
    }

    fn start(
        &mut self,
        task: Task,
        aside: bool,
        way: Way,
        origin: Option<Origin>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let unsaved = self.unsaved();
        if !unsaved.is_empty() && !self.save(&unsaved, window, cx) {
            return;
        }
        let chosen = self.runs.chosen.clone();
        if !aside {
            self.runs.last = Some(Last {
                task: task.clone(),
                chosen,
                origin: origin.clone(),
            });
        }
        if way != Way::Run {
            self.find_breakpoints_again();
        }
        self.restore_shells(window, cx);
        let focused = self.runs.all.iter().any(|run| {
            let panel = run.debug.as_ref().map(|debug| &debug.view.read(cx).focus);
            run.view.read(cx).focus.is_focused(window)
                || panel.is_some_and(|panel| panel.contains_focused(window, cx))
        });
        // Programs that were attached to have no steps.
        let same = |run: &Run| match task.steps.is_empty() {
            true => run.task.steps.is_empty() && run.task.detail == task.detail,
            false => run.task.is(&task),
        };
        self.runs.all.retain(|run| {
            let done = same(run) || run.is_over();
            run.is_shell() || !done
        });
        self.open_terminal(task, aside, way, origin, window, cx);
        // What had it may be gone.
        if focused {
            self.focus_terminal(window, cx);
        }
    }

    /// Runs something in a terminal of its own.
    fn open_terminal(
        &mut self,
        task: Task,
        aside: bool,
        way: Way,
        origin: Option<Origin>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let terminal = match task.kind {
            Kind::Shell => Terminal::for_shell(palette(), None),
            _ => Terminal::new(palette()),
        };
        self.add_terminal(task, terminal, aside, way, origin, window, cx);
        self.show_output(true, cx);
    }

    #[allow(clippy::too_many_arguments)]
    fn add_terminal(
        &mut self,
        task: Task,
        terminal: Terminal,
        aside: bool,
        way: Way,
        origin: Option<Origin>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.runs.last_id += 1;
        // Other worktrees count for themselves, but share the queue.
        let id = (cx.entity_id().as_u64() << 32) | self.runs.last_id;
        let (sender, changes) = mpsc::unbounded();
        let log = Arc::new(Mutex::new(Log::new()));
        let queue = builds::queue(cx).clone();
        let root = self.root();
        let mut folders: Vec<_> = task.steps.iter().map(|step| step.folder.clone()).collect();
        folders.push(root.clone());
        folders.dedup();
        let view = cx.new(|cx| TerminalView::new(terminal.clone(), folders, window, cx));
        let events = cx.subscribe(&view, |this, _, event, cx| {
            let TerminalEvent::Go(path, line, column) = event;
            this.go_to_output_place(path.clone(), *line, *column, cx);
        });
        let attach = match &way {
            Way::Attach(id, debugger) => Some((*id, debugger.clone())),
            _ => None,
        };
        let debug = (way != Way::Run).then(|| {
            let plan = Arc::new(Plan::new(
                settings::get(cx).debuggers(),
                self.breakpoints.chosen.clone(),
                self.breakpoints.shared(),
                attach,
            ));
            plan.remember_sources();
            let watches = self.breakpoints.watches.clone();
            let view = cx.new(|cx| DebugView::new(plan.clone(), watches, window, cx));
            let events = cx.subscribe_in(&view, window, |this, _, event, window, cx| {
                this.note_debug_event(event, window, cx);
            });
            Debugged {
                plan,
                view,
                _events: events,
            }
        });
        let worker = Worker {
            task: task.clone(),
            root,
            id: id.to_string(),
            terminal: terminal.clone(),
            queue: queue.clone(),
            log: log.clone(),
            // Fails once nobody listens any more.
            changed: Arc::new(move || drop(sender.unbounded_send(()))),
            debug: debug.as_ref().map(|debug| debug.plan.clone()),
        };
        std::thread::spawn(move || worker.work());
        let reading = cx.spawn_in(window, async move |this, cx| {
            let mut changes = changes.ready_chunks(1000);
            while changes.next().await.is_some() {
                if this
                    .update_in(cx, |this, window, cx| this.note_output(id, window, cx))
                    .is_err()
                {
                    return;
                }
                cx.background_executor().timer(PAUSE).await;
            }
        });
        self.runs.all.push(Run {
            id,
            task,
            chosen: self.runs.chosen.clone(),
            aside,
            origin,
            debug,
            queue,
            log,
            terminal,
            view,
            _events: events,
            _reading: reading,
        });
        self.runs.current = self.runs.all.len() - 1;
    }

    /// Draws new output, and shows what went wrong once it ended.
    fn note_output(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        let Some(run) = self.runs.all.iter().find(|run| run.id == id) else {
            return;
        };
        run.view.update(cx, |_, cx| cx.notify());
        if let Some(view) = run.debug.as_ref().map(|debug| debug.view.clone()) {
            self.follow_debugger(id, &view, cx);
        }
        let Some(run) = self.runs.all.iter().find(|run| run.id == id) else {
            return;
        };
        if !run.is_over() {
            return;
        }
        let (state, problem) = {
            let log = lock(&run.log);
            (log.state.clone(), log.problem.clone())
        };
        if run.is_shell() {
            // The reader left it. Why one did not start stays there to read.
            if state != State::Ended(false) {
                self.drop_run(id, cx);
            }
            return;
        }
        // Unless the reader looks at something else in it.
        if state == State::Ended(false)
            && run.terminal.view().offset == 0
            && let Some(problem) = problem
        {
            run.terminal.scroll_to_line(&problem);
        }
        // It may have configured another mode.
        self.follow_modes(cx);
        if let Some((_, next)) = self.runs.next.take_if(|next| next.0 == id)
            && state == State::Ended(true)
        {
            next(self, window, cx);
        }
    }

    /// Whether the file on screen has something to run at or above the caret.
    pub(crate) fn can_run_here(&self) -> bool {
        self.found_here().is_some()
    }

    fn found_here(&self) -> Option<Found> {
        let document = self.code().document().filter(|d| d.editable)?;
        let buffer = &document.after.buffer;
        let line = buffer.line_at(buffer.selection().head);
        let found = document.runnables.iter();
        let found = found.take_while(|runnable| runnable.line <= line);
        found.last().map(|runnable| runnable.what.clone())
    }

    pub(crate) fn run_here(&mut self, way: Way, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(found) = self.found_here() {
            self.run_found(found, way, window, cx);
        }
    }

    /// Runs something in the file on screen.
    pub(crate) fn run_found(
        &mut self,
        found: Found,
        way: Way,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = self.repository.root().to_owned();
        let Some(path) = self.file().and_then(|file| file.path.to_path()) else {
            return;
        };
        let path = root.join(path);
        let origin = Some((path.clone(), found.clone()));
        let spot = Spot {
            path,
            what: match found {
                Found::Main => What::Main,
                Found::Test(name) => What::Test(name),
                Found::Tests(name) => What::Tests(name),
            },
        };
        let chosen = self.runs.chosen.clone();
        let found = move || verso_run::task_at(&root, &spot, &chosen);
        self.run_when_found(found, way, origin, window, cx);
    }

    fn run_when_found(
        &mut self,
        find: impl Fn() -> Result<Task, String> + Send + Sync + 'static,
        way: Way,
        origin: Option<Origin>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.find_and_run(Arc::new(find), true, way, origin, window, cx);
    }

    /// Configures the project first if that is missing and `configures` is set.
    fn find_and_run(
        &mut self,
        find: Arc<dyn Fn() -> Result<Task, String> + Send + Sync>,
        configures: bool,
        way: Way,
        origin: Option<Origin>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (root, chosen) = (self.root(), self.runs.chosen.clone());
        let again = find.clone();
        let task = cx.background_executor().spawn(async move {
            find().map_err(|problem| {
                let first = configures.then(|| verso_run::unprepared(&root, &chosen));
                (problem, first.flatten())
            })
        });
        self.runs.finding = Some(cx.spawn_in(window, async move |this, cx| {
            let task = task.await;
            // Fails only if the window has closed.
            let _ = this.update_in(cx, |this, window, cx| match task {
                Ok(task) => this.start(task, false, way, origin, window, cx),
                Err((_, Some(configure))) => {
                    this.start(configure, true, Way::Run, None, window, cx);
                    // It is not started if a file could not be saved.
                    let run = this.runs.all.last().filter(|run| run.aside);
                    this.runs.next = run.map(|run| {
                        let next: Next = Box::new(move |this, window, cx| {
                            this.find_and_run(again, false, way, origin, window, cx);
                        });
                        (run.id, next)
                    });
                }
                Err((problem, None)) => warn("This could not be run", &problem, window, cx),
            });
        }));
    }

    pub(crate) fn send_output(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(run) = self.current_run() else {
            return;
        };
        let lines = run.terminal.text();
        let text = if run.is_shell() {
            let end = lines.len().saturating_sub(SENT.0 + SENT.1);
            let selected = run.terminal.selected_text();
            let text = selected.unwrap_or_else(|| lines[end..].join("\n"));
            format!("In the terminal:\n```\n{text}\n```\n")
        } else {
            let log = lock(&run.log);
            let (state, text) = (
                log.summary(&run.task),
                excerpt(&lines, log.problem.as_deref()),
            );
            format!("`{}`: {state}\n```\n{text}\n```\n", log.step)
        };
        self.show_agent(cx);
        self.agent()
            .clone()
            .update(cx, |agent, cx| agent.add_to_message(&text, window, cx));
    }

    fn go_to_output_place(
        &mut self,
        path: PathBuf,
        line: usize,
        column: usize,
        cx: &mut Context<Self>,
    ) {
        let read = path.clone();
        let text = cx
            .background_executor()
            .spawn(async move { std::fs::read(read).unwrap_or_default() });
        cx.spawn(async move |this, cx| {
            let text = text.await;
            let text = String::from_utf8_lossy(&text);
            let at = offset(&text, line, column);
            // Fails only if the window has closed.
            let _ = this.update(cx, |this, cx| {
                let (path, outside) = repo_path(this.repository.root(), &path);
                this.remember_place();
                this.open_at(path, outside, at..at, cx);
            });
        })
        .detach();
    }

    /// Says how a run is going while its output is hidden.
    pub(crate) fn run_status(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let run = self.current_run().filter(|_| !self.runs.open)?;
        let failed = lock(&run.log).state == State::Ended(false);
        let text = match run.is_shell() {
            true => run.name(),
            false => format!("{}: {}", run.task.name, run.summary().0),
        };
        let status = div()
            .id("run-status")
            .cursor_pointer()
            .max_w(ui(320.))
            .truncate()
            .when(failed, |text| text.text_color(rgb(theme::CONFLICT)))
            .child(text)
            .on_click(cx.listener(|this, _, _, cx| this.show_output(true, cx)));
        Some(status.into_any_element())
    }

    /// The terminals, below the code.
    pub(crate) fn output_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let run = self.current_run().filter(|_| self.runs.open)?;
        let state = lock(&run.log).state.clone();
        let (summary, paused) = run.summary();
        let id = run.id;
        let shell = run.is_shell();
        let waits = state == State::Waiting && !shell;
        let runs = matches!(state, State::Waiting | State::Running);
        let color = match state {
            State::Ended(true) => theme::ADDED,
            State::Ended(false) => theme::CONFLICT,
            _ if paused => theme::PARTIAL,
            _ => theme::MUTED,
        };
        let names = self.runs.all.iter().enumerate().map(|(index, run)| {
            let on = index == self.runs.current;
            let id = run.id;
            let close = div()
                .id(("close-run", index))
                .flex_none()
                .p(ui(2.))
                .rounded(ui(3.))
                .cursor_pointer()
                .hover(|close| close.bg(rgb(theme::HOVERED)))
                .child(icon("x", 12., theme::MUTED))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.close_run(id, window, cx);
                }));
            div()
                .id(("run", index))
                .h_full()
                .min_w_0()
                .flex()
                .items_center()
                .gap_1()
                .cursor_pointer()
                .border_b_2()
                .border_color(match on {
                    true => rgb(theme::ACCENT),
                    false => rgb(theme::CHROME),
                })
                .when(on, |name| name.font_weight(FontWeight::SEMIBOLD))
                .when(!on, |name| name.text_color(rgb(theme::MUTED)))
                .child(ellipsis(run.name()))
                .child(close)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.runs.current = index;
                    this.focus_terminal(window, cx);
                    cx.notify();
                }))
        });
        let names: Vec<_> = names.collect();
        // Whoever keeps it waiting.
        let entries = builds::queue(cx).entries();
        let other = entries.first().filter(|entry| waits && entry.runs);
        let wait = waits.then(|| {
            let why = other.map_or("Waiting for another Verso".into(), |other| {
                format!("Goes next, after {}", builds::called(other, cx))
            });
            let now = div()
                .id("run-now")
                .flex_none()
                .cursor_pointer()
                .text_color(rgb(theme::LINK))
                .child("Run now")
                .on_click(cx.listener(move |_, _, _, cx| {
                    let queue = builds::queue(cx).clone();
                    queue.run_one_now(READER, &id.to_string());
                }));
            div()
                .flex()
                .min_w_0()
                .gap_2()
                .child(ellipsis(why).text_color(rgb(theme::MUTED)))
                .child(now)
        });
        let shown = !waits && !(shell && runs);
        let ended = shown.then(|| div().flex_none().text_color(rgb(color)).child(summary));
        let again = match (&run.debug, run.aside) {
            // It is attached to again from the list of what runs.
            (Some(_), true) => None,
            (Some(_), false) => Some(command_icon("bug", Command::DebugAgain, false, cx)),
            _ => Some(command_icon("rotate-cw", Command::RunAgain, false, cx)),
        };
        // What is debugged is often started again before it ends.
        let again = again.filter(|_| !runs || run.debug.is_some());
        let stop = runs.then(|| command_icon("square", Command::StopRun, false, cx));
        let again = segments().children(again).children(stop);
        let log = run.debug.as_ref().map(|_| {
            segments().child(command_icon(
                "scroll-text",
                Command::ShowDebugLog,
                false,
                cx,
            ))
        });
        let debug = run.debug.as_ref().map(|debug| debug.view.clone());
        let parts = debug.as_ref().map(|view| self.debug_parts(view, cx));
        let live = debug
            .as_ref()
            .is_some_and(|view| self.debugging() == Some(view));
        let steps = live.then(|| self.step_buttons(cx)).flatten();
        let shown_part = debug.filter(|view| view.read(cx).part != Part::Terminal);
        let body = match shown_part {
            Some(view) => view.into_any_element(),
            None => run.view.clone().into_any_element(),
        };
        let header = div()
            .h(ui(34.))
            .flex_none()
            .px_3()
            .flex()
            .items_center()
            .gap_3()
            .bg(rgb(theme::CHROME))
            .border_t_1()
            .border_color(rgb(theme::BORDER))
            .children(names)
            .child(segments().child(command_icon("plus", Command::NewTerminal, false, cx)))
            .children(parts)
            .children(steps)
            .children(ended)
            .children(wait)
            .child(div().flex_1())
            .children(log)
            .child(segments().child(command_icon("send", Command::SendOutput, false, cx)))
            .when(!shell, |bar| bar.child(again))
            .child(segments().child(command_icon("x", Command::ToggleOutput, false, cx)));
        let panel = div()
            .flex_none()
            .relative()
            .h(gpui::relative(self.sizes.output))
            .w_full()
            .flex()
            .flex_col()
            .child(header)
            .child(div().flex_1().min_h_0().w_full().child(body))
            .child(self.edge(Edge::Output, cx));
        Some(panel.into_any_element())
    }
}

/// Where a line and column, both starting at one, are in a text.
fn offset(text: &str, line: usize, column: usize) -> usize {
    let mut lines = text.split_inclusive('\n');
    let before: usize = lines.by_ref().take(line.max(1) - 1).map(str::len).sum();
    let line = lines.next().unwrap_or_default().trim_end();
    let mut letters = line.char_indices();
    let within = letters.nth(column.max(1) - 1).map_or(line.len(), |l| l.0);
    before + within
}

/// Runs what a line defines, or shows how that is doing. It is drawn beside
/// the line's number.
pub(crate) fn run_mark(
    what: &Found,
    state: Option<(&'static str, theme::Color)>,
    cx: &mut Context<VersoWindow>,
) -> AnyElement {
    let hint = match (state.map(|(name, _)| name), what) {
        (Some("clock"), _) => "It waits for its turn",
        (Some("hammer"), _) => "It is being built",
        (Some("pause"), _) => "The program is paused",
        (Some(_), _) => "It is running",
        (None, Found::Main) => "Run this program. Right click to debug it.",
        (None, Found::Test(_)) => "Run this test. Right click to debug it.",
        (None, Found::Tests(_)) => "Run these tests. Right click to debug them.",
    };
    let (name, color) = state.unwrap_or(("play", theme::ADDED));
    let what = what.clone();
    div()
        .id("run-mark")
        .absolute()
        .left(ui(2.))
        .top_0()
        .h_full()
        .w(ui(16.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .child(
            svg()
                .path(format!("icons/{name}.svg"))
                .size(ui(11.))
                .text_color(rgb(color)),
        )
        .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(hint).build(window, cx))
        .on_click(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.run_found(what.clone(), Way::Run, window, cx);
        }))
        .into_any_element()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::code::tests::{open, settle};
    use gpui::{TestAppContext, VisualTestContext};
    use verso_run::tasks;

    #[track_caller]
    pub fn wait(
        view: &gpui::Entity<VersoWindow>,
        cx: &mut VisualTestContext,
        done: impl Fn(&VersoWindow) -> bool,
    ) {
        for _ in 0..1000 {
            cx.executor().advance_clock(PAUSE * 2);
            settle(cx);
            if view.read_with(cx, |view, _| done(view)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let output = view.read_with(cx, |view, _| {
            let run = view.current_run();
            run.map(|run| (lock(&run.log).state.clone(), run.terminal.text()))
        });
        panic!("nothing happened: {output:#?}");
    }

    fn state(view: &VersoWindow) -> State {
        lock(&view.current_run().unwrap().log).state.clone()
    }

    #[gpui::test]
    fn output_leads_to_the_code_and_to_the_agent(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (view, cx) = open(directory.path(), ["old\n", "one\ntwo three\n"], cx);
        cx.executor().allow_parking();
        let run = |command: &str, cx: &mut VisualTestContext| {
            view.update_in(cx, |view, window, cx| {
                let root = view.repository.root().to_owned();
                view.run_task(Task::custom(command, &root, true), Way::Run, window, cx);
            });
        };
        // An agent builds something.
        let queue = cx.update(|_, cx| builds::queue(cx).clone());
        let step = Step {
            session: 1,
            id: "a".into(),
            command: "make".into(),
            about: String::new(),
            root: directory.path().to_owned(),
        };
        queue.enter_first(step, || {});
        run("echo a.txt:2:5: error: bad&& exit 3", cx);
        wait(&view, cx, |view| state(view) == State::Waiting);
        assert_eq!(queue.entries().len(), 2);
        // Stopping gives up its turn.
        cx.simulate_keystrokes("shift-f5");
        wait(&view, cx, |view| state(view) == State::Stopped);
        assert_eq!(queue.entries().len(), 1);
        cx.simulate_keystrokes("f5");
        wait(&view, cx, |view| state(view) == State::Waiting);
        queue.leave(1, "a", true);
        wait(&view, cx, |view| state(view) == State::Ended(false));
        assert!(queue.entries().is_empty());

        view.read_with(cx, |view, _| {
            let run = view.current_run().unwrap();
            let log = lock(&run.log);
            assert_eq!(log.summary(view.last_task().unwrap()), "Failed");
            assert_eq!(log.problem.as_deref(), Some("a.txt:2:5: error: bad"));
            assert_eq!(run.terminal.text().len(), 2);
        });
        let path = directory.path().join("a.txt");
        view.update(cx, |view, cx| {
            let view = view.current_run().unwrap().view.clone();
            view.update(cx, |_, cx| cx.emit(TerminalEvent::Go(path, 2, 5)));
        });
        wait(&view, cx, |view| {
            let document = view.code().document();
            document.is_some_and(|d| d.after.buffer.selection().head == 8)
        });
        view.update_in(cx, |view, window, cx| {
            view.run(Command::SendOutput, window, cx)
        });
        view.read_with(cx, |view, cx| {
            let draft = &view.agent().read(cx).talk.draft;
            assert!(draft.contains("exit 3`: Failed\n```\n"), "{draft}");
            assert!(draft.contains("error: bad"), "{draft}");
        });
        cx.simulate_keystrokes("ctrl-j");
        view.read_with(cx, |view, _| assert!(!view.shows_output()));
    }

    #[gpui::test]
    fn a_test_is_run_from_its_line(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let manifest = "[workspace]\n[package]\nname = \"small\"\nedition = \"2024\"\n";
        std::fs::write(root.join("Cargo.toml"), manifest).unwrap();
        std::fs::create_dir(root.join("src")).unwrap();
        let text = "mod tests {\n    #[test]\n    fn good() {}\n    #[test]\n    fn bad() { panic!() }\n}\n";
        std::fs::write(root.join("src/lib.rs"), text).unwrap();
        let (view, cx) = open(root, ["old\n", "new\n"], cx);
        cx.executor().allow_parking();
        let at = text.find("bad").unwrap();
        view.update(cx, |view, cx| {
            view.open_at(verso_core::RepoPath::new("src/lib.rs"), false, at..at, cx);
        });
        wait(&view, cx, VersoWindow::can_run_here);
        cx.simulate_keystrokes("ctrl-f5");
        wait(&view, cx, VersoWindow::has_output);
        wait(&view, cx, |view| matches!(state(view), State::Ended(_)));
        view.read_with(cx, |view, _| {
            let run = view.current_run().unwrap();
            assert_eq!(
                (&*run.task.name, &*run.task.detail),
                ("tests::bad", "small")
            );
            let log = lock(&run.log);
            assert_eq!((log.passed, log.failed), (0, 1));
            drop(log);
            let text = run.terminal.text();
            assert!(
                text.iter()
                    .any(|line| line.replace('\\', "/").contains("src/lib.rs:5:16"))
            );
        });
        // The menu offers the modes, and F5 follows the one that is chosen.
        let choice = view.read_with(cx, |view, _| view.runs.choices[0].clone());
        assert_eq!(choice.current.as_deref(), Some("dev"));
        cx.dispatch_action(ChooseMode {
            project: choice.project,
            mode: "release".into(),
        });
        settle(cx);
        cx.simulate_keystrokes("f5");
        wait(&view, cx, |view| {
            let run = view.current_run().unwrap();
            run.task.mode == "Release" && run.is_over()
        });
        view.read_with(cx, |view, _| {
            assert_eq!(view.runs.choices[0].current.as_deref(), Some("release"));
            let log = lock(&view.current_run().unwrap().log);
            assert_eq!((log.passed, log.failed), (0, 1));
        });
        let (found, problems) = tasks(&view.read_with(cx, |v, _| v.root()), &Chosen::new());
        assert!(problems.is_empty() && found.iter().any(|task| task.name == "All tests"));
    }

    /// Skipped where CMake or a compiler is missing.
    #[gpui::test]
    fn a_program_is_run_once_the_project_is_configured(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let list = "cmake_minimum_required(VERSION 3.20)\nproject(small CXX)\n\
                    add_executable(app app.cpp)\n";
        std::fs::write(root.join("CMakeLists.txt"), list).unwrap();
        let text = "int main() {\n    return 0;\n}\n";
        std::fs::write(root.join("app.cpp"), text).unwrap();
        let (view, cx) = open(root, ["old\n", "new\n"], cx);
        cx.executor().allow_parking();
        view.update(cx, |view, cx| {
            view.runs.chosen.insert("CMake".into(), "Release".into());
            view.follow_modes(cx);
            view.open_at(verso_core::RepoPath::new("app.cpp"), false, 5..5, cx);
        });
        wait(&view, cx, VersoWindow::can_run_here);
        cx.simulate_keystrokes("ctrl-f5");
        wait(&view, cx, VersoWindow::has_output);
        let name = |view: &VersoWindow| view.current_run().unwrap().task.name.clone();
        wait(&view, cx, |view| {
            name(view) == "Run app" || state(view) == State::Ended(false)
        });
        if view.read_with(cx, |view, _| name(view)) == "Configure" {
            eprintln!("CMake does not work here");
            return;
        }
        wait(&view, cx, |view| state(view) == State::Ended(true));
        view.update_in(cx, |view, window, cx| {
            assert!(view.can_run(Command::ConfigureAnew, cx));
            view.run(Command::ConfigureAnew, window, cx);
        });
        wait(&view, cx, |view| {
            name(view) == "Configure from scratch" && state(view) == State::Ended(true)
        });
        // What ran last is still the program.
        view.read_with(cx, |view, _| {
            assert_eq!(view.last_task().unwrap().name, "Run app")
        });
    }

    #[test]
    fn chosen_modes_are_kept() {
        let directory = tempfile::tempdir().unwrap();
        let root = Path::new("/project");
        let mut runs = Runs::open(Some(directory.path()), root);
        runs.chosen.insert("Cargo".into(), "release".into());
        runs.save_modes().unwrap();
        let again = Runs::open(Some(directory.path()), root);
        assert_eq!(again.chosen, runs.chosen);
        let mut other = Runs::open(Some(directory.path()), Path::new("/other"));
        assert!(other.chosen.is_empty());

        // A choice in another worktree of the project counts for all of them.
        std::thread::sleep(std::time::Duration::from_millis(20));
        other.shared.clone_from(&runs.kept);
        other.chosen.insert("Cargo".into(), "dev".into());
        other.save_modes().unwrap();
        let newest = newest_modes(&[runs.kept.clone(), other.kept.clone()]);
        assert_eq!(newest, Some(other.chosen));
    }

    #[cfg(unix)]
    #[gpui::test]
    fn a_shell_takes_what_is_typed(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (view, cx) = open(directory.path(), ["old\n", "new\n"], cx);
        cx.executor().allow_parking();
        let shell = |view: &VersoWindow| view.current_run().unwrap().terminal.text();
        cx.update(|_, cx| {
            settings::set(Some("shell"), "command", Some("/bin/sh".into()), cx);
            let arguments = toml_edit::Array::from_iter(["-i"]);
            settings::set(Some("shell"), "arguments", Some(arguments.into()), cx);
        });
        cx.simulate_keystrokes("ctrl-j");
        wait(&view, cx, |view| !shell(view).is_empty());
        view.read_with(cx, |view, _| assert!(view.shows_output()));
        let typed = "head -n 1 | sed 's/.*/[&]/'";
        cx.simulate_input(typed);
        cx.simulate_keystrokes("enter");
        wait(&view, cx, |view| !view.running().is_empty());
        // This key goes on with an earlier chat elsewhere.
        cx.simulate_input("wrong");
        cx.simulate_keystrokes("ctrl-u");
        cx.simulate_input("right");
        cx.simulate_keystrokes("enter");
        wait(&view, cx, |view| shell(view).contains(&"[right]".into()));

        // Closing asks if something runs.
        cx.simulate_input("sleep 60");
        cx.simulate_keystrokes("enter");
        wait(&view, cx, |view| !view.running().is_empty());
        view.update_in(cx, |view, window, cx| {
            let id = view.current_run().unwrap().id;
            view.close_run(id, window, cx);
        });
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        settle(cx);
        cx.simulate_keystrokes("ctrl-c");
        wait(&view, cx, |view| view.running().is_empty());

        // Another command does not replace the shell.
        view.update_in(cx, |view, window, cx| {
            let root = view.root();
            view.run_task(Task::custom("echo hi", &root, false), Way::Run, window, cx);
        });
        wait(&view, cx, |view| state(view) == State::Ended(true));
        view.update_in(cx, |view, window, cx| {
            assert_eq!(view.runs.all.len(), 2);
            let id = view.current_run().unwrap().id;
            view.close_run(id, window, cx);
            view.focus_terminal(window, cx);
        });
        cx.simulate_input("exit");
        cx.simulate_keystrokes("enter");
        wait(&view, cx, |view| !view.has_output());
        view.read_with(cx, |view, _| assert!(!view.shows_output()));
    }

    #[cfg(unix)]
    #[gpui::test]
    fn a_terminal_grows_with_its_panel(cx: &mut TestAppContext) {
        use gpui::{Modifiers, MouseButton, point, px};
        let directory = tempfile::tempdir().unwrap();
        let (view, cx) = open(directory.path(), ["old\n", "new\n"], cx);
        cx.executor().allow_parking();
        view.update_in(cx, |view, window, cx| {
            let root = view.root();
            let size = "trap 'stty size' WINCH; stty size; while true; do sleep 0.02; done";
            view.run_task(Task::custom(size, &root, false), Way::Run, window, cx);
        });
        let text = |view: &VersoWindow| view.current_run().unwrap().terminal.text();
        wait(&view, cx, |view| text(view).len() > 1);
        let rows = |view: &VersoWindow| view.current_run().unwrap().terminal.view().rows.len();
        let before = view.read_with(cx, |view, _| rows(view));
        let none = Modifiers::default();
        let from = cx.debug_bounds("output-edge").unwrap().center();
        cx.simulate_mouse_down(from, MouseButton::Left, none);
        for up in [40., 80.] {
            let to = from - point(px(0.), px(up));
            cx.simulate_mouse_move(to, MouseButton::Left, none);
            settle(cx);
        }
        cx.simulate_mouse_up(from - point(px(0.), px(80.)), MouseButton::Left, none);
        view.read_with(cx, |view, _| assert!(rows(view) > before));
        // The program is told.
        wait(&view, cx, |view| {
            let text = text(view);
            let told = text
                .last()
                .and_then(|last| last.split(' ').next()?.parse().ok());
            told == Some(rows(view))
        });
    }

    #[test]
    fn long_output_keeps_what_matters() {
        let mut log = Log::new();
        let task = Task::custom("x", Path::new(""), false);
        let lines: Vec<_> = (0..500)
            .map(|number| match number {
                200 => "error:   here".to_owned(),
                _ => format!("line {number}"),
            })
            .collect();
        for line in &lines {
            log.read(line.replace("   ", "\t"), &task);
        }
        assert_eq!(log.problem.as_deref(), Some("error:\there"));
        let excerpt = excerpt(&lines, log.problem.as_deref());
        assert!(excerpt.starts_with("line 198\nline 199\nerror:   here"));
        assert!(excerpt.ends_with("line 499"));
        assert_eq!(excerpt.lines().count(), SENT.0 + SENT.1 + 1);
        assert_eq!(offset("a\r\nb\u{e9}c\n", 2, 3), 6);
        assert_eq!(offset("a", 9, 9), 1);
    }
}
