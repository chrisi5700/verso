//! Debugging what runs in a terminal: the panel with its state, and what the
//! reader does with it.

use crate::breakpoints::Gutter;
use crate::command::Command;
use crate::runs::{COMMAND, Changed, Log, PROBLEM, lock};
use crate::search::on_thread;
use crate::sources::Sources;
use crate::theme::{self, rgb, ui};
use crate::window::{
    VersoWindow, command_icon, ellipsis, fold_icon, icon, icon_segment, list_row, muted, notice,
    segment, segments, warn,
};
use gpui::{
    AnyElement, App, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, IntoElement,
    Render, ScrollStrategy, SharedString, Stateful, Subscription, Task as Job,
    UniformListScrollHandle, Window, div, prelude::*, uniform_list,
};
use gpui_component::input::{Escape, Input, InputEvent, InputState};
use gpui_component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_component::scroll::ScrollableElement;
use gpui_component::tooltip::Tooltip;
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::Command as Program;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use verso_debug::{
    Accepted, At, Debugger, Debuggers, Host, Instruction, Marks, Phase, Row, RowKind, Session,
    Setup, State, Step, StepTarget, Target, Variable, Wanted, rows,
};
use verso_run::Task;
use verso_terminal::{Lent, Terminal};

/// Longer values are cut beside the code.
const BESIDE: usize = 60;
/// Functions longer than this get no values beside their code.
const LONGEST: usize = 3000;
/// How many instructions are shown, and how many of them are before the
/// current one.
const INSTRUCTIONS: (usize, usize) = (200, 40);
/// How much memory is shown, and how much of it in one row.
const MEMORY: usize = 1024;
const MEMORY_ROW: usize = 16;
/// How long the mouse has to rest on a name to show its value.
const HOVER: Duration = Duration::from_millis(300);

/// What to debug, and with what. The window and the thread that runs it share
/// this.
pub(crate) struct Plan {
    pub debuggers: Debuggers,
    /// By language.
    pub chosen: BTreeMap<String, String>,
    pub marks: Arc<Mutex<Marks>>,
    /// The program to attach to, and the debugger for that.
    pub attach: Option<(u32, String)>,
    session: Mutex<Option<Session>>,
    stopped: AtomicBool,
    /// What it was built from.
    sources: Sources,
    /// Held while breakpoints are sent, so that the latest come last.
    sending: Mutex<()>,
}

/// Everything around a program that is being debugged.
struct Surroundings {
    terminal: Terminal,
    task: Task,
    log: Arc<Mutex<Log>>,
    changed: Changed,
    lent: Mutex<Option<Lent>>,
    started: Mutex<Option<JoinHandle<()>>>,
}

impl Surroundings {
    fn heard(&self) -> impl FnMut(Vec<String>) + Send + 'static {
        let (log, task, changed) = (self.log.clone(), self.task.clone(), self.changed.clone());
        move |lines| {
            {
                let mut log = lock(&log);
                lines.into_iter().for_each(|line| log.read(line, &task));
            }
            changed();
        }
    }
}

impl Host for Surroundings {
    fn changed(&self) {
        (self.changed)();
    }

    fn output(&self, text: &str) {
        self.terminal.show(text);
        self.heard()(text.lines().map(String::from).collect());
    }

    fn run_in_terminal(&self, command: Program) -> Result<Option<u32>, String> {
        let started = self.terminal.start(&command)?;
        let started = started.ok_or("It was stopped before it started.")?;
        let (id, mut heard) = (started.id, self.heard());
        let showing = std::thread::spawn(move || {
            started.show(&mut heard);
        });
        *lock(&self.started) = Some(showing);
        Ok(id)
    }

    fn terminal(&self) -> Option<PathBuf> {
        let lent = self.terminal.lend(self.heard())?;
        let path = lent.path.clone();
        *lock(&self.lent) = Some(lent);
        Some(path)
    }

    fn said(&self) -> Vec<String> {
        self.terminal.text()
    }
}

impl Plan {
    pub fn new(
        debuggers: Debuggers,
        chosen: BTreeMap<String, String>,
        marks: Arc<Mutex<Marks>>,
        attach: Option<(u32, String)>,
    ) -> Self {
        Self {
            debuggers,
            chosen,
            marks,
            attach,
            session: Mutex::default(),
            stopped: AtomicBool::new(false),
            sources: Sources::new(),
            sending: Mutex::default(),
        }
    }

    pub fn session(&self) -> Option<Session> {
        lock(&self.session).clone()
    }

    /// Remembers the files with breakpoints as they are before it is built.
    pub fn remember_sources(&self) {
        for breakpoint in &lock(&self.marks).breakpoints {
            if let At::Line { path, .. } = &breakpoint.at {
                self.sources.see(path, None);
            }
        }
    }

    /// Takes in the text of a file while the program is built or runs.
    pub fn see(&self, path: &Path, text: &Arc<String>) {
        let session = self.session();
        if session.is_none_or(|session| session.state().phase != Phase::Ended) {
            self.sources.see(path, Some(text));
        }
    }

    /// Ends the program, or leaves it alone if it ran before.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        if let Some(session) = self.session() {
            session.stop(!session.is_attached());
        }
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    /// The folder of what is debugged, which can be below the one that is open.
    fn folder<'a>(task: &'a Task, root: &'a Path) -> &'a Path {
        task.steps.last().map_or(root, |step| &step.folder)
    }

    /// The debugger to use. This starts programs and takes a moment.
    pub fn debugger(&self, task: &Task, root: &Path) -> Result<Debugger, String> {
        if let Some((_, name)) = &self.attach {
            let named = self.debuggers.named(name);
            return named.cloned().ok_or(format!("{name} is not known."));
        }
        let language = task.language().ok_or("This cannot be debugged.")?;
        let chosen = self.chosen.get(language).map(|name| &name[..]);
        let folder = Self::folder(task, root);
        self.debuggers.choose(language, chosen, folder).cloned()
    }

    /// Debugs everything that the task runs, one after the other. Returns
    /// whether it went well.
    pub fn run(
        &self,
        debugger: &Debugger,
        task: &Task,
        root: &Path,
        terminal: &Terminal,
        log: &Arc<Mutex<Log>>,
        changed: &Changed,
    ) -> Result<bool, String> {
        let mut targets = Vec::new();
        if let Some((id, _)) = self.attach {
            targets.push((Target::Attach(id), format!("{} ({id})", task.name)));
        } else {
            for program in task.programs()? {
                if program.has_symbols() == Some(false) {
                    let note = format!(
                        "{} has no debug information, so breakpoints and variables will not \
                         work. Choose another mode in the Run menu.",
                        program.name
                    );
                    terminal.say(&note, Some(PROBLEM));
                }
                let name = program.name.clone();
                let target = Target::Launch {
                    program: program.path.display().to_string(),
                    module: program.module,
                    arguments: program.arguments,
                    folder: program.folder,
                    environment: program.environment,
                };
                targets.push((target, name));
            }
        }
        for (target, name) in targets {
            if self.is_stopped() {
                break;
            }
            let said = format!("> {name} with {}", debugger.name);
            terminal.say(&said, Some(COMMAND));
            let host = Arc::new(Surroundings {
                terminal: terminal.clone(),
                task: task.clone(),
                log: log.clone(),
                changed: changed.clone(),
                lent: Mutex::default(),
                started: Mutex::default(),
            });
            let setup = Setup {
                debugger: debugger.clone(),
                target,
                project: root.to_owned(),
                folder: Self::folder(task, root).to_owned(),
                marks: self.sources.built_marks(lock(&self.marks).clone()),
            };
            let session = Session::new(setup, host.clone());
            *lock(&self.session) = Some(session.clone());
            // They may have changed since they were copied.
            self.send();
            if self.is_stopped() {
                // Nobody saw the session yet. It ends at once.
                session.stop(!session.is_attached());
            }
            let ran = session.run();
            if ran.is_err() {
                // Nobody would end it.
                terminal.stop();
            }
            if let Some(started) = lock(&host.started).take() {
                // Fails only if it panicked, which was told already.
                let _ = started.join();
            }
            drop(lock(&host.lent).take());
            match ran? {
                Some(0) | None => {}
                Some(code) => {
                    terminal.say(&format!("It ended with code {code}."), Some(PROBLEM));
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// Tells the debugger about the breakpoints as they are now. This waits
    /// for it.
    fn send(&self) {
        let _turn = lock(&self.sending);
        if let Some(session) = self.session() {
            let marks = lock(&self.marks).clone();
            session.set_marks(self.sources.built_marks(marks));
        }
    }
}

/// The parts of the panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    State,
    Terminal,
    Console,
    /// Instructions and memory.
    Machine,
}

pub(crate) enum DebugEvent {
    /// Show where the program is.
    Go(PathBuf, usize),
    /// Other expressions are watched.
    Watch(Vec<String>),
    /// Stop when this value changes, by its name, how the debugger calls it,
    /// and the session of that.
    StopAtChange(String, String, u64),
}

/// What the window has to know about a change.
pub(crate) enum News {
    Stopped,
    Ended,
}

/// What rows belong to: a session, a stop and a frame.
type Moment = (u64, i64);

struct Editing {
    row: Row,
    input: Entity<InputState>,
    _events: Subscription,
}

struct Memory {
    name: String,
    address: String,
    offset: i64,
    /// Where the bytes are.
    first: u64,
    bytes: Vec<u8>,
}

pub(crate) struct DebugView {
    /// Holds the focus where nothing in it takes text.
    pub focus: FocusHandle,
    plan: Arc<Plan>,
    pub part: Part,
    wanted: Wanted,
    rows: Vec<Row>,
    /// What the rows were read for.
    read: Option<(Moment, Wanted)>,
    /// The function that the rows belong to.
    function: String,
    /// The values at the stop before, by path, and the function they were in.
    before: (String, HashMap<String, String>),
    reading: Option<Job<()>>,
    /// Reads the instructions.
    reading_code: Option<Job<()>>,
    /// The last stop that the window was told about.
    told: u64,
    stops: u64,
    ended: bool,
    problem: Option<String>,
    /// The calls to choose from for stepping into one.
    targets: Vec<StepTarget>,
    editing: Option<Editing>,
    watch: Entity<InputState>,
    talk: Entity<InputState>,
    /// What was typed before, and which of it is shown.
    typed: (Vec<String>, usize),
    console: UniformListScrollHandle,
    lines: usize,
    code: Vec<Instruction>,
    code_at: Option<(Moment, String)>,
    code_scroll: UniformListScrollHandle,
    memory: Option<Memory>,
    _events: [Subscription; 2],
}

impl EventEmitter<DebugEvent> for DebugView {}

/// Where a debugger is, if it stopped.
fn moment(state: &State) -> Option<Moment> {
    let frame = state.current_frame()?;
    Some((state.version, frame.id))
}

impl DebugView {
    pub fn new(
        plan: Arc<Plan>,
        watches: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let watch = cx.new(|cx| InputState::new(window, cx).placeholder("Watch an expression"));
        let hint = "Evaluate an expression, or tell the debugger something";
        let talk = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
        let events = [
            cx.subscribe_in(&watch, window, |this, input, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let text = input.read(cx).value().trim().to_owned();
                    input.update(cx, |input, cx| input.set_value("", window, cx));
                    this.add_watch(text, cx);
                }
            }),
            cx.subscribe_in(&talk, window, |this, input, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let text = input.read(cx).value().trim().to_owned();
                    input.update(cx, |input, cx| input.set_value("", window, cx));
                    if !text.is_empty() {
                        this.say(text, cx);
                    }
                }
            }),
        ];
        Self {
            focus: cx.focus_handle(),
            plan,
            part: Part::Terminal,
            wanted: Wanted {
                watches,
                ..Wanted::default()
            },
            rows: Vec::new(),
            read: None,
            function: String::new(),
            before: Default::default(),
            reading: None,
            reading_code: None,
            told: 0,
            stops: 0,
            ended: false,
            problem: None,
            targets: Vec::new(),
            editing: None,
            watch,
            talk,
            typed: Default::default(),
            console: UniformListScrollHandle::new(),
            lines: 0,
            code: Vec::new(),
            code_at: None,
            code_scroll: UniformListScrollHandle::new(),
            memory: None,
            _events: events,
        }
    }

    pub fn session(&self) -> Option<Session> {
        self.plan.session()
    }

    /// The session, unless there is none any more.
    pub fn live(&self) -> Option<Session> {
        let session = self.session()?;
        let over = session.state().phase == Phase::Ended;
        (!over).then_some(session)
    }

    /// Where the program is: its file, line, and whether that is the innermost
    /// call.
    fn place(&self) -> Option<(PathBuf, usize, bool)> {
        let session = self.live()?;
        let state = session.state();
        let frame = state.current_frame()?;
        let path = frame.path.clone()?;
        let line = self.plan.sources.now(&path, frame.line?);
        Some((path, line, state.frame == 0))
    }

    /// Takes in what is new. Returns what the window has to know.
    pub fn follow(&mut self, cx: &mut Context<Self>) -> Option<News> {
        cx.notify();
        let session = self.session()?;
        let (phase, version, lines, moment) = {
            let state = session.state();
            let lines = state.console.len();
            (state.phase, state.version, lines, moment(&state))
        };
        if lines != self.lines {
            self.lines = lines;
            self.console.scroll_to_item(lines, ScrollStrategy::Bottom);
        }
        if phase == Phase::Ended {
            self.rows.clear();
            self.read = None;
            self.code.clear();
            self.code_at = None;
            self.memory = None;
            self.editing = None;
            self.targets.clear();
            // Another program of the same task may come next.
            self.told = 0;
            self.stops = 0;
            return (!std::mem::replace(&mut self.ended, true)).then_some(News::Ended);
        }
        self.ended = false;
        if phase == Phase::Running {
            self.targets.clear();
            // What it is a part of means nothing at the next stop.
            self.editing = None;
        }
        let moment = moment?;
        self.read_rows(&session, moment, cx);
        if self.part == Part::Machine {
            self.read_code(&session, moment, cx);
        }
        let new = version != self.told && self.stopped_again(&session, version);
        new.then_some(News::Stopped)
    }

    /// Whether this is another stop, and not only a change of values.
    fn stopped_again(&mut self, session: &Session, version: u64) -> bool {
        self.told = version;
        let stops = session.state().stops;
        std::mem::replace(&mut self.stops, stops) != stops
    }

    /// Reads the variables, unless that was done or is being done.
    fn read_rows(&mut self, session: &Session, moment: Moment, cx: &mut Context<Self>) {
        let wanted = (moment, self.wanted.clone());
        if self.read.as_ref() == Some(&wanted) {
            return;
        }
        if self
            .read
            .as_ref()
            .is_none_or(|(read, _)| read.0 != moment.0)
        {
            let values = self.rows.iter().map(|row| (&row.path, &row.variable.value));
            let values: HashMap<_, _> = values.map(|(a, b)| (a.clone(), b.clone())).collect();
            if !values.is_empty() {
                self.before = (self.function.clone(), values);
            }
        }
        self.read = Some(wanted);
        let (session, wanted) = (session.clone(), self.wanted.clone());
        let function = session
            .state()
            .current_frame()
            .map(|frame| frame.name.clone());
        let function = function.unwrap_or_default();
        // Others can have variables with the same names.
        let before = match self.before.0 == function {
            true => self.before.1.clone(),
            false => HashMap::new(),
        };
        let read = on_thread(move || rows(&session, moment.1, &wanted, &before));
        self.reading = Some(cx.spawn(async move |this, cx| {
            let Ok(rows) = read.await else {
                return;
            };
            // Fails only if the panel has closed.
            let _ = this.update(cx, |this, cx| {
                this.rows = rows;
                this.function = function;
                cx.notify();
            });
        }));
    }

    fn read_again(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.live() {
            let moment = moment(&session.state());
            if let Some(moment) = moment {
                self.read_rows(&session, moment, cx);
            }
        }
        cx.notify();
    }

    fn read_code(&mut self, session: &Session, moment: Moment, cx: &mut Context<Self>) {
        let address = {
            let state = session.state();
            let frame = state.current_frame();
            frame
                .and_then(|frame| frame.address.clone())
                .filter(|_| state.can("supportsDisassembleRequest"))
        };
        let Some(address) = address else {
            return;
        };
        let wanted = Some((moment, address.clone()));
        if self.code_at == wanted {
            return;
        }
        self.code_at = wanted;
        let session = session.clone();
        let (count, before) = INSTRUCTIONS;
        self.reading_code = Some(self.act_then(
            session,
            move |session| session.disassemble(&address, before, count),
            |this, code, _| {
                let address = this.code_at.as_ref().map(|(_, address)| address.clone());
                let at = code
                    .iter()
                    .position(|one| Some(number(&one.address)) == address.as_deref().map(number));
                this.code = code;
                this.code_scroll.scroll_to_item_strict_with_offset(
                    at.unwrap_or(0),
                    ScrollStrategy::Top,
                    5,
                );
            },
            cx,
        ));
    }

    /// Asks the debugger something without waiting for it.
    fn act_then<T: Send + 'static>(
        &mut self,
        session: Session,
        ask: impl FnOnce(&Session) -> Result<T, String> + Send + 'static,
        then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Job<()> {
        self.problem = None;
        let answer = on_thread(move || ask(&session));
        cx.spawn(async move |this, cx| {
            let Ok(answer) = answer.await else {
                return;
            };
            // Fails only if the panel has closed.
            let _ = this.update(cx, |this, cx| {
                match answer {
                    Ok(answer) => then(this, answer, cx),
                    Err(problem) => this.problem = Some(problem),
                }
                cx.notify();
            });
        })
    }

    fn act(
        &mut self,
        ask: impl FnOnce(&Session) -> Result<(), String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if let Some(session) = self.live() {
            self.act_then(session, ask, |_, (), _| {}, cx).detach();
        }
    }

    pub fn step(&mut self, step: Step, cx: &mut Context<Self>) {
        // In the view of instructions these are what is stepped over.
        let instruction = self.part == Part::Machine;
        self.targets.clear();
        self.act(move |session| session.step(step, None, instruction), cx);
    }

    fn choose_target(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.live() {
            self.act_then(
                session,
                |session| match session.step_targets() {
                    Ok(targets) if targets.is_empty() => {
                        Err("There is no call to step into in this line.".into())
                    }
                    targets => targets,
                },
                |this, targets, _| this.targets = targets,
                cx,
            )
            .detach();
        }
    }

    fn say(&mut self, text: String, cx: &mut Context<Self>) {
        self.typed.0.push(text.clone());
        self.typed.1 = self.typed.0.len();
        self.act(
            move |session| {
                session.talk(&text);
                Ok(())
            },
            cx,
        );
    }

    fn recall(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (typed, at) = &mut self.typed;
        *at = match back {
            true => at.saturating_sub(1),
            false => (*at + 1).min(typed.len()),
        };
        let text = typed.get(*at).cloned().unwrap_or_default();
        self.talk
            .update(cx, |input, cx| input.set_value(text, window, cx));
    }

    pub fn add_watch(&mut self, text: String, cx: &mut Context<Self>) {
        if !text.is_empty() && !self.wanted.watches.contains(&text) {
            self.wanted.watches.push(text);
            self.watches_changed(cx);
        }
    }

    fn watches_changed(&mut self, cx: &mut Context<Self>) {
        cx.emit(DebugEvent::Watch(self.wanted.watches.clone()));
        self.read_again(cx);
    }

    pub fn show(&mut self, part: Part, cx: &mut Context<Self>) {
        self.part = part;
        // Reads what only this part shows.
        self.follow_quietly(cx);
        cx.notify();
    }

    fn follow_quietly(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.live() {
            let moment = moment(&session.state());
            if let (Some(moment), Part::Machine) = (moment, self.part) {
                self.read_code(&session, moment, cx);
            }
        }
    }

    fn show_frame(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(session) = self.live() else {
            return;
        };
        session.show_frame(index);
        self.go(cx);
    }

    fn go(&mut self, cx: &mut Context<Self>) {
        if let Some((path, line, _)) = self.place() {
            cx.emit(DebugEvent::Go(path, line));
        }
        cx.notify();
    }

    fn show_thread(&mut self, id: i64, cx: &mut Context<Self>) {
        if let Some(session) = self.live() {
            self.act_then(
                session,
                move |session| {
                    session.show_thread(id);
                    Ok(())
                },
                |this, (), cx| this.go(cx),
                cx,
            )
            .detach();
        }
    }

    fn toggle(&mut self, path: String, cx: &mut Context<Self>) {
        let open = &mut self.wanted.open;
        if !open.remove(&path) {
            open.insert(path);
        }
        self.read_again(cx);
    }

    fn edit(&mut self, row: Row, window: &mut Window, cx: &mut Context<Self>) {
        let value = row.variable.value.clone();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(value));
        let events = cx.subscribe_in(&input, window, |this, input, event, window, cx| {
            if !matches!(event, InputEvent::PressEnter { .. }) {
                return;
            }
            let value = input.read(cx).value().trim().to_owned();
            this.focus.focus(window, cx);
            if let Some(Editing { row, .. }) = this.editing.take() {
                let set =
                    move |session: &Session| session.set_value(&row.variable, row.parent, &value);
                this.act(set, cx);
            }
            cx.notify();
        });
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        self.editing = Some(Editing {
            row,
            input,
            _events: events,
        });
        cx.notify();
    }

    fn stop_at_change(&mut self, row: &Row, cx: &mut Context<Self>) {
        let Some(session) = self.live() else {
            return;
        };
        let (variable, parent) = (row.variable.clone(), row.parent);
        let name = variable.expression.clone().unwrap_or(variable.name.clone());
        let owner = session.id();
        self.act_then(
            session,
            move |session| session.data_id(&variable, parent),
            move |_, id, cx| cx.emit(DebugEvent::StopAtChange(name, id, owner)),
            cx,
        )
        .detach();
    }

    fn show_memory(&mut self, name: String, address: String, offset: i64, cx: &mut Context<Self>) {
        let Some(session) = self.live() else {
            return;
        };
        self.show(Part::Machine, cx);
        let from = address.clone();
        self.act_then(
            session,
            move |session| session.read_memory(&from, offset, MEMORY),
            move |this, (first, bytes), _| {
                let first = first.map(|first| number(&first));
                this.memory = Some(Memory {
                    first: first.unwrap_or_else(|| number(&address).wrapping_add_signed(offset)),
                    name,
                    address,
                    offset,
                    bytes,
                });
            },
            cx,
        )
        .detach();
    }

    /// What is known of a variable by its name or expression.
    fn known(&self, expression: &str) -> Option<&Variable> {
        let rows = self.rows.iter().filter(|row| {
            row.depth == 0 && matches!(row.kind, RowKind::Variable | RowKind::Watch(_))
        });
        let mut variables = rows.map(|row| &row.variable);
        variables.find(|variable| variable.name == expression)
    }

    /// The values to show beside the lines of a function, up to the current
    /// one. `line` finds the text of a line.
    fn beside<'a>(
        &self,
        lines: Range<usize>,
        current: usize,
        line: impl Fn(usize) -> &'a str,
    ) -> HashMap<usize, SharedString> {
        let own = self
            .rows
            .iter()
            .filter(|row| row.depth == 0 && row.path.starts_with("own/"));
        let own = own.filter(|row| row.kind == RowKind::Variable);
        let own: HashMap<_, _> = own
            .map(|row| (&row.variable.name[..], short(&row.variable)))
            .filter(|(_, value)| !value.is_empty())
            .collect();
        let mut seen = Vec::new();
        let mut values = HashMap::new();
        if own.is_empty() || lines.len() > LONGEST {
            return values;
        }
        for at in lines.start..=current.min(lines.end) {
            let mut here: Vec<String> = Vec::new();
            for word in words(line(at)) {
                let Some((name, value)) = own.get_key_value(word) else {
                    continue;
                };
                // Where it first appears, and where the program is.
                if seen.contains(name) && at != current {
                    continue;
                }
                seen.push(name);
                let text = format!("{name} = {value}");
                if !here.contains(&text) {
                    here.push(text);
                }
            }
            if !here.is_empty() {
                values.insert(at, here.join("   ").into());
            }
        }
        values
    }

    fn state_part(&self, session: &Session, cx: &mut Context<Self>) -> AnyElement {
        let state = session.state();
        let (frames, threads) = (state.frames.clone(), state.threads.clone());
        let (thread, current, more) = (state.thread, state.frame, state.more);
        let restarts = state.can("supportsRestartFrame");
        drop(state);
        let threads = (threads.len() > 1).then(|| {
            let rows = threads.into_iter().map(|one| {
                let id = one.id;
                let mark = match one.stopped {
                    true => icon("pause", 12., theme::PARTIAL),
                    false => icon("play", 12., theme::ADDED),
                };
                list_row(("thread", id as usize), thread == Some(id))
                    .child(mark)
                    .child(ellipsis(one.name))
                    .when(one.stopped, |row| {
                        row.on_click(cx.listener(move |this, _, _, cx| this.show_thread(id, cx)))
                    })
            });
            div()
                .id("threads")
                .flex_none()
                .max_h(gpui::relative(0.4))
                .overflow_y_scroll()
                .border_b_1()
                .border_color(rgb(theme::BORDER))
                .children(rows.collect::<Vec<_>>())
        });
        let frames = frames.into_iter().enumerate().map(|(index, frame)| {
            let place = frame.path.as_ref().zip(frame.line).map(|(path, line)| {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                format!("{name}:{}", self.plan.sources.now(path, line) + 1)
            });
            let id = frame.id;
            let restart = restarts.then(|| {
                div()
                    .id(("restart", index))
                    .flex_none()
                    .child(icon("rotate-ccw", 12., theme::LINE_NUMBER))
                    .tooltip(|window, cx| {
                        Tooltip::new("Run this call again from its start").build(window, cx)
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.act(move |session| session.restart_frame(id), cx);
                    }))
            });
            let full = frame.name.clone();
            list_row(("frame", index), index == current)
                .child(
                    ellipsis(frame.name)
                        .when(!frame.own, |name| name.text_color(rgb(theme::MUTED))),
                )
                .children(place.map(muted))
                .children(restart)
                .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
                .on_click(cx.listener(move |this, _, _, cx| this.show_frame(index, cx)))
        });
        let frames: Vec<_> = frames.collect();
        let more = more.then(|| {
            list_row("more-frames", false)
                .text_color(rgb(theme::LINK))
                .child("Show more calls")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.act(
                        |session| {
                            session.read_more_frames();
                            Ok(())
                        },
                        cx,
                    );
                }))
        });
        let targets = self.targets.iter().map(|target| {
            let id = target.id;
            segment(target.name.clone(), false).on_click(cx.listener(move |this, _, _, cx| {
                this.targets.clear();
                this.act(move |session| session.step(Step::Into, Some(id), false), cx);
            }))
        });
        let targets: Vec<_> = targets.collect();
        let targets = (!targets.is_empty()).then(|| {
            div()
                .flex_none()
                .px_3()
                .py_1()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(muted("Step into"))
                .children(targets)
        });
        let values = uniform_list(
            "values",
            self.rows.len(),
            cx.processor(|this, range: Range<usize>, _, cx| {
                range.map(|index| this.value_row(index, cx)).collect()
            }),
        );
        let calls = div()
            .w(gpui::relative(0.35))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(rgb(theme::BORDER))
            .children(threads)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .children(frames)
                    .children(more),
            );
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(targets)
            .child(
                div().flex_1().min_h_0().flex().child(calls).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .flex_none()
                                .px_2()
                                .child(Input::new(&self.watch).appearance(false)),
                        )
                        .child(values.flex_1().min_h_0()),
                ),
            )
            .into_any_element()
    }

    fn value_row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let row = &self.rows[index];
        let variable = &row.variable;
        let folds = variable.reference > 0;
        let path = row.path.clone();
        let edited = self.editing.as_ref().filter(|e| e.row.path == row.path);
        let value = match edited {
            Some(editing) => div()
                .flex_1()
                .min_w_0()
                .on_action(cx.listener(|this, _: &Escape, window, cx| {
                    this.editing = None;
                    this.focus.focus(window, cx);
                    cx.notify();
                }))
                .child(Input::new(&editing.input))
                .into_any_element(),
            None => {
                let color = match (row.kind, row.changed) {
                    (RowKind::Problem, _) => theme::MUTED,
                    (_, true) => theme::PARTIAL,
                    _ => theme::TEXT,
                };
                ellipsis(variable.shown())
                    .text_color(rgb(color))
                    .into_any_element()
            }
        };
        let name = match row.kind {
            RowKind::Scope | RowKind::Group => theme::MUTED,
            _ => theme::KEYWORD,
        };
        let watch = match row.kind {
            RowKind::Watch(index) => Some(index),
            _ => None,
        };
        let remove = watch.map(|index| {
            div()
                .id(("unwatch", index))
                .flex_none()
                .child(icon("x", 12., theme::MUTED))
                .tooltip(|window, cx| Tooltip::new("Watch it no longer").build(window, cx))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if index < this.wanted.watches.len() {
                        this.wanted.watches.remove(index);
                        this.watches_changed(cx);
                    }
                }))
        });
        let fold = div()
            .w(ui(14.))
            .flex_none()
            .children(folds.then(|| fold_icon(row.open)));
        let full = SharedString::from(match variable.kind.is_empty() {
            true => variable.value.clone(),
            false => format!("{}\n{}", variable.kind, variable.value),
        });
        let mut parts = list_row(("value", index), false)
            .pl(ui(6. + 14. * row.depth as f32))
            .gap_1()
            .font_family(theme::code_font())
            .text_size(ui(12.))
            .child(fold)
            .children(watch.map(|_| icon("eye", 12., theme::LINE_NUMBER)));
        if !variable.name.is_empty() {
            parts = parts.child(
                div()
                    .flex_none()
                    .max_w(gpui::relative(0.5))
                    .truncate()
                    .text_color(rgb(name))
                    .child(variable.name.clone()),
            );
        }
        if matches!(row.kind, RowKind::Variable | RowKind::Watch(_)) {
            parts = parts.child(muted("="));
        }
        let editing = edited.is_some();
        let target = row.clone();
        let parts = parts
            .child(value)
            .children((!editing && !variable.kind.is_empty()).then(|| {
                div()
                    .flex_shrink(1.)
                    .max_w(gpui::relative(0.4))
                    .truncate()
                    .text_color(rgb(theme::LINE_NUMBER))
                    .child(variable.kind.clone())
            }))
            .children(remove)
            .when(!editing && !full.is_empty(), |parts| {
                parts.tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
            })
            .on_click(
                cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                    if this.editing.is_some() {
                        return;
                    }
                    if event.click_count() == 2 && this.can_set(&target) {
                        this.edit(target.clone(), window, cx);
                    } else if folds {
                        this.toggle(path.clone(), cx);
                    }
                }),
            );
        if !matches!(row.kind, RowKind::Variable | RowKind::Watch(_)) {
            return parts.into_any_element();
        }
        self.value_menu(parts, row.clone(), cx)
    }

    fn can_set(&self, row: &Row) -> bool {
        self.live()
            .is_some_and(|session| session.can_set(&row.variable, row.parent))
    }

    fn value_menu(
        &self,
        parts: Stateful<gpui::Div>,
        row: Row,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let this = cx.weak_entity();
        parts
            .context_menu(move |menu, _, cx| {
                let Some(view) = this.upgrade() else {
                    return menu;
                };
                let session = view.read(cx).live();
                let can = |name| session.as_ref().is_some_and(|s| s.state().can(name));
                let (watches, reads) = (
                    can("supportsDataBreakpoints"),
                    can("supportsReadMemoryRequest"),
                );
                let sets = view.read(cx).can_set(&row);
                let item = |label: &'static str,
                            act: fn(&mut Self, &Row, &mut Window, &mut Context<Self>)| {
                    let (this, row) = (this.clone(), row.clone());
                    PopupMenuItem::new(label).on_click(move |_, window, cx| {
                        // Fails only if the panel has closed.
                        let _ = this.update(cx, |this, cx| act(this, &row, window, cx));
                    })
                };
                let expression = row.variable.expression.is_some();
                let mut menu = menu
                    .item(
                        item("Change the value", |this, row, window, cx| {
                            this.edit(row.clone(), window, cx);
                        })
                        .disabled(!sets),
                    )
                    .item(item("Copy the value", |_, row, _, cx| {
                        let text = row.variable.value.clone();
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    }))
                    .item(
                        item("Watch", |this, row, _, cx| {
                            let expression = row.variable.expression.clone();
                            this.add_watch(expression.unwrap_or_default(), cx);
                        })
                        .disabled(!expression),
                    );
                if watches {
                    menu = menu.item(item("Stop when it changes", |this, row, _, cx| {
                        this.stop_at_change(row, cx);
                    }));
                }
                if reads && row.variable.memory.is_some() {
                    menu = menu.item(item("Show it in memory", |this, row, _, cx| {
                        let name = row.variable.name.clone();
                        if let Some(address) = row.variable.memory.clone() {
                            this.show_memory(name, address, 0, cx);
                        }
                    }));
                }
                menu
            })
            .into_any_element()
    }

    fn console_part(&self, session: &Session, cx: &mut Context<Self>) -> AnyElement {
        let lines = session.state().console.len();
        let list = uniform_list(
            "console",
            lines,
            cx.processor(|this, range: Range<usize>, _, _| {
                let Some(session) = this.session() else {
                    return Vec::new();
                };
                let state = session.state();
                let lines = range.filter_map(|index| state.console.get(index));
                let rows = lines.map(|line| {
                    let own = line.starts_with("> ");
                    div()
                        .px_3()
                        .whitespace_nowrap()
                        .when(own, |row| row.text_color(rgb(theme::LINK)))
                        // An empty one would have no height.
                        .child(SharedString::from(match line.is_empty() {
                            true => " ".into(),
                            false => line.clone(),
                        }))
                });
                rows.collect()
            }),
        );
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                list.track_scroll(&self.console)
                    .flex_1()
                    .min_h_0()
                    .font_family(theme::code_font())
                    .text_size(ui(12.)),
            )
            .child(
                div()
                    .flex_none()
                    .px_2()
                    .border_t_1()
                    .border_color(rgb(theme::BORDER))
                    .capture_key_down(cx.listener(
                        |this, event: &gpui::KeyDownEvent, window, cx| {
                            let key = &event.keystroke;
                            if key.modifiers.modified() || !matches!(&key.key[..], "up" | "down") {
                                return;
                            }
                            this.recall(key.key == "up", window, cx);
                            cx.stop_propagation();
                        },
                    ))
                    .child(Input::new(&self.talk).appearance(false)),
            )
            .into_any_element()
    }

    fn machine_part(&self, session: &Session, cx: &mut Context<Self>) -> AnyElement {
        let can = session.state().can("supportsDisassembleRequest");
        let current = self.code_at.as_ref().map(|(_, address)| number(address));
        let code = match can && !self.code.is_empty() {
            true => uniform_list(
                "instructions",
                self.code.len(),
                cx.processor(move |this, range: Range<usize>, _, _| {
                    let rows = this.code[range].iter().map(|one| {
                        let here = Some(number(&one.address)) == current;
                        let start = one.symbol.as_ref();
                        div()
                            .px_3()
                            .flex()
                            .gap_3()
                            .whitespace_nowrap()
                            .when(here, |row| row.bg(stopped_color()))
                            .child(muted(one.address.clone()))
                            .child(
                                div()
                                    .flex_none()
                                    .w(ui(170.))
                                    .truncate()
                                    .text_color(rgb(theme::LINE_NUMBER))
                                    .child(one.bytes.clone()),
                            )
                            .child(div().flex_none().child(one.text.clone()))
                            .children(start.map(|name| muted(format!("; {name}"))))
                            .children(one.line.map(|line| muted(format!("; line {}", line + 1))))
                    });
                    rows.collect()
                }),
            )
            .track_scroll(&self.code_scroll)
            .flex_1()
            .min_h_0()
            .into_any_element(),
            false => notice(match can {
                true => "Stop the program to see its instructions",
                false => "This debugger cannot show instructions",
            })
            .into_any_element(),
        };
        let memory = self.memory.as_ref().map(|memory| {
            let step = |name: &'static str, by: i64, cx: &mut Context<Self>| {
                let (title, address) = (memory.name.clone(), memory.address.clone());
                let offset = memory.offset + by;
                icon_segment(name, name, false).on_click(cx.listener(move |this, _, _, cx| {
                    this.show_memory(title.clone(), address.clone(), offset, cx);
                }))
            };
            let first = memory.first;
            let rows = memory.bytes.chunks(MEMORY_ROW).enumerate();
            let rows = rows.map(|(index, bytes)| {
                let at = first.wrapping_add((index * MEMORY_ROW) as u64);
                div().px_3().whitespace_nowrap().child(dump(at, bytes))
            });
            let rows: Vec<_> = rows.collect();
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .border_l_1()
                .border_color(rgb(theme::BORDER))
                .child(
                    div()
                        .flex_none()
                        .px_3()
                        .py_1()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(ellipsis(format!("Memory of {}", memory.name)))
                        .child(
                            segments()
                                .child(step("arrow-up", -(MEMORY as i64), cx))
                                .child(step("arrow-down", MEMORY as i64, cx)),
                        )
                        .child(segments().child(
                            icon_segment("close-memory", "x", false).on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.memory = None;
                                    cx.notify();
                                },
                            )),
                        )),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scrollbar()
                        .children(rows),
                )
        });
        div()
            .size_full()
            .flex()
            .font_family(theme::code_font())
            .text_size(ui(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(code),
            )
            .children(memory)
            .into_any_element()
    }
}

impl Render for DebugView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = self.session();
        let (stop, problem, waits) = session.as_ref().map_or((None, None, None), |session| {
            let state = session.state();
            let stopped = state.is_stopped();
            let waits = match state.phase {
                Phase::Starting => Some(state.progress.clone().unwrap_or("Starting".into())),
                Phase::Running => Some(state.progress.clone().unwrap_or("Running".into())),
                Phase::Ended => Some("The program has ended".into()),
                Phase::Stopped => None,
            };
            let stop = state.stop.clone().filter(|_| stopped);
            (stop, state.problem.clone(), waits)
        });
        let body = match (&session, self.part) {
            (None, _) => notice("The program has not started yet").into_any_element(),
            (Some(session), Part::Console) => self.console_part(session, cx),
            (Some(_), _) if waits.is_some() => {
                notice(waits.clone().unwrap_or_default()).into_any_element()
            }
            (Some(session), Part::Machine) => self.machine_part(session, cx),
            (Some(session), _) => self.state_part(session, cx),
        };
        let line = |text: String, bad: bool| {
            div()
                .flex_none()
                .px_3()
                .py_1()
                .border_b_1()
                .border_color(rgb(theme::BORDER))
                .when(bad, |line| line.bg(rgb(theme::CONFLICT_BACK)))
                .child(text)
        };
        // What the header does not say already.
        let stop = stop.filter(|stop| stop.bad || stop.text.is_some());
        let stop = stop.map(|stop| {
            let text = match &stop.text {
                Some(text) => format!("{}: {text}", stop.title),
                None => stop.title.clone(),
            };
            line(text, stop.bad)
        });
        let problem = self.problem.clone().or(problem);
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(theme::EDITOR))
            .children(stop)
            .children(problem.map(|problem| line(problem, true)))
            .child(div().flex_1().min_h_0().w_full().child(body))
    }
}

/// The background of the line where the program is.
pub(crate) fn stopped_color() -> gpui::Hsla {
    gpui::Hsla::from(rgb(theme::PARTIAL)).opacity(0.2)
}

/// The value of an address such as `0x7fff`.
fn number(address: &str) -> u64 {
    match address.strip_prefix("0x") {
        Some(digits) => u64::from_str_radix(digits, 16),
        None => address.parse(),
    }
    .unwrap_or_default()
}

/// Bytes as numbers and as text.
fn dump(at: u64, bytes: &[u8]) -> String {
    let numbers: Vec<_> = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    let text = bytes.iter().map(|&byte| match byte {
        b' '..=b'~' => byte as char,
        _ => '.',
    });
    let numbers = numbers.join(" ");
    let width = MEMORY_ROW * 3 - 1;
    format!("{at:#014x}  {numbers:width$}  {}", text.collect::<String>())
}

/// A value as it fits beside the code, or nothing if it says nothing there.
fn short(variable: &Variable) -> String {
    let value = variable.shown();
    let value = value.split_whitespace().collect::<Vec<_>>();
    let value = value.join(" ");
    if value == variable.kind || matches!(&value[..], "{...}" | "{\u{2026}}") {
        return String::new();
    }
    match value.char_indices().nth(BESIDE) {
        Some((at, _)) => format!("{}\u{2026}", &value[..at]),
        None => value,
    }
}

/// The names in a line of code.
fn words(line: &str) -> impl Iterator<Item = &str> {
    let words = line.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '$');
    words.filter(|word| !word.is_empty())
}

/// The expression around a byte of a line: a name with what it is a part of.
pub(crate) fn expression_at(line: &str, at: usize) -> Option<Range<usize>> {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let end = line[at..]
        .find(|c| !is_word(c))
        .map_or(line.len(), |n| at + n);
    let mut start = line[..at].rfind(|c| !is_word(c)).map_or(0, |found| {
        found + line[found..].chars().next().map_or(1, char::len_utf8)
    });
    if start == end || line[start..].starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    loop {
        let before = &line[..start];
        let before = ["->", "::", "."]
            .iter()
            .find_map(|joint| before.strip_suffix(joint));
        let Some(before) = before else {
            break;
        };
        let word = before.rfind(|c| !is_word(c)).map_or(0, |found| {
            found + before[found..].chars().next().map_or(1, char::len_utf8)
        });
        if word == before.len() {
            // Such as the result of a call.
            return None;
        }
        start = word;
    }
    Some(start..end)
}

/// The value of what the mouse is on.
pub(crate) struct Hover {
    /// The line and the bytes in it.
    pub spot: (usize, Range<usize>),
    pub at: gpui::Point<gpui::Pixels>,
    text: Option<SharedString>,
    _reading: Option<Job<()>>,
}

impl VersoWindow {
    /// Asks the current session something about its state.
    fn session_state<T>(&self, cx: &App, ask: impl FnOnce(&State) -> T) -> Option<T> {
        let session = self.debugging()?.read(cx).live()?;
        let state = session.state();
        Some(ask(&state))
    }

    pub(crate) fn can_debug(&self, command: Command, cx: &App) -> bool {
        let stopped = |can: Option<&str>| {
            let ask = |state: &State| state.is_stopped() && can.is_none_or(|can| state.can(can));
            self.session_state(cx, ask) == Some(true)
        };
        match command {
            Command::Pause => {
                let running = |state: &State| state.phase == Phase::Running;
                self.session_state(cx, running) == Some(true)
            }
            Command::Continue | Command::StepOver | Command::StepInto | Command::StepOut => {
                stopped(None)
            }
            Command::StepBack | Command::ContinueBack => stopped(Some("supportsStepBack")),
            Command::ChooseStep => stopped(Some("supportsStepInTargetsRequest")),
            Command::RunToCursor => stopped(None) && self.line_for_breakpoint().is_some(),
            Command::SetNextLine => {
                stopped(Some("supportsGotoTargetsRequest")) && self.line_for_breakpoint().is_some()
            }
            Command::WatchSelection => stopped(None) && self.selected_expression().is_some(),
            _ => false,
        }
    }

    pub(crate) fn run_debugger(&mut self, command: Command, cx: &mut Context<Self>) {
        let place = self.line_for_breakpoint();
        let expression = self.selected_expression();
        let Some(view) = self.debugging().cloned() else {
            return;
        };
        let step = match command {
            Command::Continue => Some(Step::Continue),
            Command::StepOver => Some(Step::Over),
            Command::StepInto => Some(Step::Into),
            Command::StepOut => Some(Step::Out),
            Command::StepBack => Some(Step::Back),
            Command::ContinueBack => Some(Step::ContinueBack),
            _ => None,
        };
        view.update(cx, |view, cx| match (command, step, place) {
            (_, Some(step), _) => view.step(step, cx),
            (Command::Pause, ..) => view.act(Session::pause, cx),
            (Command::ChooseStep, ..) => {
                view.show(Part::State, cx);
                view.choose_target(cx);
            }
            (Command::WatchSelection, ..) => {
                view.add_watch(expression.unwrap_or_default(), cx);
            }
            (Command::RunToCursor, _, Some((path, line))) => {
                let line = view.plan.sources.built(&path, line);
                view.act(move |session| session.run_to(&path, line), cx);
            }
            (Command::SetNextLine, _, Some((path, line))) => {
                let line = view.plan.sources.built(&path, line);
                view.act(move |session| session.go_to(&path, line), cx);
            }
            _ => {}
        });
    }

    /// The selected code, or the name at the caret.
    fn selected_expression(&self) -> Option<String> {
        let document = self.code().document().filter(|_| self.reads_code())?;
        let buffer = &document.after.buffer;
        let range = buffer.selection().range();
        let line = buffer.line(buffer.line_at(range.start));
        if !range.is_empty() {
            let text = buffer.text()[range.clone()].trim();
            return (range.end <= line.end && !text.is_empty()).then(|| text.to_owned());
        }
        let text = &buffer.text()[line.clone()];
        let found = expression_at(text, range.start - line.start)?;
        Some(text[found].to_owned())
    }

    /// What the current debugger made of the breakpoints. `None` without one.
    pub(crate) fn accepted(&self, cx: &App) -> Option<HashMap<u64, Accepted>> {
        let accepted = self.session_state(cx, |state| {
            (state.phase != Phase::Starting).then(|| state.accepted.clone())
        });
        let mut accepted = accepted.flatten()?;
        let sources = &self.debugging()?.read(cx).plan.sources;
        for breakpoint in &self.breakpoints.marks().breakpoints {
            if let At::Line { path, .. } = &breakpoint.at
                && let Some(accepted) = accepted.get_mut(&breakpoint.id)
            {
                accepted.line = accepted.line.map(|line| sources.now(path, line));
            }
        }
        Some(accepted)
    }

    /// Tells everything that is being debugged about the breakpoints.
    pub(crate) fn send_breakpoints(&self, cx: &App) {
        for view in self.debug_views() {
            let plan = view.read(cx).plan.clone();
            if view.read(cx).live().is_some() {
                std::thread::spawn(move || plan.send());
            }
        }
    }

    /// Takes in what changed in a program that is being debugged.
    pub(crate) fn follow_debugger(
        &mut self,
        id: u64,
        view: &Entity<DebugView>,
        cx: &mut Context<Self>,
    ) {
        let news = view.update(cx, DebugView::follow);
        if let Some(session) = view.read(cx).session() {
            // The debugger said which exceptions it knows.
            let name = &session.debugger().name;
            let offered = session.marks().exceptions.remove(name);
            let mut marks = self.breakpoints.marks();
            if let Some(offered) = offered {
                let known = marks.exceptions.get(name);
                let same = known.is_some_and(|known| {
                    let ids = known.iter().map(|filter| &filter.id);
                    ids.eq(offered.iter().map(|filter| &filter.id))
                });
                if !same {
                    marks.exceptions.insert(name.clone(), offered);
                }
            }
        }
        if news.is_some() || view.read(cx).place().is_none() {
            // It was the value at another stop.
            self.hover = None;
        }
        match news {
            Some(News::Stopped) => {
                let place = view.read(cx).place();
                view.update(cx, |view, cx| {
                    if view.part == Part::Terminal {
                        view.show(Part::State, cx);
                    }
                });
                self.show_run(id, cx);
                self.refocus = true;
                if let Some((path, line, _)) = place {
                    self.show_line(path, line, cx);
                }
            }
            Some(News::Ended) => {
                view.update(cx, |view, cx| view.show(Part::Terminal, cx));
                self.refocus = true;
                let live = self.debug_views();
                let live = live.filter_map(|view| Some(view.read(cx).live()?.id()));
                let live: Vec<_> = live.collect();
                let mut marks = self.breakpoints.marks();
                // Only the debugger that gave these their names knows them.
                marks.breakpoints.retain(|breakpoint| match &breakpoint.at {
                    At::Data { session, .. } => live.contains(session),
                    _ => true,
                });
            }
            None => {}
        }
    }

    pub(crate) fn note_debug_event(
        &mut self,
        event: &DebugEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            DebugEvent::Go(path, line) => self.show_line(path.clone(), *line, cx),
            DebugEvent::Watch(watches) => {
                self.breakpoints.watches = watches.clone();
                self.breakpoints_changed(window, cx);
            }
            DebugEvent::StopAtChange(name, id, session) => {
                self.breakpoints.marks().add(At::Data {
                    name: name.clone(),
                    id: id.clone(),
                    session: *session,
                });
                self.breakpoints_changed(window, cx);
            }
        }
    }

    /// Adds where the program is and its values to what is drawn beside the
    /// code.
    pub(crate) fn add_debugging(&self, path: &Path, gutter: &mut Gutter, cx: &App) {
        let Some(document) = self.code().document() else {
            return;
        };
        gutter.runs = self.states_of_runs(path, &document.runnables);
        let Some(view) = self.debugging().map(|view| view.read(cx)) else {
            return;
        };
        let buffer = &document.after.buffer;
        let Some((at, line, innermost)) = view.place() else {
            return;
        };
        if at != path || line >= buffer.line_count() {
            return;
        }
        gutter.stopped = Some((line, innermost));
        let stop = view.live().and_then(|session| session.state().stop.clone());
        gutter.reason = stop.filter(|stop| innermost || stop.bad).and_then(|stop| {
            match (stop.text, stop.bad) {
                (Some(text), _) => Some(format!("{}: {text}", stop.title).into()),
                (None, true) => Some(stop.title.into()),
                (None, false) => None,
            }
        });
        let around = document.function_around(line).unwrap_or(line..line);
        let text = |line| &buffer.text()[buffer.line(line)];
        gutter.values = view.beside(around, line, text);
    }

    /// Shows the value of what the mouse is on.
    pub(crate) fn hover_code(
        &mut self,
        on: Option<(usize, usize)>,
        at: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let found = on
            .filter(|_| self.path_for_breakpoints().is_some())
            .and_then(|(line, byte)| {
                let buffer = &self.code().document()?.after.buffer;
                let text = &buffer.text()[buffer.line(line)];
                let range = expression_at(text, byte)?;
                Some(((line, range.clone()), text[range].to_owned()))
            });
        let Some((spot, expression)) = found else {
            if self.hover.take().is_some() {
                cx.notify();
            }
            return;
        };
        if self.hover.as_ref().is_some_and(|hover| hover.spot == spot) {
            return;
        }
        let shown = self.hover.take().is_some();
        let Some(view) = self.debugging().map(|view| view.read(cx)) else {
            return;
        };
        let session = view.live();
        let frame = session.as_ref().and_then(|s| moment(&s.state()));
        let (Some(session), Some((_, frame))) = (session, frame) else {
            return;
        };
        let known = view.known(&expression).cloned();
        let reading = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(HOVER).await;
            let name = expression.clone();
            let variable = match known {
                Some(known) => Some(known),
                None => {
                    let ask = move || session.evaluate(&expression, frame, "hover").ok();
                    on_thread(ask).await.ok().flatten()
                }
            };
            // Fails only if the window has closed.
            let _ = this.update(cx, |this, cx| {
                if let (Some(hover), Some(variable)) = (&mut this.hover, variable) {
                    let kind = match variable.kind.is_empty() {
                        true => String::new(),
                        false => format!("\n{}", variable.kind),
                    };
                    hover.text = Some(format!("{name} = {}{kind}", variable.shown()).into());
                    cx.notify();
                }
            });
        });
        self.hover = Some(Hover {
            spot,
            at,
            text: None,
            _reading: Some(reading),
        });
        if shown {
            cx.notify();
        }
    }

    /// The value of what the mouse is on, beside the mouse.
    pub(crate) fn hovered_value(&self) -> Option<AnyElement> {
        let hover = self.hover.as_ref()?;
        let text = hover.text.clone()?;
        let place = hover.at + gpui::point(ui(8.), ui(16.));
        let value = div()
            .max_w(ui(600.))
            .px_2()
            .py_1()
            .bg(rgb(theme::HOVERED))
            .border_1()
            .border_color(rgb(theme::CONTROL_LINE))
            .rounded(ui(4.))
            .shadow_lg()
            .font_family(theme::code_font())
            .text_size(ui(12.))
            .child(text);
        let value = gpui::anchored()
            .position(place)
            .snap_to_window()
            .child(value);
        Some(gpui::deferred(value).with_priority(1).into_any_element())
    }

    /// The buttons to go on with the program.
    pub(crate) fn step_buttons(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (stopped, back, chooses) = self.session_state(cx, |state| {
            let chooses = state.can("supportsStepInTargetsRequest");
            (state.is_stopped(), state.can("supportsStepBack"), chooses)
        })?;
        let button = |icon, command, cx: &mut Context<Self>| {
            let on = self.can_debug(command, cx);
            command_icon(icon, command, false, cx).when(!on, |button| button.opacity(0.4))
        };
        let go = match stopped {
            true => button("play", Command::Continue, cx),
            false => button("pause", Command::Pause, cx),
        };
        let buttons = segments()
            .child(go)
            .child(button("redo-dot", Command::StepOver, cx))
            .child(button("arrow-down-to-dot", Command::StepInto, cx))
            .child(button("arrow-up-from-dot", Command::StepOut, cx))
            .children(chooses.then(|| button("list-tree", Command::ChooseStep, cx)));
        let buttons = match back {
            true => buttons
                .child(button("undo-dot", Command::StepBack, cx))
                .child(button("rotate-ccw", Command::ContinueBack, cx)),
            false => buttons,
        };
        Some(buttons.into_any_element())
    }

    /// Chooses the part of the panel.
    pub(crate) fn debug_parts(
        &self,
        view: &Entity<DebugView>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let shown = view.read(cx).part;
        let part = |label: &'static str, part: Part, cx: &mut Context<Self>| {
            let view = view.clone();
            segment(label, shown == part).on_click(cx.listener(move |this, _, _, cx| {
                view.update(cx, |view, cx| view.show(part, cx));
                this.refocus = true;
                cx.notify();
            }))
        };
        segments()
            .child(part("Debugger", Part::State, cx))
            .child(part("Terminal", Part::Terminal, cx))
            .child(part("Console", Part::Console, cx))
            .child(part("Assembly", Part::Machine, cx))
            .into_any_element()
    }

    /// Puts what was said between Verso and the debugger into a file and opens
    /// that.
    pub(crate) fn show_debug_log(&self, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.debug_views().find_map(|view| view.read(cx).session());
        let Some(session) = session else {
            return;
        };
        let folder = dirs::cache_dir().unwrap_or_else(std::env::temp_dir);
        let folder = folder.join("verso");
        let path = folder.join(format!("debugger-{}.log", std::process::id()));
        match write_privately(&folder, &path, &session.log()) {
            Ok(()) => cx.open_with_system(&path),
            Err(error) => {
                let error = error.to_string();
                warn("The log could not be written", &error, window, cx);
            }
        }
    }

    pub(crate) fn has_debug_log(&self, cx: &App) -> bool {
        self.debug_views()
            .any(|view| view.read(cx).session().is_some())
    }
}

/// Writes a file that only the reader can open, as values can be secret.
fn write_privately(folder: &Path, path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    std::fs::create_dir_all(folder)?;
    let old = std::fs::remove_file(path);
    if let Err(error) = old
        && error.kind() != std::io::ErrorKind::NotFound
    {
        return Err(error);
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(text.as_bytes())
}

/// How a program that is being debugged is doing, in words.
pub(crate) fn summary(session: &Session) -> Option<(String, bool)> {
    let state = session.state();
    let text = match state.phase {
        Phase::Starting => "Starting".into(),
        Phase::Running => "Debugging".into(),
        Phase::Stopped => match &state.stop {
            Some(stop) => format!("Paused: {}", stop.title),
            None => "Paused".into(),
        },
        Phase::Ended => return None,
    };
    Some((text, state.is_stopped()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::tests::{open, settle};
    use crate::runs::tests::wait;
    use crate::window::Files;
    use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext};
    use std::time::Instant;
    use verso_core::RepoPath;

    #[test]
    fn an_expression_is_found_under_the_mouse() {
        let of = |line: &str, at| expression_at(line, at).map(|range| line[range].to_owned());
        assert_eq!(of("let x = self.point.x;", 14), Some("self.point".into()));
        assert_eq!(of("let x = self.point.x;", 19), Some("self.point.x".into()));
        assert_eq!(of("a->b", 3), Some("a->b".into()));
        assert_eq!(of("f(a).b", 5), None);
        assert_eq!(of("x + 12", 4), None);
        assert_eq!(of("x + 12", 2), None);
        assert_eq!(of("é = ü", 5), Some("ü".into()));
        assert_eq!(of("", 0), None);
    }

    #[test]
    fn memory_is_written_as_numbers_and_text() {
        let row = dump(0x10, b"ab\0");
        assert!(row.starts_with("0x000000000010  61 62 00 "));
        assert!(row.ends_with("  ab."));
        assert_eq!(number("0x1f"), 31);
        assert_eq!(number("12"), 12);
    }

    const LIBRARY: &str = r#"pub fn add(a: i32, b: i32) -> i32 {
    let sum = a + b;
    sum
}
#[cfg(test)]
mod tests {
    #[test]
    fn adds() {
        let first = 41;
        let list = vec![first, 7];
        let sum = super::add(first, 1);
        assert_eq!(sum, 0, "{list:?}");
    }
}
"#;

    fn line_of(view: &VersoWindow) -> Option<usize> {
        view.code().gutter.stopped.map(|(line, _)| line)
    }

    fn click(name: String, button: MouseButton, cx: &mut VisualTestContext) {
        let name = name.leak();
        let at = cx.debug_bounds(name).unwrap_or_else(|| panic!("no {name}"));
        cx.simulate_mouse_down(at.center(), button, Modifiers::default());
        cx.simulate_mouse_up(at.center(), button, Modifiers::default());
        settle(cx);
    }

    /// Opens a small project at its failing test. `None` without the debugger.
    fn open_test<'a>(
        root: &Path,
        name: &str,
        cx: &'a mut TestAppContext,
    ) -> Option<(Entity<VersoWindow>, &'a mut VisualTestContext)> {
        let debuggers = Debuggers::builtin();
        if let Err(problem) = debuggers.named(name).unwrap().installed(root) {
            eprintln!("skipped: {problem}");
            return None;
        }
        let manifest = "[workspace]\n[package]\nname = \"small\"\nedition = \"2024\"\n";
        std::fs::write(root.join("Cargo.toml"), manifest).unwrap();
        std::fs::create_dir(root.join("src")).unwrap();
        std::fs::write(root.join("src/lib.rs"), LIBRARY).unwrap();
        let (view, cx) = open(root, ["old\n", "new\n"], cx);
        cx.executor().allow_parking();
        wait(&view, cx, |view| !view.breakpoints.offers.is_empty());
        view.update_in(cx, |view, window, cx| {
            view.choose_debugger("rust".into(), name.into(), window, cx);
            let at = LIBRARY.find("adds").unwrap();
            view.open_at(RepoPath::new("src/lib.rs"), false, at..at, cx);
        });
        wait(&view, cx, VersoWindow::can_run_here);
        settle(cx);
        Some((view, cx))
    }

    /// Debugs a failing test from its line with one debugger.
    fn debug_a_test(name: &str, cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(directory.path()).unwrap();
        let Some((view, cx)) = open_test(&root, name, cx) else {
            return;
        };
        click("number-10".into(), MouseButton::Left, cx);
        view.read_with(cx, |view, _| assert_eq!(view.code().gutter.marks.len(), 1));

        cx.simulate_keystrokes("ctrl-shift-f5");
        wait(&view, cx, |view| !view.code().gutter.runs.is_empty());
        wait(&view, cx, |view| line_of(view) == Some(10));
        let rows = |view: &VersoWindow, cx: &App| {
            let view = view.debugging().unwrap().read(cx);
            view.rows.clone()
        };
        let value = |name: &str, view: &gpui::Entity<VersoWindow>, cx: &mut VisualTestContext| {
            let until = Instant::now() + Duration::from_secs(10);
            loop {
                cx.executor().advance_clock(Duration::from_millis(50));
                settle(cx);
                let found = view.read_with(cx, |view, cx| {
                    let rows = rows(view, cx);
                    // Something watched can still be there from the stop before.
                    let mut own = rows.iter().filter(|row| !row.path.starts_with("watch/"));
                    let row = own.find(|row| row.variable.name == name);
                    row.map(|row| row.variable.value.clone())
                });
                if let Some(found) = found {
                    return found;
                }
                assert!(Instant::now() < until, "no {name}");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        assert_eq!(value("first", &view, cx), "41");
        view.read_with(cx, |view, cx| {
            assert!(view.shows_output());
            let (_, paused) =
                summary(&view.debugging().unwrap().read(cx).session().unwrap()).unwrap();
            assert!(paused);
            let gutter = &view.code().gutter;
            assert_eq!(gutter.runs.get(&7).unwrap().0, "pause");
            assert_eq!(gutter.values.get(&8).unwrap(), "first = 41");
            let mark = &gutter.marks[&10];
            assert_eq!(mark.look, crate::breakpoints::Look::On, "{}", mark.hint);
        });

        // Parts are read once they are opened.
        view.update(cx, |view, cx| {
            let debug = view.debugging().unwrap().clone();
            debug.update(cx, |debug, cx| {
                debug.add_watch("first".into(), cx);
                let list = debug.rows.iter().find(|row| row.variable.name == "list");
                let path = list.unwrap().path.clone();
                debug.toggle(path, cx);
            });
        });
        wait(&view, cx, |view| {
            view.code().gutter.stopped.is_some() && view.breakpoints.watches.len() == 1
        });
        // On Windows, LLDB also shows that a number has no parts.
        let element = value("[1]", &view, cx);
        assert_eq!(element.trim_end_matches(" {}"), "7");

        cx.simulate_keystrokes("f11");
        wait(&view, cx, |view| line_of(view).is_some_and(|line| line < 4));
        // On Windows it first stops where the arguments are not there yet.
        if view.read_with(cx, |view, _| line_of(view)) == Some(0) {
            cx.simulate_keystrokes("f10");
            wait(&view, cx, |view| line_of(view) == Some(1));
        }
        // What was there a line earlier is shown until this is read.
        let until = Instant::now() + Duration::from_secs(10);
        while value("a", &view, cx) != "41" {
            assert!(Instant::now() < until);
        }
        cx.simulate_keystrokes("shift-f11");
        wait(&view, cx, |view| line_of(view).is_some_and(|line| line > 4));

        // Values can be changed.
        value("first", &view, cx);
        view.update_in(cx, |view, window, cx| {
            let debug = view.debugging().unwrap().clone();
            debug.update(cx, |debug, cx| {
                let first = debug.rows.iter().find(|row| row.path == "own/first");
                let first = first.unwrap().clone();
                assert!(debug.can_set(&first));
                debug.edit(first, window, cx);
            });
        });
        settle(cx);
        cx.simulate_input("5");
        cx.simulate_keystrokes("enter");
        let until = Instant::now() + Duration::from_secs(10);
        while value("first", &view, cx) != "5" {
            assert!(Instant::now() < until);
        }

        // The failing check is a panic.
        view.update_in(cx, |view, window, cx| {
            view.run(Command::Continue, window, cx)
        });
        wait(&view, cx, |view| view.code().gutter.reason.is_some());
        view.read_with(cx, |view, _| {
            let gutter = &view.code().gutter;
            assert_eq!(line_of(view), Some(11));
            let reason = gutter.reason.clone().unwrap();
            assert!(reason.starts_with("Rust panics"), "{reason}");
        });
        view.update_in(cx, |view, window, cx| {
            view.run(Command::Continue, window, cx)
        });
        // What is beside the code follows when it is drawn next.
        wait(&view, cx, |view| {
            let gone = line_of(view).is_none() && view.code().gutter.runs.is_empty();
            gone && view.running().is_empty()
        });
        view.update(cx, |view, cx| view.show_files(Files::Breakpoints, cx));
        settle(cx);

        // Stopping in the middle.
        cx.simulate_keystrokes("shift-f9");
        wait(&view, cx, |view| line_of(view) == Some(10));
        cx.simulate_keystrokes("shift-f5");
        wait(&view, cx, |view| view.running().is_empty());
    }

    /// The program was built before the edits, so its lines are other ones.
    #[gpui::test]
    fn a_file_is_edited_while_it_is_debugged(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(directory.path()).unwrap();
        let Some((view, cx)) = open_test(&root, "LLDB for Rust", cx) else {
            return;
        };
        click("number-8".into(), MouseButton::Left, cx);
        cx.simulate_keystrokes("ctrl-shift-f5");
        wait(&view, cx, |view| line_of(view) == Some(8));
        view.update(cx, |view, _| view.code_mut().go_to(0..0));
        cx.simulate_keystrokes("enter enter");
        settle(cx);
        view.read_with(cx, |view, _| {
            assert_eq!(line_of(view), Some(10));
            assert!(view.code().gutter.marks.contains_key(&10));
        });
        // Another one, at the line of `let sum` as it is now.
        click("number-12".into(), MouseButton::Left, cx);
        wait(&view, cx, |view| {
            let marks = &view.code().gutter.marks;
            marks.len() == 2
                && marks
                    .values()
                    .all(|m| m.look == crate::breakpoints::Look::On)
        });
        let hint = view.read_with(cx, |view, _| view.code().gutter.marks[&12].hint.clone());
        assert!(!hint.contains("instead"), "{hint}");
        view.update_in(cx, |view, window, cx| {
            view.run(Command::Continue, window, cx)
        });
        wait(&view, cx, |view| line_of(view) == Some(12));
        cx.simulate_keystrokes("shift-f5");
        wait(&view, cx, |view| view.running().is_empty());
    }

    fn stop_early(name: &str, cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(directory.path()).unwrap();
        let Some((view, cx)) = open_test(&root, name, cx) else {
            return;
        };
        click("number-10".into(), MouseButton::Left, cx);
        cx.simulate_keystrokes("ctrl-shift-f5");
        wait(&view, cx, |view| view.debug_views().next().is_some());
        let plan = view.read_with(cx, |view, cx| {
            view.debug_views().next().unwrap().read(cx).plan.clone()
        });
        let until = Instant::now() + Duration::from_secs(30);
        while plan.session().is_none() {
            assert!(Instant::now() < until);
            std::thread::yield_now();
        }
        view.update_in(cx, |view, window, cx| {
            view.run(Command::StopRun, window, cx)
        });
        wait(&view, cx, |view| view.running().is_empty());
        assert_eq!(plan.session().unwrap().state().phase, Phase::Ended);
    }

    #[gpui::test]
    fn a_program_is_debugged_no_more_before_it_starts_with_lldb(cx: &mut TestAppContext) {
        stop_early("LLDB for Rust", cx);
    }

    #[gpui::test]
    fn a_program_is_debugged_no_more_before_it_starts_with_gdb(cx: &mut TestAppContext) {
        stop_early("GDB for Rust", cx);
    }

    #[cfg(unix)]
    #[gpui::test]
    fn opening_a_project_runs_nothing_of_it(cx: &mut TestAppContext) {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(directory.path()).unwrap();
        let (tools, ran) = (root.join(".venv/bin"), root.join("ran"));
        std::fs::create_dir_all(&tools).unwrap();
        std::fs::write(root.join("requirements.txt"), "").unwrap();
        let python = tools.join("python");
        std::fs::write(&python, format!("#!/bin/sh\ntouch '{}'\n", ran.display())).unwrap();
        std::fs::set_permissions(&python, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (view, cx) = open(&root, ["old\n", "new\n"], cx);
        cx.executor().allow_parking();
        wait(&view, cx, |view| !view.breakpoints.offers.is_empty());
        view.read_with(cx, |view, _| {
            let offer = &view.breakpoints.offers[0];
            assert_eq!(
                (&offer.language[..], offer.current.is_some()),
                ("python", true)
            );
        });
        assert!(!ran.exists());
    }

    #[gpui::test]
    fn a_test_is_debugged_with_lldb(cx: &mut TestAppContext) {
        debug_a_test("LLDB for Rust", cx);
    }

    #[gpui::test]
    fn a_test_is_debugged_with_gdb(cx: &mut TestAppContext) {
        debug_a_test("GDB for Rust", cx);
    }
}
