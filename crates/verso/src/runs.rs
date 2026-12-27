//! Running programs, tests and builds, and the panel with what they say.
//!
//! Heavy steps take their turn in the queue that agents use too, but go before
//! everything that waits there.

use crate::builds;
use crate::command::{ChooseMode, Command};
use crate::frame::Edge;
use crate::reviewed::Fingerprint;
use crate::search::repo_path;
use crate::theme::{self, line_height, rgb, ui};
use crate::window::{VersoWindow, command_icon, ellipsis, segments, warn};
use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{
    AnyElement, Context, FontWeight, HighlightStyle, IntoElement, ListHorizontalSizingBehavior,
    ParentElement, ScrollStrategy, SharedString, Styled, StyledText, Task as Job,
    UniformListScrollHandle, Window, div, prelude::*, px, svg, uniform_list,
};
use gpui_component::scroll::{ScrollableElement, ScrollbarAxis};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use verso_agent::{Queue, READER, Step};
use verso_run::{Choice, Chosen, Control, Kind, Spot, Task, What};
use verso_syntax::Runs as Found;

/// The least time between drawing new output.
const PAUSE: Duration = Duration::from_millis(50);
/// Of longer output, the start is dropped in parts of this many lines.
const PART: usize = 5000;
const MOST_LINES: usize = 4 * PART;
/// How many lines an agent gets around the first problem, and from the end.
const SENT: (usize, usize) = (120, 40);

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
    /// Whether it only prepares a mode, and is nothing to run again.
    aside: bool,
    control: Control,
    queue: Queue,
    log: Arc<Mutex<Log>>,
    scroll: UniformListScrollHandle,
    /// Whether the reader may have scrolled.
    touched: bool,
    _reading: Job<()>,
}

/// What a run said so far. It is written on the thread that runs it.
struct Log {
    lines: Vec<Line>,
    state: State,
    passed: usize,
    failed: usize,
    /// The first line that says what went wrong.
    problem: Option<usize>,
    widest: usize,
    started: Instant,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Look {
    Plain,
    /// What was started.
    Command,
    Warning,
    Problem,
    /// Tests that passed.
    Quiet,
}

#[derive(Clone)]
struct Line {
    text: SharedString,
    look: Look,
    /// The part that names a place, the file, and the line and column in it.
    place: Option<(Range<usize>, PathBuf, usize, usize)>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn look(text: &str) -> Look {
    let start = text.trim_start();
    let is = |word: &str| start.starts_with(word) || text.contains(&format!(": {word}"));
    if is("error")
        || is("fatal error")
        || text.contains("panicked at")
        || text.contains(": Failure")
    {
        Look::Problem
    } else if is("warning") {
        Look::Warning
    } else {
        Look::Plain
    }
}

impl Log {
    fn new() -> Self {
        Self {
            lines: Vec::new(),
            state: State::Waiting,
            passed: 0,
            failed: 0,
            problem: None,
            widest: 0,
            started: Instant::now(),
            took: None,
        }
    }

    fn push(&mut self, line: Line) {
        if self.lines.len() == MOST_LINES {
            self.lines.drain(..PART);
            self.problem = self.problem.map(|line| line.saturating_sub(PART));
            let longest = self.lines.iter().enumerate();
            let longest = longest.max_by_key(|(_, line)| line.text.len());
            self.widest = longest.map_or(0, |(index, _)| index);
        }
        let index = self.lines.len();
        if line.look == Look::Problem {
            self.problem.get_or_insert(index);
        }
        let widest = self.lines.get(self.widest).map_or(0, |l| l.text.len());
        if line.text.len() > widest {
            self.widest = index;
        }
        self.lines.push(line);
    }

    /// Takes in a line of output.
    fn read(&mut self, text: String, task: &Task, folders: &[&Path]) {
        let mut look = look(&text);
        if let Some(outcome) = task.system.and_then(|system| system.outcome(&text)) {
            let (number, seems) = match outcome.passed {
                true => (&mut self.passed, Look::Quiet),
                false => (&mut self.failed, Look::Problem),
            };
            *number += 1;
            look = seems;
        }
        let place = verso_run::place(&text).and_then(|place| {
            let paths = folders.iter().map(|folder| folder.join(place.path));
            let path = paths.into_iter().find(|path| path.is_file())?;
            Some((place.range, path, place.line, place.column))
        });
        self.push(Line {
            text: text.into(),
            look,
            place,
        });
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

    /// What an agent needs to see of it.
    fn excerpt(&self) -> String {
        let count = self.lines.len();
        let (around, end) = SENT;
        let first = self.problem.unwrap_or(0).saturating_sub(2);
        let first = first.min(count.saturating_sub(around + end));
        let tail = count.saturating_sub(end).max(first);
        let text = |lines: &[Line]| {
            let lines = lines.iter().map(|line| line.text.trim_end());
            lines.collect::<Vec<_>>().join("\n")
        };
        if first + around >= tail {
            return text(&self.lines[first..]);
        }
        let head = text(&self.lines[first..first + around]);
        format!("{head}\n[\u{2026}]\n{}", text(&self.lines[tail..]))
    }
}

impl Run {
    fn is_over(&self) -> bool {
        matches!(lock(&self.log).state, State::Stopped | State::Ended(_))
    }

    fn stop(&self) {
        self.control.stop();
        // If it still waits, it never runs.
        if lock(&self.log).state == State::Waiting {
            self.queue.leave(READER, &self.id.to_string(), true);
        }
    }

    fn is_at_end(&self) -> bool {
        let state = self.scroll.0.borrow();
        let handle = &state.base_handle;
        handle.max_offset().y + handle.offset().y < px(4.)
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
    control: &Control,
    queue: &Queue,
    log: &Mutex<Log>,
    changed: &dyn Fn(),
) {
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
            if control.is_stopped() || turn.recv().is_err() {
                end = State::Stopped;
                break;
            }
        } else if holds && !step.heavy {
            queue.leave(READER, id, true);
            holds = false;
        }
        {
            let mut log = lock(log);
            if log.lines.is_empty() {
                log.started = Instant::now();
            }
            log.state = State::Running;
            log.push(Line {
                text: format!("> {step}").into(),
                look: Look::Command,
                place: None,
            });
        }
        changed();
        let folders = [&*step.folder, root];
        let ran = verso_run::run(step, control, &mut |text| {
            lock(log).read(text, task, &folders);
            changed();
        });
        if control.is_stopped() {
            end = State::Stopped;
            break;
        }
        if let Err(problem) = &ran {
            lock(log).push(Line {
                text: problem.clone().into(),
                look: Look::Problem,
                place: None,
            });
        }
        if ran != Ok(true) {
            end = State::Ended(false);
            break;
        }
    }
    if holds {
        queue.leave(READER, id, true);
    }
    {
        let mut log = lock(log);
        log.took = Some(log.started.elapsed());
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
        self.current_run().is_some_and(|run| !run.is_over())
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

    fn touch_output(&mut self) {
        if let Some(run) = self.runs.all.get_mut(self.runs.current) {
            run.touched = true;
        }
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
        self.runs
            .all
            .retain(|run| !run.task.is(&task) && !run.is_over());
        self.runs.last_id += 1;
        // Other worktrees count for themselves, but share the queue.
        let id = (cx.entity_id().as_u64() << 32) | self.runs.last_id;
        let (sender, changes) = mpsc::unbounded();
        let log = Arc::new(Mutex::new(Log::new()));
        let (control, queue) = (Control::default(), builds::queue(cx).clone());
        let root = self.repository.root().to_owned();
        {
            let (log, control, queue) = (log.clone(), control.clone(), queue.clone());
            let task = task.clone();
            std::thread::spawn(move || {
                // Fails once nobody listens any more.
                let changed = || drop(sender.unbounded_send(()));
                let id = id.to_string();
                work(&task, &root, &id, &control, &queue, &log, &changed);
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
            chosen,
            aside,
            control,
            queue,
            log,
            scroll: UniformListScrollHandle::new(),
            touched: false,
            _reading: reading,
        });
        self.runs.current = self.runs.all.len() - 1;
        self.show_output(true, cx);
    }

    /// Keeps the end of the output in sight, or what went wrong once it ended.
    fn note_output(&mut self, id: u64, cx: &mut Context<Self>) {
        // It may have configured another mode.
        if self
            .runs
            .all
            .iter()
            .any(|run| run.id == id && run.is_over())
        {
            self.follow_modes(cx);
        }
        if let Some(run) = self.runs.all.iter().find(|run| run.id == id) {
            let log = lock(&run.log);
            let failed = log.state == State::Ended(false);
            if !run.touched || run.is_at_end() {
                match log.problem.filter(|_| failed) {
                    Some(line) => {
                        run.scroll
                            .scroll_to_item_strict_with_offset(line, ScrollStrategy::Top, 1)
                    }
                    None => {
                        let last = log.lines.len().saturating_sub(1);
                        run.scroll.scroll_to_item(last, ScrollStrategy::Bottom);
                    }
                }
            }
        }
        cx.notify();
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
        let text = {
            let log = lock(&run.log);
            let mut steps = log.lines.iter().filter(|line| line.look == Look::Command);
            let step = steps.next_back().map_or("", |line| &line.text[2..]);
            let state = log.summary(&run.task);
            format!("`{step}`: {state}\n```\n{}\n```\n", log.excerpt())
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
        let text = format!("{}: {}", run.task.name, log.summary(&run.task));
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

    /// The output, below the code.
    pub(crate) fn output_panel(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let run = self.current_run().filter(|_| self.runs.open)?;
        let (lines, widest, state, summary) = {
            let log = lock(&run.log);
            (
                log.lines.len(),
                log.widest,
                log.state.clone(),
                log.summary(&run.task),
            )
        };
        let id = run.id;
        let waits = state == State::Waiting;
        let runs = matches!(state, State::Waiting | State::Running);
        let color = match state {
            State::Ended(true) => theme::ADDED,
            State::Ended(false) => theme::CONFLICT,
            _ => theme::MUTED,
        };
        let several = self.runs.all.len() > 1;
        let names = self.runs.all.iter().enumerate().map(|(index, run)| {
            let on = index == self.runs.current;
            let about = run.task.about();
            let name = match about.is_empty() {
                true => run.task.name.clone(),
                false => format!("{} ({about})", run.task.name),
            };
            div()
                .id(("run", index))
                .min_w_0()
                .truncate()
                .when(on, |name| name.font_weight(FontWeight::SEMIBOLD))
                .when(several, |name| name.cursor_pointer())
                .when(!on, |name| name.text_color(rgb(theme::MUTED)))
                .child(name)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.runs.current = index;
                    cx.notify();
                }))
        });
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
        let ended = (!waits).then(|| div().flex_none().text_color(rgb(color)).child(summary));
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
            .children(ended)
            .children(wait)
            .child(div().flex_1())
            .when(lines > 0, |bar| {
                bar.child(segments().child(command_icon("send", Command::SendOutput, false, cx)))
            })
            .child(segments().child(match runs {
                true => command_icon("square", Command::StopRun, false, cx),
                false => command_icon("rotate-cw", Command::RunAgain, false, cx),
            }))
            .child(segments().child(command_icon("x", Command::ToggleOutput, false, cx)));
        let height = line_height(window);
        let list = uniform_list(
            "output",
            lines,
            cx.processor(move |this, range: Range<usize>, _, cx| {
                let run = this.runs.all.iter().find(|run| run.id == id);
                let lines = run.map(|run| {
                    let log = lock(&run.log);
                    let end = range.end.min(log.lines.len());
                    log.lines[range.start.min(end)..end].to_vec()
                });
                let lines = lines.unwrap_or_default().into_iter().enumerate();
                lines
                    .map(|(index, line)| output_row(range.start + index, line, height, cx))
                    .collect()
            }),
        )
        .with_width_from_item(Some(widest))
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .track_scroll(&run.scroll)
        .size_full();
        let output = div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .bg(rgb(theme::EDITOR))
            .font_family(theme::code_font())
            .text_size(theme::code_size())
            .line_height(height)
            .on_scroll(cx.listener(|this, _, _, _| this.touch_output()))
            .on_any_mouse_down(cx.listener(|this, _, _, _| this.touch_output()))
            .child(list)
            .scrollbar(&run.scroll, ScrollbarAxis::Both);
        let panel = div()
            .flex_none()
            .relative()
            .h(gpui::relative(self.sizes.output))
            .w_full()
            .flex()
            .flex_col()
            .child(header)
            .child(output)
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

fn output_row(
    index: usize,
    line: Line,
    height: gpui::Pixels,
    cx: &mut Context<VersoWindow>,
) -> AnyElement {
    let color = match line.look {
        Look::Plain => theme::TEXT,
        Look::Command => theme::ACCENT,
        Look::Warning => theme::PARTIAL,
        Look::Problem => theme::CONFLICT,
        Look::Quiet => theme::MUTED,
    };
    let link = line.place.as_ref().map(|(range, ..)| {
        let style = HighlightStyle {
            color: Some(rgb(theme::LINK).into()),
            underline: Some(gpui::UnderlineStyle {
                thickness: px(1.),
                ..Default::default()
            }),
            ..Default::default()
        };
        (range.clone(), style)
    });
    let row = div()
        .id(index)
        .h(height)
        .px_3()
        .whitespace_nowrap()
        .text_color(rgb(color))
        .child(StyledText::new(line.text).with_highlights(link));
    match line.place {
        Some((_, path, line, column)) => row
            .cursor_pointer()
            .hover(|row| row.bg(rgb(theme::HOVERED)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.go_to_output_place(path.clone(), line, column, cx);
            }))
            .into_any_element(),
        None => row.into_any_element(),
    }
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

        let line = view.read_with(cx, |view, _| {
            let log = lock(&view.current_run().unwrap().log);
            assert_eq!(log.summary(view.last_task().unwrap()), "Failed");
            assert_eq!(log.problem, Some(1));
            log.lines[1].clone()
        });
        let (_, path, line, column) = line.place.unwrap();
        view.update(cx, |view, cx| {
            view.go_to_output_place(path, line, column, cx)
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
            let mut places = log.lines.iter().filter_map(|line| line.place.as_ref());
            let place = places.next_back().unwrap();
            assert_eq!((place.2, place.3), (5, 16));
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

    #[test]
    fn long_output_keeps_what_matters() {
        let mut log = Log::new();
        let task = Task::custom("x", Path::new(""), false);
        for number in 0..MOST_LINES + 10 {
            let text = match number {
                6000 => "error: here".to_owned(),
                _ => format!("line {number}"),
            };
            log.read(text, &task, &[]);
        }
        assert_eq!(log.lines.len(), MOST_LINES - PART + 10);
        assert_eq!(log.lines[log.problem.unwrap()].text, "error: here");
        let excerpt = log.excerpt();
        assert!(excerpt.starts_with("line 5998\nline 5999\nerror: here"));
        assert!(excerpt.ends_with(&format!("line {}", MOST_LINES + 9)));
        assert_eq!(excerpt.lines().count(), SENT.0 + SENT.1 + 1);
        assert_eq!(offset("a\r\nb\u{e9}c\n", 2, 3), 6);
        assert_eq!(offset("a", 9, 9), 1);
    }
}
