//! Running programs, tests, builds and shells, and the panel with their
//! terminals.
//!
//! Heavy steps take their turn in the queue that agents use too, but go before
//! everything that waits there.

use crate::builds;
use crate::command::{ChooseMode, Command};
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
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use verso_agent::{Queue, READER, Step};
use verso_run::{Choice, Chosen, Kind, Spot, Task, What};
use verso_syntax::Runs as Found;
use verso_terminal::Terminal;

/// The least time between drawing new output.
const PAUSE: Duration = Duration::from_millis(16);
/// How many lines an agent gets around the first problem, and from the end.
const SENT: (usize, usize) = (120, 40);
/// The colours of what Verso itself says in a terminal: blue and red.
const COMMAND: u8 = 4;
const PROBLEM: u8 = 1;

/// What runs in one worktree, and what ran last.
#[derive(Default)]
pub(crate) struct Runs {
    all: Vec<Run>,
    current: usize,
    /// Whether the panel is visible.
    open: bool,
    /// With the modes it was made for.
    last: Option<(Task, Chosen)>,
    last_id: u64,
    /// Finds out how to run a place in the code.
    finding: Option<Job<()>>,
    /// The modes there are, for the menu.
    choices: Vec<Choice>,
    /// What the reader chose of them, and where that is kept.
    chosen: Chosen,
    kept: Option<PathBuf>,
    /// Whether the choice of the main worktree may still be taken over.
    fresh: bool,
    reading: Option<Job<()>>,
}

/// Where the modes of a worktree are kept.
fn modes_file(directory: &Path, root: &Path) -> PathBuf {
    let name = Fingerprint::new([root.as_os_str().as_encoded_bytes()]);
    directory.join(format!("{name}.json"))
}

fn read_modes(file: &Path) -> Option<Chosen> {
    serde_json::from_slice(&std::fs::read(file).ok()?).ok()
}

impl Runs {
    pub(crate) fn open(directory: Option<&Path>, root: &Path) -> Self {
        let kept = directory.map(|directory| modes_file(directory, root));
        let chosen = kept.as_deref().and_then(read_modes);
        Self {
            fresh: chosen.is_none(),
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
        let Some(path) = &self.kept else {
            return Ok(());
        };
        if let Some(directory) = path.parent() {
            std::fs::create_dir_all(directory)?;
        }
        let temporary = path.with_extension("new");
        std::fs::write(&temporary, serde_json::to_vec(&self.chosen)?)?;
        std::fs::rename(temporary, path)
    }
}

struct Run {
    id: u64,
    task: Task,
    /// The modes it was made for.
    chosen: Chosen,
    /// Whether it is nothing to run again: a shell, or what prepares a mode.
    aside: bool,
    queue: Queue,
    log: Arc<Mutex<Log>>,
    terminal: Terminal,
    view: Entity<TerminalView>,
    _events: Subscription,
    _reading: Job<()>,
}

/// How a run is going. It is written on the thread that runs it.
struct Log {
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

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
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
    fn read(&mut self, text: String, task: &Task) {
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
        self.terminal.stop();
        // If it still waits, it never runs.
        if lock(&self.log).state == State::Waiting {
            self.queue.leave(READER, &self.id.to_string(), true);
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
fn work(
    task: &Task,
    root: &Path,
    id: &str,
    terminal: &Terminal,
    queue: &Queue,
    log: &Mutex<Log>,
    changed: &dyn Fn(),
) {
    let shell = task.kind == Kind::Shell;
    let mut holds = false;
    let mut end = State::Ended(true);
    for step in &task.steps {
        if step.heavy && !holds {
            lock(log).state = State::Waiting;
            changed();
            let (go, turn) = std::sync::mpsc::channel();
            let wanted = Step {
                session: READER,
                id: id.to_owned(),
                command: step.to_string(),
                about: String::new(),
                root: root.to_owned(),
            };
            // Fails if it was stopped.
            queue.enter_first(wanted, move || {
                let _ = go.send(());
            });
            holds = true;
            if terminal.is_stopped() || turn.recv().is_err() {
                end = State::Stopped;
                break;
            }
        } else if holds && !step.heavy {
            queue.leave(READER, id, true);
            holds = false;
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
            end = State::Stopped;
            break;
        }
        if let Err(problem) = &ran {
            terminal.say(problem, Some(PROBLEM));
            lock(log).problem.get_or_insert(problem.clone());
        }
        // How the last command in a shell went says nothing about the shell.
        if ran.is_err() || (ran == Ok(false) && !shell) {
            end = State::Ended(false);
            break;
        }
    }
    if holds {
        queue.leave(READER, id, true);
    }
    {
        let mut log = lock(log);
        log.took = log.started.map(|started| started.elapsed());
        log.state = end;
    }
    changed();
}

impl VersoWindow {
    pub(crate) fn last_task(&self) -> Option<&Task> {
        self.runs.last.as_ref().map(|(task, _)| task)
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
        if !self.has_output() {
            self.new_shell(window, cx);
            return;
        }
        self.show_output(true, cx);
        self.focus_terminal(window, cx);
    }

    fn focus_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self
            .current_run()
            .map(|run| run.view.read(cx).focus.clone());
        if let Some(focus) = focus {
            self.wants_focus = false;
            focus.focus(window, cx);
        }
    }

    pub(crate) fn new_shell(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shell = settings::get(cx).shell.clone();
        let task = Task::shell(&shell.command, &shell.arguments, &self.root());
        self.open_terminal(task, true, window, cx);
        self.focus_terminal(window, cx);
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

    pub(crate) fn run_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.current_run();
        let shown = shown.filter(|run| self.runs.open && !run.aside);
        let shown = shown.map(|run| (run.task.clone(), run.chosen.clone()));
        let Some((task, chosen)) = shown.or(self.runs.last.clone()) else {
            return;
        };
        if chosen == self.runs.chosen {
            self.run_task(task, window, cx);
            return;
        }
        let (root, chosen) = (self.root(), self.runs.chosen.clone());
        let found = move || verso_run::again(&root, &task, &chosen);
        self.run_when_found(found, window, cx);
    }

    fn root(&self) -> PathBuf {
        self.repository.root().to_owned()
    }

    /// Reads again which modes there are.
    pub(crate) fn follow_modes(&mut self, cx: &mut Context<Self>) {
        let (root, repository) = (self.root(), self.repository.clone());
        let mut chosen = self.runs.chosen.clone();
        let kept = self.runs.kept.clone().filter(|_| self.runs.fresh);
        let read = cx.background_executor().spawn(async move {
            // A new worktree starts with the choice of the main one.
            if let Some(directory) = kept.as_deref().and_then(Path::parent) {
                let trees = repository.worktrees().unwrap_or_default();
                let main = trees.first().map(|main| modes_file(directory, &main.path));
                chosen = main.and_then(|main| read_modes(&main)).unwrap_or(chosen);
            }
            (verso_run::choices(&root, &chosen), chosen)
        });
        self.runs.reading = Some(cx.spawn(async move |this, cx| {
            let (choices, chosen) = read.await;
            // Fails only if the window has closed.
            let _ = this.update(cx, |this, cx| {
                this.runs.fresh = false;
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
        self.runs.fresh = false;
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
                this.start(task, true, window, cx);
            });
        }));
        cx.notify();
    }

    /// Runs something. The same thing that still runs is stopped, and other
    /// output is dropped unless it is still coming.
    pub(crate) fn run_task(&mut self, task: Task, window: &mut Window, cx: &mut Context<Self>) {
        self.start(task, false, window, cx);
    }

    fn start(&mut self, task: Task, aside: bool, window: &mut Window, cx: &mut Context<Self>) {
        let unsaved = self.unsaved();
        if !unsaved.is_empty() && !self.save(&unsaved, window, cx) {
            return;
        }
        let chosen = self.runs.chosen.clone();
        if !aside {
            self.runs.last = Some((task.clone(), chosen.clone()));
        }
        self.runs.all.retain(|run| {
            let done = run.task.is(&task) || run.is_over();
            run.is_shell() || !done
        });
        self.open_terminal(task, aside, window, cx);
    }

    /// Runs something in a terminal of its own.
    fn open_terminal(
        &mut self,
        task: Task,
        aside: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.runs.last_id += 1;
        // Other worktrees count for themselves, but share the queue.
        let id = (cx.entity_id().as_u64() << 32) | self.runs.last_id;
        let (sender, changes) = mpsc::unbounded();
        let log = Arc::new(Mutex::new(Log::new()));
        let queue = builds::queue(cx).clone();
        let terminal = match task.kind {
            Kind::Shell => Terminal::for_shell(palette()),
            _ => Terminal::new(palette()),
        };
        let root = self.root();
        let mut folders: Vec<_> = task.steps.iter().map(|step| step.folder.clone()).collect();
        folders.push(root.clone());
        folders.dedup();
        let view = cx.new(|cx| TerminalView::new(terminal.clone(), folders, window, cx));
        let events = cx.subscribe(&view, |this, _, event, cx| {
            let TerminalEvent::Go(path, line, column) = event;
            this.go_to_output_place(path.clone(), *line, *column, cx);
        });
        {
            let (log, terminal, queue) = (log.clone(), terminal.clone(), queue.clone());
            let task = task.clone();
            std::thread::spawn(move || {
                // Fails once nobody listens any more.
                let changed = || drop(sender.unbounded_send(()));
                let id = id.to_string();
                work(&task, &root, &id, &terminal, &queue, &log, &changed);
            });
        }
        let reading = cx.spawn(async move |this, cx| {
            let mut changes = changes.ready_chunks(1000);
            while changes.next().await.is_some() {
                if this
                    .update(cx, |this, cx| this.note_output(id, cx))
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
            queue,
            log,
            terminal,
            view,
            _events: events,
            _reading: reading,
        });
        self.runs.current = self.runs.all.len() - 1;
        self.show_output(true, cx);
    }

    /// Draws new output, and shows what went wrong once it ended.
    fn note_output(&mut self, id: u64, cx: &mut Context<Self>) {
        cx.notify();
        let Some(run) = self.runs.all.iter().find(|run| run.id == id) else {
            return;
        };
        run.view.update(cx, |_, cx| cx.notify());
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

    pub(crate) fn run_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(found) = self.found_here() {
            self.run_found(found, window, cx);
        }
    }

    /// Runs something in the file on screen.
    pub(crate) fn run_found(&mut self, found: Found, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.repository.root().to_owned();
        let Some(path) = self.file().and_then(|file| file.path.to_path()) else {
            return;
        };
        let spot = Spot {
            path: root.join(path),
            what: match found {
                Found::Main => What::Main,
                Found::Test(name) => What::Test(name),
                Found::Tests(name) => What::Tests(name),
            },
        };
        let chosen = self.runs.chosen.clone();
        let found = move || verso_run::task_at(&root, &spot, &chosen);
        self.run_when_found(found, window, cx);
    }

    fn run_when_found(
        &mut self,
        find: impl FnOnce() -> Result<Task, String> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let task = cx.background_executor().spawn(async move { find() });
        self.runs.finding = Some(cx.spawn_in(window, async move |this, cx| {
            let task = task.await;
            // Fails only if the window has closed.
            let _ = this.update_in(cx, |this, window, cx| match task {
                Ok(task) => this.run_task(task, window, cx),
                Err(problem) => warn("This could not be run", &problem, window, cx),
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
        let log = lock(&run.log);
        let failed = log.state == State::Ended(false);
        let text = match run.is_shell() {
            true => run.name(),
            false => format!("{}: {}", run.task.name, log.summary(&run.task)),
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
        let (state, summary) = {
            let log = lock(&run.log);
            (log.state.clone(), log.summary(&run.task))
        };
        let id = run.id;
        let shell = run.is_shell();
        let waits = state == State::Waiting && !shell;
        let runs = matches!(state, State::Waiting | State::Running);
        let color = match state {
            State::Ended(true) => theme::ADDED,
            State::Ended(false) => theme::CONFLICT,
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
                format!("Goes next, after {}", builds::named(other))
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
        let again = segments().child(match runs {
            true => command_icon("square", Command::StopRun, false, cx),
            false => command_icon("rotate-cw", Command::RunAgain, false, cx),
        });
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
            .children(ended)
            .children(wait)
            .child(div().flex_1())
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
            .child(div().flex_1().min_h_0().w_full().child(run.view.clone()))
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

/// Runs what a line defines. It is drawn beside the line's number.
pub(crate) fn run_mark(what: &Found, cx: &mut Context<VersoWindow>) -> AnyElement {
    let (what, hint) = (
        what.clone(),
        match what {
            Found::Main => "Run this program",
            Found::Test(_) => "Run this test",
            Found::Tests(_) => "Run these tests",
        },
    );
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
                .path("icons/play.svg")
                .size(ui(11.))
                .text_color(rgb(theme::ADDED)),
        )
        .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(hint).build(window, cx))
        .on_click(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.run_found(what.clone(), window, cx);
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::tests::{open, settle};
    use gpui::{TestAppContext, VisualTestContext};
    use verso_run::tasks;

    fn wait(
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
        panic!("nothing happened");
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
                view.run_task(Task::custom(command, &root, true), window, cx);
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
            assert!(text.iter().any(|line| line.contains("src/lib.rs:5:16")));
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

    #[test]
    fn chosen_modes_are_kept() {
        let directory = tempfile::tempdir().unwrap();
        let root = Path::new("/project");
        let mut runs = Runs::open(Some(directory.path()), root);
        assert!(runs.fresh);
        runs.chosen.insert("Cargo".into(), "release".into());
        runs.save_modes().unwrap();
        let again = Runs::open(Some(directory.path()), root);
        assert!(!again.fresh && again.chosen == runs.chosen);
        assert!(Runs::open(Some(directory.path()), Path::new("/other")).fresh);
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
            view.run_task(Task::custom("echo hi", &root, false), window, cx);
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
            let size = "stty size; trap 'stty size; exit' WINCH; while true; do sleep 0.02; done";
            view.run_task(Task::custom(size, &root, false), window, cx);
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
        wait(&view, cx, |view| state(view) == State::Ended(true));
        view.read_with(cx, |view, _| {
            assert!(rows(view) > before);
            // The program was told.
            let told = text(view)
                .last()
                .unwrap()
                .split(' ')
                .next()
                .unwrap()
                .parse();
            assert!(told.is_ok_and(|told: usize| told > before));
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
