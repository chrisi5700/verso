//! One program being debugged.

use crate::client::{self, Client, Incoming, Request, lock};
use crate::config::{Blanks, fill_map};
use crate::values::Scope;
use crate::{At, Debugger, Filter, Marks, Variable};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};
use verso_core::background_command;

/// How many calls are read at once.
const FRAMES: usize = 50;
/// How long a debugger may take to end.
const END: Duration = Duration::from_secs(4);
/// How long what the program says may take to arrive after it stopped.
const SAID: Duration = Duration::from_millis(300);
const CONSOLE_LINES: usize = 5000;
/// Stands for the line to run to among the breakpoints.
const ONCE: u64 = u64::MAX;

/// What to debug.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Launch {
        program: String,
        /// What the program is asked to run instead of a file, such as a
        /// module of a language. Then `program` means nothing.
        module: Option<String>,
        arguments: Vec<String>,
        folder: PathBuf,
        environment: BTreeMap<String, String>,
    },
    Attach(u32),
}

pub struct Setup {
    pub debugger: Debugger,
    pub target: Target,
    /// What counts as the code of the project.
    pub project: PathBuf,
    /// The part of it that is debugged, if it has several.
    pub folder: PathBuf,
    pub marks: Marks,
}

/// What a session needs from whoever shows it. The functions are called from
/// several threads.
pub trait Host: Send + Sync {
    /// Something in [`Session::state`] is different.
    fn changed(&self);
    /// The program wrote this, and has no terminal of its own.
    fn output(&self, text: &str);
    /// Starts a program in a terminal without waiting for its end. Returns its
    /// number if that is known.
    fn run_in_terminal(&self, command: Command) -> Result<Option<u32>, String>;
    /// The file of a terminal that the program can use.
    fn terminal(&self) -> Option<PathBuf>;
    /// All output so far.
    fn said(&self) -> Vec<String>;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Starting,
    Running,
    Stopped,
    Ended,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thread {
    pub id: i64,
    pub name: String,
    pub stopped: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub id: i64,
    pub name: String,
    pub path: Option<PathBuf>,
    /// Starting at zero.
    pub line: Option<usize>,
    /// Where it is in memory.
    pub address: Option<String>,
    /// Whether it is the code of the project.
    pub own: bool,
}

/// Why the program does not run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stop {
    /// In words, such as "Breakpoint".
    pub title: String,
    /// Such as the message of an exception.
    pub text: Option<String>,
    /// Whether something went wrong in the program.
    pub bad: bool,
}

/// What the debugger made of a breakpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Accepted {
    pub good: bool,
    /// The line it is at instead, starting at zero.
    pub line: Option<usize>,
    pub message: Option<String>,
    /// How the debugger calls it.
    id: Option<i64>,
}

#[derive(Clone, Debug, Default)]
pub struct State {
    pub phase: Phase,
    pub threads: Vec<Thread>,
    /// The thread that is shown.
    pub thread: Option<i64>,
    pub stop: Option<Stop>,
    pub frames: Vec<Frame>,
    /// Whether there are more calls than those.
    pub more: bool,
    /// The number of the frame that is shown.
    pub frame: usize,
    /// Goes up with every stop, and when values may have changed.
    pub version: u64,
    /// How often it stopped.
    pub stops: u64,
    pub accepted: HashMap<u64, Accepted>,
    /// What the debugger and the reader said to each other.
    pub console: VecDeque<String>,
    /// What takes a while, such as reading symbols.
    pub progress: Option<String>,
    pub code: Option<i64>,
    /// What went wrong last.
    pub problem: Option<String>,
    can: Map<String, Value>,
}

impl State {
    /// Whether the debugger has a capability of the protocol.
    pub fn can(&self, name: &str) -> bool {
        self.can.get(name).and_then(Value::as_bool) == Some(true)
    }

    pub fn is_stopped(&self) -> bool {
        self.phase == Phase::Stopped
    }

    pub fn current_frame(&self) -> Option<&Frame> {
        self.frames.get(self.frame).filter(|_| self.is_stopped())
    }

    fn log(&mut self, text: &str) {
        for line in text.trim_end().lines() {
            if self.console.len() == CONSOLE_LINES {
                self.console.pop_front();
            }
            self.console.push_back(line.trim_end().to_owned());
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Continue,
    Over,
    Into,
    Out,
    Back,
    /// Runs back to the breakpoint before.
    ContinueBack,
}

/// A call in the current line that can be stepped into.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepTarget {
    pub id: i64,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Instruction {
    pub address: String,
    pub bytes: String,
    pub text: String,
    /// The function it starts.
    pub symbol: Option<String>,
    /// The line it was made from, if it is the first one of it.
    pub line: Option<usize>,
}

/// What the debugger knows of the marks.
#[derive(Default)]
struct Sent {
    paths: BTreeSet<PathBuf>,
    /// The kinds of exceptions by how the debugger calls their breakpoints,
    /// with what comes before their message.
    exceptions: HashMap<i64, (String, Option<String>)>,
    /// A line to run to once.
    once: Option<(PathBuf, usize)>,
    ready: bool,
}

type Part = (i64, Option<(usize, usize)>);

struct Inner {
    id: u64,
    setup: Setup,
    host: Arc<dyn Host>,
    state: Mutex<State>,
    client: Mutex<Option<Arc<Client>>>,
    marks: Mutex<Marks>,
    sent: Mutex<Sent>,
    /// Whether the reader wants it to end.
    stopping: AtomicBool,
    /// What was read since the last stop.
    values: Mutex<HashMap<Part, Arc<Vec<Variable>>>>,
}

/// Can be used from any thread. All clones are the same session. Most functions
/// wait for the debugger, so they must not be called while drawing.
#[derive(Clone)]
pub struct Session(Arc<Inner>);

fn text(value: &Value) -> Option<String> {
    let text = value.as_str().filter(|text| !text.trim().is_empty());
    text.map(|text| text.trim().to_owned())
}

/// Some call every stop after a breakpoint of their own.
fn useful(text: &str) -> bool {
    !text.to_lowercase().starts_with("breakpoint ")
}

/// Lines start at one between here and the debugger.
fn line(value: &Value) -> Option<usize> {
    value.as_u64()?.checked_sub(1).map(|line| line as usize)
}

impl Session {
    pub fn new(setup: Setup, host: Arc<dyn Host>) -> Self {
        static LAST: AtomicU64 = AtomicU64::new(0);
        Self(Arc::new(Inner {
            id: LAST.fetch_add(1, Ordering::Relaxed) + 1,
            marks: Mutex::new(setup.marks.clone()),
            setup,
            host,
            state: Mutex::default(),
            client: Mutex::default(),
            sent: Mutex::default(),
            stopping: AtomicBool::new(false),
            values: Mutex::default(),
        }))
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.0.state)
    }

    /// Tells it from all others.
    pub fn id(&self) -> u64 {
        self.0.id
    }

    pub fn debugger(&self) -> &Debugger {
        &self.0.setup.debugger
    }

    pub fn is_attached(&self) -> bool {
        matches!(self.0.setup.target, Target::Attach(_))
    }

    /// Which breakpoints and exceptions it uses. Those of the debugger are
    /// known once it runs.
    pub fn marks(&self) -> Marks {
        lock(&self.0.marks).clone()
    }

    /// What was said on the connection.
    pub fn log(&self) -> String {
        let client = lock(&self.0.client).clone();
        client.map(|client| client.log()).unwrap_or_default()
    }

    fn client(&self) -> Result<Arc<Client>, String> {
        let client = lock(&self.0.client).clone();
        client.ok_or_else(|| "The debugger does not run.".into())
    }

    fn ask(&self, command: &str, arguments: Value) -> Result<Value, String> {
        self.client()?.ask(command, arguments)
    }

    fn change(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.state());
        self.0.host.changed();
    }

    fn is_stopping(&self) -> bool {
        self.0.stopping.load(Ordering::SeqCst)
    }

    /// Debugs the program until it ends. Fails if that was not possible.
    pub fn run(&self) -> Result<Option<i64>, String> {
        let ran = self.run_to_end();
        if let Some(client) = &*lock(&self.0.client) {
            client.end();
        }
        self.change(|state| {
            state.phase = Phase::Ended;
            state.threads.clear();
            state.frames.clear();
            state.progress = None;
            state.version += 1;
            if let Err(problem) = &ran {
                state.problem = Some(problem.clone());
            }
        });
        ran?;
        Ok(self.state().code)
    }

    fn run_to_end(&self) -> Result<(), String> {
        let Setup {
            debugger,
            target,
            folder: project,
            ..
        } = &self.0.setup;
        let mut blanks = Blanks::new();
        if !cfg!(windows) {
            blanks.insert("console".into(), "integratedTerminal".into());
        }
        let (request, template) = match target {
            Target::Launch {
                program,
                module,
                arguments,
                folder,
                environment,
            } => {
                match module {
                    Some(module) => blanks.insert("module".into(), module.clone().into()),
                    None => blanks.insert("program".into(), program.clone().into()),
                };
                blanks.insert("args".into(), arguments.clone().into());
                blanks.insert("folder".into(), folder.display().to_string().into());
                blanks.insert("environment".into(), json!(environment));
                ("launch", &debugger.launch)
            }
            Target::Attach(id) => {
                blanks.insert("pid".into(), (*id).into());
                ("attach", &debugger.attach)
            }
        };
        let template = template.as_ref().ok_or_else(|| {
            let what = match request {
                "launch" => "start programs",
                _ => "attach to programs",
            };
            format!("{} has no definition of how to {what}.", debugger.name)
        })?;
        if let Some(port) = client::free_port() {
            blanks.insert("port".into(), port.into());
        }
        let terminal = debugger.wants_terminal().then(|| self.0.host.terminal());
        let terminal = terminal.flatten();
        let own_terminal = terminal.is_some();
        if let Some(terminal) = terminal {
            blanks.insert("terminal".into(), terminal.display().to_string().into());
        }
        let command = debugger.command(project, &mut blanks)?;
        let address = debugger.connect.as_ref();
        let address = address.and_then(|address| {
            let filled = crate::config::fill(&address.clone().into(), &blanks)?;
            text(&filled)
        });
        let command = command.map(|(program, args)| {
            let mut command = background_command(program);
            command.args(args).current_dir(project);
            command.envs(debugger.own_environment());
            command
        });
        if self.is_stopping() {
            return Ok(());
        }
        let started = Client::start(command, address.as_deref(), &|| self.is_stopping());
        let started = match started {
            Err(_) if self.is_stopping() => return Ok(()),
            started => started?,
        };
        let client = started.client;
        *lock(&self.0.client) = Some(client.clone());
        let worse = |problem: String| match client.last_words() {
            Some(words) => format!("{problem}\n{words}"),
            None => problem,
        };
        {
            // These may come while it is being asked something.
            let session = self.clone();
            thread::spawn(move || {
                for request in started.requests {
                    session.serve(request);
                }
            });
        }
        let can = client.ask(
            "initialize",
            json!({
                "clientID": "verso", "clientName": "Verso", "adapterID": debugger.name,
                "locale": "en-US", "linesStartAt1": true, "columnsStartAt1": true,
                "pathFormat": "path", "supportsVariableType": true, "supportsVariablePaging": true,
                "supportsRunInTerminalRequest": true, "supportsMemoryReferences": true,
                "supportsProgressReporting": true, "supportsInvalidatedEvent": true,
                "supportsMemoryEvent": true, "supportsANSIStyling": false,
            }),
        );
        let can = match can {
            Err(_) if self.is_stopping() => return Ok(()),
            can => can.map_err(&worse)?,
        };
        self.note_capabilities(&can);
        if let Target::Launch { environment, .. } = target {
            let mut all: BTreeMap<_, _> = std::env::vars_os()
                .filter_map(|(name, value)| {
                    Some((name.into_string().ok()?, value.into_string().ok()?))
                })
                .collect();
            if own_terminal {
                all.insert("TERM".into(), "xterm-256color".into());
            }
            all.extend(environment.clone());
            blanks.insert("full_environment".into(), json!(all));
        }
        let arguments = Value::Object(fill_map(template, &blanks));
        // Keys and passwords are often in the environment.
        for name in ["environment", "full_environment"] {
            if let Some(Value::Object(all)) = blanks.get_mut(name) {
                all.values_mut()
                    .for_each(|value| *value = "\u{2026}".into());
            }
        }
        let shown = Value::Object(fill_map(template, &blanks));
        {
            // Held, so that stopping either prevents this or comes after it.
            let _client = lock(&self.0.client);
            if self.is_stopping() {
                return Ok(());
            }
            client.tell_secretly(request, arguments, shown);
        }

        // Some never say that the program is gone, but only that it ended.
        let mut until: Option<Instant> = None;
        loop {
            let wait = match until {
                Some(until) => until.saturating_duration_since(Instant::now()),
                None => Duration::from_secs(3600),
            };
            let news = match started.incoming.recv_timeout(wait) {
                Ok(news) => news,
                Err(RecvTimeoutError::Timeout) if until.is_none() => continue,
                Err(_) => return Ok(()),
            };
            match news {
                Incoming::Event(event, body) => match &event[..] {
                    "initialized" => self.configure(&client)?,
                    "exited" => {
                        until = Some(Instant::now() + END);
                        self.change(|state| state.code = body["exitCode"].as_i64());
                    }
                    "terminated" => {
                        client.tell("disconnect", json!({}));
                        until = Some(Instant::now() + END);
                    }
                    "output" => self.note_output(&body, own_terminal),
                    event => self.note_event(event, &body),
                },
                Incoming::Answer("disconnect", answer) => {
                    if answer.is_err() {
                        client.kill();
                    }
                    return Ok(());
                }
                Incoming::Answer(command, Err(problem)) if !self.is_stopping() => {
                    let _ = client.ask("disconnect", json!({}));
                    let hint = match command {
                        "attach" => attach_hint(),
                        _ => "",
                    };
                    return Err(worse(format!("{problem}{hint}")));
                }
                // There is nothing to stop.
                Incoming::Answer(command, Err(_)) if command == request => return Ok(()),
                Incoming::Answer(_, Err(_)) => {}
                Incoming::Answer(..) => self.change(|state| {
                    if state.phase == Phase::Starting {
                        state.phase = Phase::Running;
                    }
                }),
                Incoming::Closed if self.is_stopping() || until.is_some() => return Ok(()),
                Incoming::Closed => {
                    return Err(worse("The debugger ended unexpectedly.".into()));
                }
            }
        }
    }

    fn note_capabilities(&self, can: &Value) {
        let Some(can) = can.as_object().cloned() else {
            return;
        };
        let filters = can.get("exceptionBreakpointFilters");
        if let Some(filters) = filters.and_then(Value::as_array) {
            let filters = filters.iter().filter_map(|filter| {
                Some(Filter {
                    id: text(&filter["filter"])?,
                    name: text(&filter["label"])?,
                    on: filter["default"].as_bool() == Some(true),
                })
            });
            let debugger = self.debugger();
            let own = debugger.own_filters().into_iter();
            let all = own.chain(filters).collect();
            lock(&self.0.marks).note_filters(&debugger.name, all);
        }
        self.change(|state| state.can.extend(can));
    }

    /// Tells it where to stop, and then to go.
    fn configure(&self, client: &Client) -> Result<(), String> {
        let mut sent = lock(&self.0.sent);
        sent.ready = true;
        self.send_marks(&mut sent, true);
        drop(sent);
        if self.state().can("supportsConfigurationDoneRequest") {
            client.tell("configurationDone", json!({}));
        }
        Ok(())
    }

    /// Uses other breakpoints from now on.
    pub fn set_marks(&self, marks: Marks) {
        let mut sent = lock(&self.0.sent);
        let exceptions = {
            let mut own = lock(&self.0.marks);
            let same = own.exceptions == marks.exceptions && own.muted == marks.muted;
            *own = marks;
            !same
        };
        if sent.ready {
            self.send_marks(&mut sent, exceptions);
        }
    }

    /// Returns what became of the line to run to.
    fn send_marks(&self, sent: &mut Sent, exceptions: bool) -> Option<Accepted> {
        let marks = self.marks();
        let can = |name: &str| self.state().can(name);
        let conditions = can("supportsConditionalBreakpoints");
        let hits = can("supportsHitConditionalBreakpoints");
        let logs = can("supportsLogPoints");
        let mut accepted = HashMap::new();
        let refuse = |message: &str| Accepted {
            good: false,
            line: None,
            message: Some(message.to_owned()),
            id: None,
        };
        // What is sent, by path or for functions and data.
        let mut lines: BTreeMap<PathBuf, Vec<(u64, Value)>> = BTreeMap::new();
        for path in &sent.paths {
            lines.entry(path.clone()).or_default();
        }
        let (mut functions, mut data) = (Vec::new(), Vec::new());
        for breakpoint in &marks.breakpoints {
            if !breakpoint.on || marks.muted {
                continue;
            }
            let mut wanted = Map::new();
            let options = [
                ("condition", &breakpoint.condition, conditions),
                ("hitCondition", &breakpoint.hits, hits),
                ("logMessage", &breakpoint.log, logs),
            ];
            let is_line = matches!(breakpoint.at, At::Line { .. });
            let mut missing = None;
            for (key, value, can) in options {
                if value.trim().is_empty() {
                    continue;
                }
                match can && (is_line || key != "logMessage") {
                    true => drop(wanted.insert(key.into(), value.trim().into())),
                    false => missing = Some(key),
                }
            }
            if let Some(missing) = missing {
                // It would stop where it should not.
                let what = match missing {
                    "condition" => "a condition",
                    "hitCondition" => "a number of hits",
                    _ => "a message",
                };
                let message = format!("This debugger cannot use {what} here.");
                accepted.insert(breakpoint.id, refuse(&message));
                continue;
            }
            match &breakpoint.at {
                At::Line { path, line } => {
                    wanted.insert("line".into(), (line + 1).into());
                    let all = lines.entry(path.clone()).or_default();
                    all.push((breakpoint.id, wanted.into()));
                }
                At::Function(name) if can("supportsFunctionBreakpoints") => {
                    wanted.insert("name".into(), name.clone().into());
                    functions.push((breakpoint.id, wanted.into()));
                }
                At::Data { session, .. } if *session != self.0.id => {
                    let message = "It belongs to another program that is being debugged.";
                    accepted.insert(breakpoint.id, refuse(message));
                }
                At::Data { id, .. } if can("supportsDataBreakpoints") => {
                    wanted.insert("dataId".into(), id.clone().into());
                    wanted.insert("accessType".into(), "write".into());
                    data.push((breakpoint.id, wanted.into()));
                }
                At::Function(_) => {
                    let message = "This debugger cannot stop at functions.";
                    accepted.insert(breakpoint.id, refuse(message));
                }
                At::Data { .. } => {
                    let message = "This debugger cannot stop when a value changes.";
                    accepted.insert(breakpoint.id, refuse(message));
                }
            }
        }
        if let Some((path, line)) = &sent.once {
            let once = (ONCE, json!({ "line": line + 1 }));
            lines.entry(path.clone()).or_default().push(once);
        }

        // Exceptions that are found by their functions come after the others.
        let debugger = self.debugger();
        let mut raised = Vec::new();
        for own in &debugger.exceptions {
            let id = format!("functions:{}", own.name);
            if marks.wants(&debugger.name, &id) && can("supportsFunctionBreakpoints") {
                for name in &own.functions {
                    raised.push((own.name.clone(), own.said.clone()));
                    functions.push((0, json!({ "name": name })));
                }
            }
        }
        let mut read = |ids: &[u64], answer: Result<Value, String>| {
            let answer = answer.map(|answer| answer["breakpoints"].as_array().cloned());
            let list = answer.as_ref().ok().and_then(|list| list.clone());
            for (index, id) in ids.iter().enumerate() {
                let one = list.as_ref().and_then(|list| list.get(index));
                accepted.insert(
                    *id,
                    match (one, &answer) {
                        (Some(one), _) => read_accepted(one),
                        (None, Err(problem)) => refuse(problem),
                        (None, Ok(_)) => refuse("The debugger did not accept it."),
                    },
                );
            }
            list.unwrap_or_default()
        };
        let split =
            |list: Vec<(u64, Value)>| -> (Vec<u64>, Vec<Value>) { list.into_iter().unzip() };
        for (path, list) in lines {
            let (ids, wanted) = split(list);
            let numbers: Vec<_> = wanted.iter().map(|wanted| wanted["line"].clone()).collect();
            if ids.is_empty() {
                sent.paths.remove(&path);
            } else {
                sent.paths.insert(path.clone());
            }
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let answer = self.ask(
                "setBreakpoints",
                json!({
                    "source": { "name": name, "path": path.display().to_string() },
                    "breakpoints": wanted, "lines": numbers, "sourceModified": false,
                }),
            );
            read(&ids, answer);
        }
        sent.exceptions.clear();
        if can("supportsFunctionBreakpoints") {
            let (ids, wanted) = split(functions);
            let answer = self.ask("setFunctionBreakpoints", json!({ "breakpoints": wanted }));
            let list = read(&ids, answer);
            let own = list.iter().skip(ids.len() - raised.len());
            for (one, kind) in own.zip(raised) {
                sent.exceptions
                    .extend(one["id"].as_i64().map(|id| (id, kind)));
            }
        }
        if can("supportsDataBreakpoints") {
            let (ids, wanted) = split(data);
            read(
                &ids,
                self.ask("setDataBreakpoints", json!({ "breakpoints": wanted })),
            );
        }
        let all = marks.exceptions.get(&debugger.name);
        let filters = all.into_iter().flatten();
        let filters: Vec<_> = filters
            .filter(|filter| !filter.id.starts_with("functions:"))
            .filter(|filter| marks.wants(&debugger.name, &filter.id))
            .collect();
        if exceptions || !filters.is_empty() {
            let ids: Vec<_> = filters.iter().map(|filter| &filter.id).collect();
            let answer = self.ask("setExceptionBreakpoints", json!({ "filters": ids }));
            let list = answer.unwrap_or_default()["breakpoints"].take();
            let list = list.as_array().into_iter().flatten();
            for (one, filter) in list.zip(&filters) {
                let kind = (filter.name.clone(), None);
                sent.exceptions
                    .extend(one["id"].as_i64().map(|id| (id, kind)));
            }
        }
        accepted.remove(&0);
        let once = accepted.remove(&ONCE);
        self.change(|state| state.accepted = accepted);
        once
    }

    fn note_output(&self, body: &Value, own_terminal: bool) {
        let output = body["output"].as_str().unwrap_or_default();
        match body["category"].as_str() {
            Some("telemetry") => {}
            Some("stdout" | "stderr") if !own_terminal => self.0.host.output(output),
            _ => self.change(|state| state.log(output)),
        }
    }

    fn note_event(&self, event: &str, body: &Value) {
        match event {
            "stopped" => self.note_stop(body),
            "continued" => {
                let all = body["allThreadsContinued"].as_bool() != Some(false);
                let thread = body["threadId"].as_i64();
                self.change(|state| {
                    for other in &mut state.threads {
                        other.stopped &= !all && Some(other.id) != thread;
                    }
                    if state.is_stopped() && (all || state.thread == thread) {
                        state.phase = Phase::Running;
                    }
                });
            }
            "thread" => {
                let Some(id) = body["threadId"].as_i64() else {
                    return;
                };
                let started = body["reason"] == "started";
                self.change(|state| {
                    state.threads.retain(|thread| thread.id != id);
                    if started {
                        state.threads.push(Thread {
                            id,
                            name: format!("Thread {id}"),
                            stopped: false,
                        });
                    }
                });
            }
            "breakpoint" => {
                let one = read_accepted(&body["breakpoint"]);
                self.change(|state| {
                    let mut all = state.accepted.values_mut();
                    let same = all.find(|own| own.id.is_some() && own.id == one.id);
                    if let Some(same) = same {
                        match body["reason"] == "removed" {
                            true => same.good = false,
                            false => *same = one,
                        }
                    }
                });
            }
            "capabilities" => self.note_capabilities(&body["capabilities"]),
            "progressStart" => {
                let title = text(&body["title"]);
                self.change(|state| state.progress = title);
            }
            "progressEnd" => self.change(|state| state.progress = None),
            "memory" => self.forget_values(),
            "invalidated" => {
                let areas = body["areas"].as_array().filter(|areas| !areas.is_empty());
                let calls =
                    |area: &Value| matches!(area.as_str(), Some("all" | "stacks" | "threads"));
                if areas.is_none_or(|areas| areas.iter().any(calls)) {
                    self.read_frames_again();
                }
                self.forget_values();
            }
            _ => {}
        }
    }

    /// Has everything read again.
    fn forget_values(&self) {
        self.change(|state| {
            lock(&self.0.values).clear();
            state.version += 1;
        });
    }

    /// Reads the calls again, whose numbers may mean nothing any more.
    fn read_frames_again(&self) {
        let (thread, stops) = {
            let state = self.state();
            if !state.is_stopped() {
                return;
            }
            (state.thread, state.stops)
        };
        let (frames, more) = self.read_frames(thread, 0);
        self.change(|state| {
            if state.is_stopped() && state.stops == stops && state.thread == thread {
                state.frame = state.frame.min(frames.len().saturating_sub(1));
                state.frames = frames;
                state.more = more;
            }
        });
    }

    fn note_stop(&self, body: &Value) {
        let thread = body["threadId"].as_i64();
        let all = body["allThreadsStopped"].as_bool() == Some(true);
        let threads = self.read_threads(if all { None } else { Some(thread) });
        let thread = thread
            .or(self.state().thread)
            .or(threads.first().map(|t| t.id));
        let (frames, more) = self.read_frames(thread, 0);
        let hits = body["hitBreakpointIds"].as_array();
        let hits: Vec<_> = hits
            .into_iter()
            .flatten()
            .filter_map(Value::as_i64)
            .collect();
        let kind = {
            let mut sent = lock(&self.0.sent);
            if sent.once.take().is_some() {
                self.send_marks(&mut sent, false);
            }
            hits.iter().find_map(|id| sent.exceptions.get(id).cloned())
        };
        let stop = self.explain(body, thread, kind);
        // Code that raises an error, or waits, is seldom what to look at.
        let deep = stop.bad || !matches!(body["reason"].as_str(), Some("breakpoint" | "step"));
        let known = |frame: &Frame| frame.path.is_some();
        let frame = match frames.first() {
            Some(first) if !deep && known(first) => 0,
            _ => {
                let own = frames.iter().position(|frame| frame.own);
                own.or(frames.iter().position(known)).unwrap_or(0)
            }
        };
        self.change(|state| {
            lock(&self.0.values).clear();
            state.phase = Phase::Stopped;
            state.threads = threads;
            state.thread = thread;
            state.frames = frames;
            state.more = more;
            state.frame = frame;
            state.stop = Some(stop);
            state.version += 1;
            state.stops += 1;
        });
    }

    /// Says in words why it stopped.
    fn explain(
        &self,
        body: &Value,
        thread: Option<i64>,
        kind: Option<(String, Option<String>)>,
    ) -> Stop {
        if let Some((title, said)) = kind {
            let text = match said {
                Some(said) => self.message_after(&said),
                None => {
                    let known = text(&body["text"]).or(text(&body["description"]));
                    let known = known.filter(|known| *known != title);
                    self.exception_message(thread, &title, known)
                }
            };
            return Stop {
                title,
                text,
                bad: true,
            };
        }
        let reason = body["reason"].as_str().unwrap_or_default();
        let description = text(&body["description"]).filter(|text| useful(text));
        let detail = text(&body["text"]).filter(|text| useful(text));
        let bad = matches!(reason, "exception" | "signal");
        let title = match reason {
            "breakpoint" => "Breakpoint".into(),
            "step" => "Stepped".into(),
            "pause" => "Paused".into(),
            "entry" => "Started".into(),
            "goto" => "Moved".into(),
            "function breakpoint" => "Function".into(),
            "data breakpoint" => "Value changed".into(),
            "instruction breakpoint" => "Instruction".into(),
            _ => description
                .clone()
                .or(detail.clone())
                .unwrap_or_else(|| match reason {
                    "" => "Stopped".into(),
                    reason => reason.to_owned(),
                }),
        };
        let mut message = detail.or(description).filter(|text| *text != title);
        if bad {
            message = self.exception_message(thread, &title, message);
        }
        Stop {
            title,
            text: message,
            bad,
        }
    }

    /// What the debugger knows about an exception besides `title`, or else
    /// `known`.
    fn exception_message(
        &self,
        thread: Option<i64>,
        title: &str,
        known: Option<String>,
    ) -> Option<String> {
        let known = known.filter(|text| useful(text));
        if !self.state().can("supportsExceptionInfoRequest") {
            return known;
        }
        let info = self.ask("exceptionInfo", json!({ "threadId": thread }));
        let info = info.unwrap_or_default();
        let details = &info["details"];
        let kind = text(&details["typeName"]).or(text(&info["exceptionId"]));
        let words = text(&details["message"]).or(text(&info["description"]));
        let words = words
            .filter(|text| useful(text))
            .filter(|words| words != title);
        match (kind.filter(|_| words.is_some()), words) {
            (Some(kind), Some(words)) if !words.contains(&kind) && kind != "signal" => {
                Some(format!("{kind}: {words}"))
            }
            (_, words) => words.or(known),
        }
    }

    /// The line after the last one in the output with this text.
    fn message_after(&self, said: &str) -> Option<String> {
        let until = Instant::now() + SAID;
        loop {
            let lines = self.0.host.said();
            let at = lines.iter().rposition(|line| line.contains(said));
            let next = at.and_then(|at| lines.get(at + 1));
            if let Some(next) = next.filter(|next| !next.trim().is_empty()) {
                return Some(next.trim().to_owned());
            }
            if Instant::now() > until {
                return None;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// `only` is the one that stopped if the others go on.
    fn read_threads(&self, only: Option<Option<i64>>) -> Vec<Thread> {
        let answer = self.ask("threads", Value::Null).unwrap_or_default();
        let earlier = self.state().threads.clone();
        let threads = answer["threads"].as_array().into_iter().flatten();
        let threads = threads.filter_map(|thread| {
            let id = thread["id"].as_i64()?;
            let was = earlier.iter().any(|t| t.id == id && t.stopped);
            Some(Thread {
                id,
                name: text(&thread["name"]).unwrap_or_else(|| format!("Thread {id}")),
                stopped: only.is_none_or(|only| only == Some(id) || was),
            })
        });
        threads.collect()
    }

    fn read_frames(&self, thread: Option<i64>, start: usize) -> (Vec<Frame>, bool) {
        let wanted = json!({ "threadId": thread, "startFrame": start, "levels": FRAMES });
        let answer = self.ask("stackTrace", wanted).unwrap_or_default();
        let list = answer["stackFrames"].as_array();
        let Setup {
            project, debugger, ..
        } = &self.0.setup;
        let own = |path: &PathBuf| is_own(project, &debugger.libraries, path);
        let frames = list.into_iter().flatten().map(|frame| {
            let path = text(&frame["source"]["path"]).map(PathBuf::from);
            let path = path.filter(|path| path.is_file());
            Frame {
                id: frame["id"].as_i64().unwrap_or(0),
                name: text(&frame["name"]).unwrap_or_else(|| "?".into()),
                line: line(&frame["line"]).filter(|_| path.is_some()),
                address: text(&frame["instructionPointerReference"]),
                own: path.as_ref().is_some_and(own),
                path,
            }
        });
        let frames: Vec<_> = frames.collect();
        let total = answer["totalFrames"].as_u64();
        let more = match total {
            Some(total) => (start + frames.len()) < total as usize && !frames.is_empty(),
            None => frames.len() == FRAMES,
        };
        (frames, more)
    }

    /// Reads the calls before those that are known.
    pub fn read_more_frames(&self) {
        let (thread, start, stops) = {
            let state = self.state();
            (state.thread, state.frames.len(), state.stops)
        };
        let (frames, more) = self.read_frames(thread, start);
        self.change(|state| {
            if (state.thread, state.frames.len(), state.stops) == (thread, start, stops) {
                state.frames.extend(frames);
                state.more = more;
            }
        });
    }

    /// Shows what another thread does.
    pub fn show_thread(&self, id: i64) {
        let stops = self.state().stops;
        let (frames, more) = self.read_frames(Some(id), 0);
        self.change(|state| {
            if !state.is_stopped() || state.stops != stops {
                return;
            }
            let own = frames.iter().position(|frame| frame.own);
            state.frame = own.unwrap_or(0);
            state.thread = Some(id);
            state.frames = frames;
            state.more = more;
        });
    }

    pub fn show_frame(&self, index: usize) {
        self.change(|state| state.frame = index);
    }

    /// Lets the program go on.
    pub fn step(&self, step: Step, target: Option<i64>, instruction: bool) -> Result<(), String> {
        let command = match step {
            Step::Continue => "continue",
            Step::Over => "next",
            Step::Into => "stepIn",
            Step::Out => "stepOut",
            Step::Back => "stepBack",
            Step::ContinueBack => "reverseContinue",
        };
        self.go(command, |thread, state| {
            let mut arguments = json!({ "threadId": thread });
            if let Some(target) = target {
                arguments["targetId"] = target.into();
            }
            if instruction && state.can("supportsSteppingGranularity") {
                arguments["granularity"] = "instruction".into();
            }
            arguments
        })
    }

    /// Sends something after which the program runs.
    fn go(
        &self,
        command: &str,
        arguments: impl FnOnce(i64, &State) -> Value,
    ) -> Result<(), String> {
        let (arguments, version) = {
            let mut state = self.state();
            if !state.is_stopped() {
                return Ok(());
            }
            let thread = state.thread.ok_or("No thread is stopped.")?;
            let arguments = arguments(thread, &state);
            // First, as the next stop may come before the answer.
            state.phase = Phase::Running;
            state.problem = None;
            (arguments, state.version)
        };
        self.0.host.changed();
        let asked = self.ask(command, arguments);
        if let Err(problem) = &asked {
            self.change(|state| {
                if state.version == version && state.phase == Phase::Running {
                    state.phase = Phase::Stopped;
                }
                state.problem = Some(problem.clone());
            });
        }
        asked.map(drop)
    }

    /// Runs until a line is reached, or something else stops it.
    pub fn run_to(&self, path: &Path, line: usize) -> Result<(), String> {
        {
            let mut sent = lock(&self.0.sent);
            sent.once = Some((path.to_owned(), line));
            let once = self.send_marks(&mut sent, false);
            if !once.as_ref().is_some_and(|once| once.good) {
                // It would run on without an end.
                sent.once = None;
                self.send_marks(&mut sent, false);
                let why = once.and_then(|once| once.message);
                let why = why.map(|why| format!(" {why}")).unwrap_or_default();
                return Err(format!("The program cannot stop at this line.{why}"));
            }
        }
        self.step(Step::Continue, None, false)
    }

    pub fn pause(&self) -> Result<(), String> {
        let known = {
            let state = self.state();
            state.thread.or(state.threads.first().map(|t| t.id))
        };
        let thread = match known {
            Some(thread) => thread,
            None => {
                let threads = self.read_threads(Some(None));
                threads.first().ok_or("The program has no threads yet.")?.id
            }
        };
        self.ask("pause", json!({ "threadId": thread })).map(drop)
    }

    /// Goes on from another line without running what is between.
    pub fn go_to(&self, path: &Path, line: usize) -> Result<(), String> {
        let targets = self.ask(
            "gotoTargets",
            json!({ "source": { "path": path.display().to_string() }, "line": line + 1 }),
        )?;
        let id = targets["targets"][0]["id"].as_i64();
        let id = id.ok_or("The program cannot go on from this line.")?;
        self.go(
            "goto",
            |thread, _| json!({ "threadId": thread, "targetId": id }),
        )
    }

    pub fn restart_frame(&self, frame: i64) -> Result<(), String> {
        self.go("restartFrame", |_, _| json!({ "frameId": frame }))
    }

    /// The calls in the current line.
    pub fn step_targets(&self) -> Result<Vec<StepTarget>, String> {
        let frame = self.state().frames.first().map(|frame| frame.id);
        let answer = self.ask("stepInTargets", json!({ "frameId": frame }))?;
        let targets = answer["targets"].as_array().into_iter().flatten();
        let targets = targets.filter_map(|target| {
            Some(StepTarget {
                id: target["id"].as_i64()?,
                name: text(&target["label"])?,
            })
        });
        Ok(targets.collect())
    }

    /// Ends the session, and the program unless it goes on without it.
    pub fn stop(&self, end_program: bool) {
        self.0.stopping.store(true, Ordering::SeqCst);
        let Ok(client) = self.client() else {
            return;
        };
        let mut arguments = json!({});
        if self.state().can("supportTerminateDebuggee") {
            arguments["terminateDebuggee"] = end_program.into();
        }
        client.tell("disconnect", arguments);
        let session = self.clone();
        thread::spawn(move || {
            thread::sleep(END);
            if session.state().phase != Phase::Ended {
                client.kill();
            }
        });
    }

    pub(crate) fn scopes(&self, frame: i64) -> Result<Vec<Scope>, String> {
        let answer = self.ask("scopes", json!({ "frameId": frame }))?;
        let scopes = answer["scopes"].as_array().into_iter().flatten();
        Ok(scopes.map(Scope::read).collect())
    }

    /// The parts of a value, or only some of them.
    pub(crate) fn variables(
        &self,
        reference: i64,
        part: Option<(usize, usize)>,
    ) -> Result<Arc<Vec<Variable>>, String> {
        if let Some(known) = lock(&self.0.values).get(&(reference, part)) {
            return Ok(known.clone());
        }
        let version = self.state().version;
        let mut arguments = json!({ "variablesReference": reference });
        if let Some((start, count)) = part {
            arguments["filter"] = "indexed".into();
            arguments["start"] = start.into();
            arguments["count"] = count.into();
        }
        let mut answer = self.ask("variables", arguments)?;
        let variables = answer["variables"].take();
        let variables = variables.as_array().into_iter().flatten();
        let variables = variables.take(part.map_or(usize::MAX, |(_, count)| count));
        let variables = variables.map(Variable::read).collect();
        let variables = Arc::new(crate::values::merged(variables));
        // Held until it is kept, as what is known is cleared with this.
        let state = self.state();
        if state.version == version {
            let known = variables.clone();
            lock(&self.0.values).insert((reference, part), known);
        }
        drop(state);
        Ok(variables)
    }

    /// `context` is where the expression comes from, in words of the protocol.
    pub fn evaluate(
        &self,
        expression: &str,
        frame: i64,
        context: &str,
    ) -> Result<Variable, String> {
        let answer = self.ask(
            "evaluate",
            json!({ "expression": expression, "frameId": frame, "context": context }),
        )?;
        let mut variable = Variable::read(&answer);
        variable.name = expression.to_owned();
        Ok(variable)
    }

    /// Runs what was typed into the console, and shows both there.
    pub fn talk(&self, text: &str) {
        self.change(|state| state.log(&format!("> {text}")));
        let frame = self.state().current_frame().map(|frame| frame.id);
        let mut arguments = json!({ "expression": text, "context": "repl" });
        if let Some(frame) = frame {
            arguments["frameId"] = frame.into();
        }
        let said = match self.ask("evaluate", arguments) {
            Ok(answer) => Variable::read(&answer).value,
            Err(problem) => problem,
        };
        self.change(|state| state.log(&said));
        // It may have changed anything.
        self.forget_values();
    }

    /// Whether [`Self::set_value`] is possible at all.
    pub fn can_set(&self, variable: &Variable, parent: i64) -> bool {
        let state = self.state();
        !variable.read_only
            && (parent > 0 && state.can("supportsSetVariable")
                || variable.expression.is_some() && state.can("supportsSetExpression"))
    }

    /// Changes a value. `parent` is what it is a part of.
    pub fn set_value(&self, variable: &Variable, parent: i64, value: &str) -> Result<(), String> {
        let direct = parent > 0 && self.state().can("supportsSetVariable");
        match (&variable.expression, direct) {
            (Some(expression), false) => {
                let frame = self.state().current_frame().map(|frame| frame.id);
                self.ask(
                    "setExpression",
                    json!({ "expression": expression, "value": value, "frameId": frame }),
                )?;
            }
            _ => {
                let name = &variable.name;
                self.ask(
                    "setVariable",
                    json!({ "variablesReference": parent, "name": name, "value": value }),
                )?;
            }
        }
        self.forget_values();
        Ok(())
    }

    /// What tells the debugger to stop when a value changes.
    pub fn data_id(&self, variable: &Variable, parent: i64) -> Result<String, String> {
        let mut arguments = json!({ "name": variable.name });
        if parent > 0 {
            arguments["variablesReference"] = parent.into();
        } else if let Some(expression) = &variable.expression {
            arguments["name"] = expression.clone().into();
            let frame = self.state().current_frame().map(|frame| frame.id);
            arguments["frameId"] = frame.into();
        }
        let answer = self.ask("dataBreakpointInfo", arguments)?;
        text(&answer["dataId"]).ok_or_else(|| {
            let why = text(&answer["description"]);
            why.unwrap_or_else(|| "The debugger cannot watch this.".into())
        })
    }

    /// Instructions around an address, some of them before it.
    pub fn disassemble(
        &self,
        address: &str,
        before: usize,
        count: usize,
    ) -> Result<Vec<Instruction>, String> {
        let answer = self.ask(
            "disassemble",
            json!({
                "memoryReference": address, "offset": 0, "resolveSymbols": true,
                "instructionOffset": -(before as i64), "instructionCount": count,
            }),
        )?;
        let list = answer["instructions"].as_array().into_iter().flatten();
        let list = list.map(|one| Instruction {
            address: text(&one["address"]).unwrap_or_default(),
            bytes: text(&one["instructionBytes"]).unwrap_or_default(),
            text: text(&one["instruction"]).unwrap_or_default(),
            symbol: text(&one["symbol"]),
            line: line(&one["line"]),
        });
        Ok(list.collect())
    }

    /// Some bytes from an address on, and where they are if the debugger says
    /// so. Fewer if the rest cannot be read.
    pub fn read_memory(
        &self,
        address: &str,
        offset: i64,
        count: usize,
    ) -> Result<(Option<String>, Vec<u8>), String> {
        let answer = self.ask(
            "readMemory",
            json!({ "memoryReference": address, "offset": offset, "count": count }),
        )?;
        let bytes = decode(answer["data"].as_str().unwrap_or_default());
        Ok((text(&answer["address"]), bytes))
    }

    /// Does what the debugger asks for.
    fn serve(&self, request: Request) {
        let Ok(client) = self.client() else {
            return;
        };
        if request.command != "runInTerminal" {
            let problem = format!("Verso does not know \"{}\".", request.command);
            client.answer(&request, Err(problem));
            return;
        }
        let arguments = &request.arguments;
        let words = arguments["args"].as_array().into_iter().flatten();
        let mut words = words.filter_map(Value::as_str);
        let started = match words.next() {
            Some(program) => {
                let mut command = background_command(program);
                command.args(words);
                if let Some(folder) = text(&arguments["cwd"]) {
                    command.current_dir(folder);
                }
                for (name, value) in arguments["env"].as_object().into_iter().flatten() {
                    match value.as_str() {
                        Some(value) => command.env(name, value),
                        None => command.env_remove(name),
                    };
                }
                self.0.host.run_in_terminal(command)
            }
            None => Err("There is nothing to run.".into()),
        };
        let body = |id| match id {
            Some(id) => json!({ "processId": id }),
            None => json!({}),
        };
        client.answer(&request, started.map(body));
    }
}

fn read_accepted(value: &Value) -> Accepted {
    Accepted {
        good: value["verified"].as_bool() == Some(true),
        line: line(&value["line"]),
        message: text(&value["message"]),
        id: value["id"].as_i64(),
    }
}

/// Whether a file is part of a project, and not of something it uses.
fn is_own(project: &Path, libraries: &[String], path: &Path) -> bool {
    let below = path.strip_prefix(project);
    below.is_ok_and(|below| {
        let mut parts = below.components();
        !parts.any(|part| {
            let part = part.as_os_str();
            libraries.iter().any(|library| part == &library[..])
        })
    })
}

/// Linux lets programs only debug what they started, unless it is told to.
fn attach_hint() -> &'static str {
    let scope = std::fs::read_to_string("/proc/sys/kernel/yama/ptrace_scope");
    match scope.as_deref().map(str::trim) {
        Ok("1" | "2" | "3") => {
            "\nThis system does not allow attaching to programs that the debugger did not \
             start. `sudo sysctl kernel.yama.ptrace_scope=0` allows it until the next start."
        }
        _ => "",
    }
}

/// Reads Base64.
fn decode(text: &str) -> Vec<u8> {
    let (mut bytes, mut bits, mut held) = (Vec::new(), 0u32, 0);
    for letter in text.bytes() {
        let value = match letter {
            b'A'..=b'Z' => letter - b'A',
            b'a'..=b'z' => letter - b'a' + 26,
            b'0'..=b'9' => letter - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => continue,
        };
        bits = bits << 6 | u32::from(value);
        held += 6;
        if held >= 8 {
            held -= 8;
            bytes.push((bits >> held) as u8);
            bits &= (1 << held) - 1;
        }
    }
    bytes
}

#[cfg(test)]
mod tests;
