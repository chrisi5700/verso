use crate::claude::Command;
use crate::relay::{self, Relay};
use crate::{
    Agent, Ask, Call, Event, Image, Notice, Pick, Picks, Queue, Reply, Step, claude, claude_chats,
    codex,
};
use serde_json::Value;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::thread;
use std::time::{Duration, Instant};
use verso_core::background_command;

/// How long a program may take to end by itself.
const PATIENCE: Duration = Duration::from_secs(5);
const STDERR_LINES: usize = 20;

/// How to start an agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    pub agent: Agent,
    pub command: String,
    /// Added after the ones needed to talk to it.
    pub arguments: Vec<String>,
    pub root: PathBuf,
    /// The earlier conversation to go on with.
    pub resume: Option<String>,
    /// Go on with a copy of it and leave the original alone.
    pub fork: bool,
    /// Refuse every step that could change something.
    pub read_only: bool,
    pub picks: Picks,
    /// This program, for agents that can only ask another program whether a
    /// command may run now. It has to call [`crate::relay`].
    pub relay: Option<PathBuf>,
}

/// What became of a command.
#[derive(Debug, PartialEq, Eq)]
pub enum Progress {
    /// It goes on in the background.
    GoesOn(String),
    /// The agent goes on. In the background it may still run.
    Returned(String),
    /// Nothing of it runs any more.
    Ended(String),
    /// It waits for the reader and does not run yet.
    Asks(String),
    /// The agent has nothing in the foreground.
    Idle,
}

enum Outgoing {
    Message(String, Vec<Image>, Option<Notice>),
    Reply(Ask, Reply),
    Answer(Call, Result<String, String>),
    Pick(Pick, String),
    AllowChanges,
    Interrupt,
    /// In the words of the agent already.
    Other(Value),
    /// Nothing follows.
    End,
}

/// A running agent. Dropping it stops the current turn and ends the program.
pub struct Session {
    outgoing: Option<mpsc::Sender<Outgoing>>,
    child: Arc<Mutex<Option<Child>>>,
    gate: Gate,
}

type Report = Arc<Mutex<dyn FnMut(Event) + Send>>;

/// How to talk to an agent. Both sides of the conversation share it.
enum Voice {
    Claude { read_only: AtomicBool },
    Codex(Box<Mutex<codex::Talk>>),
}

impl Voice {
    fn new(launch: &Launch) -> Self {
        if launch.agent == Agent::Claude {
            return Self::Claude {
                read_only: AtomicBool::new(launch.read_only),
            };
        }
        let talk = codex::Talk::new(codex::Start {
            root: launch.root.clone(),
            resume: launch.resume.clone(),
            fork: launch.fork,
            read_only: launch.read_only,
            picks: launch.picks.clone(),
            hook: launch.relay.as_deref().and_then(relay::command),
            unchecked: launch.arguments.iter().any(|a| a.contains("danger")),
        });
        Self::Codex(Box::new(Mutex::new(talk)))
    }

    fn hello(&self) -> Value {
        match self {
            Self::Claude { read_only } => claude::hello(read_only.load(Ordering::Relaxed)),
            Self::Codex(talk) => lock(talk).hello(),
        }
    }

    /// Puts something into the words of the agent. This can have consequences
    /// that it does not report itself.
    fn say(&self, message: Outgoing) -> (Vec<Value>, Vec<Event>) {
        let both = |outcome: codex::Outcome| (outcome.answers, outcome.events);
        let said = match (self, message) {
            (_, Outgoing::Other(message)) => vec![message],
            (_, Outgoing::End) => Vec::new(),
            (Self::Claude { read_only }, message) => vec![match message {
                Outgoing::Message(text, images, notice) => claude::message(&text, &images, notice),
                Outgoing::Reply(ask, reply) => claude::reply(&ask, &reply),
                Outgoing::Answer(call, outcome) => {
                    let outcome = outcome.as_deref().map_err(String::as_str);
                    claude::outcome(&call, outcome)
                }
                Outgoing::Pick(pick, value) => claude::pick(pick, &value),
                Outgoing::AllowChanges => {
                    read_only.store(false, Ordering::Relaxed);
                    return Default::default();
                }
                _ => claude::interrupt(),
            }],
            (Self::Codex(talk), message) => match message {
                Outgoing::Message(text, images, notice) => lock(talk).send(text, images, notice),
                Outgoing::Reply(ask, reply) => return both(lock(talk).reply(&ask, &reply)),
                Outgoing::Answer(call, outcome) => {
                    let outcome = outcome.as_deref().map_err(String::as_str);
                    vec![codex::outcome(&call, outcome)]
                }
                Outgoing::Pick(pick, value) => lock(talk).pick(pick, &value),
                Outgoing::AllowChanges => lock(talk).allow_changes(),
                _ => return both(lock(talk).interrupt()),
            },
        };
        (said, Vec::new())
    }
}

/// Where the commands of one agent wait for their turn.
#[derive(Clone)]
struct Gate {
    queue: Queue,
    session: u64,
    root: PathBuf,
    outgoing: mpsc::Sender<Outgoing>,
}

impl Gate {
    fn enter(&self, command: Command, first: bool, go: impl FnOnce() + Send + 'static) {
        let step = Step {
            session: self.session,
            id: command.id,
            command: command.command,
            about: command.about,
            root: self.root.clone(),
        };
        self.queue.enter(step, first, go);
    }

    /// Says something once a command may run.
    fn send(&self, message: Outgoing) -> impl FnOnce() + Send + 'static {
        let outgoing = self.outgoing.clone();
        // Fails if the program has ended.
        move || drop(outgoing.send(message))
    }

    fn note(&self, progress: Progress) {
        match progress {
            Progress::GoesOn(id) => self.queue.goes_on(self.session, &id),
            Progress::Returned(id) | Progress::Asks(id) => {
                self.queue.leave(self.session, &id, false);
            }
            Progress::Ended(id) => self.queue.leave(self.session, &id, true),
            Progress::Idle => self.queue.leave_all(self.session, false),
        }
    }
}

fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Session {
    /// Returns at once. Failing to start is reported as [`Event::Exited`],
    /// which is always the last event.
    ///
    /// Its heavy commands wait for their turn in the queue.
    pub fn start(launch: Launch, queue: Queue, report: impl FnMut(Event) + Send + 'static) -> Self {
        static LAST: AtomicU64 = AtomicU64::new(0);
        let (outgoing, messages) = mpsc::channel::<Outgoing>();
        let child = Arc::new(Mutex::new(None));
        let shared = child.clone();
        let voice = Arc::new(Voice::new(&launch));
        let report: Report = Arc::new(Mutex::new(report));
        // This keeps the channel open, so dropping the session sends a mark.
        let answers = outgoing.clone();
        // Cannot fail, as the other end is still here.
        let _ = outgoing.send(Outgoing::Other(voice.hello()));
        let gate = Gate {
            queue,
            session: LAST.fetch_add(1, Ordering::Relaxed) + 1,
            root: launch.root.clone(),
            outgoing: answers,
        };
        let own = gate.clone();
        thread::spawn(move || {
            let ended = run(launch, messages, &own, &shared, &voice, &report);
            own.queue.leave_all(own.session, true);
            lock(&report)(Event::Exited(ended.err()));
        });
        Self {
            outgoing: Some(outgoing),
            child,
            gate,
        }
    }

    /// What the queue calls it.
    pub fn id(&self) -> u64 {
        self.gate.session
    }

    fn write(&self, message: Outgoing) {
        if let Some(outgoing) = &self.outgoing {
            // Fails if the program has ended, which is reported by itself.
            let _ = outgoing.send(message);
        }
    }

    pub fn send(&self, text: &str, images: Vec<Image>, notice: Option<Notice>) {
        self.write(Outgoing::Message(text.to_owned(), images, notice));
    }

    /// Ends being read-only. What may be done is then checked as usual.
    pub fn allow_changes(&self) {
        self.write(Outgoing::AllowChanges);
    }

    pub fn reply(&self, ask: &Ask, reply: &Reply) {
        let message = Outgoing::Reply(ask.clone(), reply.clone());
        match Command::allowed(ask, reply) {
            // It gave up its turn to ask.
            Some(command) => self.gate.enter(command, true, self.gate.send(message)),
            None => self.write(message),
        }
    }

    /// Answers what it asked Verso to do.
    pub fn answer(&self, call: &Call, outcome: Result<&str, &str>) {
        self.write(Outgoing::Answer(
            call.clone(),
            outcome.map(String::from).map_err(String::from),
        ));
    }

    /// Changes what it uses from now on, which it reports.
    pub fn pick(&self, pick: Pick, value: &str) {
        self.write(Outgoing::Pick(pick, value.to_owned()));
    }

    /// Asks it to end the current turn.
    pub fn interrupt(&self) {
        self.gate.queue.cut(self.gate.session, None);
        self.write(Outgoing::Interrupt);
    }

    /// Ends the program without waiting for it.
    pub fn kill(&self) {
        if let Some(child) = &mut *lock(&self.child) {
            // Fails if it has already ended.
            let _ = child.kill();
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Ending the turn first lets it end the commands it is running.
        self.interrupt();
        self.write(Outgoing::End);
        self.outgoing = None;
        let child = self.child.clone();
        thread::spawn(move || {
            let limit = Instant::now() + PATIENCE;
            while Instant::now() < limit {
                thread::sleep(Duration::from_millis(50));
                if lock(&child).is_none() {
                    return;
                }
            }
            if let Some(child) = &mut *lock(&child) {
                // Fails if it has just ended.
                let _ = child.kill();
            }
        });
    }
}

/// The program with everything it needs to be told at the start.
fn program(launch: &Launch, copy: bool, relay: Option<&Relay>) -> std::process::Command {
    let mut program = background_command(&launch.command);
    match launch.agent {
        Agent::Claude => {
            let resume = launch.resume.as_deref();
            program
                .args(claude::arguments(resume, copy))
                .args(&launch.arguments)
                .args(claude::picked(&launch.picks));
        }
        Agent::Codex => {
            let hook = launch.relay.as_deref().and_then(relay::command);
            program
                .args(codex::arguments(hook.as_deref()))
                .args(&launch.arguments)
                .envs(relay.map(Relay::place));
        }
    }
    program.current_dir(&launch.root);
    program
}

fn run(
    launch: Launch,
    messages: mpsc::Receiver<Outgoing>,
    gate: &Gate,
    shared: &Mutex<Option<Child>>,
    voice: &Arc<Voice>,
    report: &Report,
) -> Result<(), String> {
    let resume = launch.resume.as_deref();
    // Two programs writing to one conversation would garble it. Codex notices
    // that by itself.
    let mut copied =
        launch.agent == Agent::Claude && !launch.fork && resume.is_some_and(claude_chats::is_open);
    // Without it, commands run at once.
    let relay = (launch.agent == Agent::Codex && launch.relay.is_some()).then(|| {
        let gate = gate.clone();
        Relay::new(move |step, held| {
            let command = Command::held(&step);
            gate.enter(command, false, move || drop(held));
        })
    });
    let relay = relay.and_then(Result::ok);
    let mut child = program(&launch, launch.fork || copied, relay.as_ref())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("Could not start \"{}\": {error}", launch.command))?;
    let mut input = child.stdin.take().expect("stdin was requested");
    let output = child.stdout.take().expect("stdout was requested");
    let stderr = child.stderr.take().expect("stderr was requested");
    *lock(shared) = Some(child);

    // A busy program may stop reading, which must not hold up its output.
    // It lives as long as the session, and whoever listens has to notice the
    // end of the program before that.
    let (speaker, events) = (voice.clone(), Arc::downgrade(report));
    thread::spawn(move || {
        for message in messages {
            if matches!(message, Outgoing::End) {
                // Closing the pipe ends the program.
                break;
            }
            let (said, consequences) = speaker.say(message);
            if let Some(events) = events.upgrade() {
                for event in consequences {
                    lock(&events)(event);
                }
            }
            for message in said {
                if writeln!(input, "{message}").and(input.flush()).is_err() {
                    return;
                }
            }
        }
    });
    let last_words = thread::spawn(move || last_lines(stderr));
    let mut output = BufReader::new(output);
    let mut line = Vec::new();
    loop {
        line.clear();
        match output.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        // Anything else on this stream is not meant for a program.
        let Ok(message) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        let read_only = match &**voice {
            Voice::Claude { read_only } => read_only.load(Ordering::Relaxed),
            Voice::Codex(talk) => {
                let outcome = lock(talk).read(&message);
                for progress in outcome.progress {
                    gate.note(progress);
                }
                for answer in outcome.answers {
                    // Fails if the program has ended.
                    let _ = gate.outgoing.send(Outgoing::Other(answer));
                }
                for event in outcome.events {
                    lock(report)(event);
                }
                if let Some(why) = outcome.fatal {
                    if let Some(mut child) = lock(shared).take() {
                        // Fails if it has already ended.
                        let _ = child.kill();
                        let _ = child.wait();
                    }
                    return Err(why);
                }
                continue;
            }
        };
        for progress in claude::progress(&message) {
            gate.note(progress);
        }
        let answer = match claude::command(&message) {
            // Heavy ones are refused anyway.
            Some((_, go)) if read_only => Some(go),
            Some((command, go)) => {
                gate.enter(command, false, gate.send(Outgoing::Other(go)));
                None
            }
            None => claude::answer(&message, read_only),
        };
        if let Some(answer) = answer {
            // Fails if the program has ended.
            let _ = gate.outgoing.send(Outgoing::Other(answer));
        }
        for event in claude::events(&message, &launch.root) {
            let started = matches!(event, Event::Started { .. });
            lock(report)(claude::allowed(event, &launch.arguments));
            if started && std::mem::take(&mut copied) {
                let note = "This chat is still open in another program, so you go on with a \
                            copy of it. What is said there does not show up here.";
                lock(report)(Event::Note(note.into()));
            }
        }
    }
    let status = loop {
        // Checking instead of waiting leaves it open to being killed.
        let mut shared = lock(shared);
        match shared.as_mut().map(Child::try_wait) {
            Some(Ok(None)) => {}
            Some(status) => {
                *shared = None;
                break status.map_err(|error| error.to_string())?;
            }
            None => break None,
        }
        drop(shared);
        thread::sleep(Duration::from_millis(20));
    };
    if status.is_some_and(|status| status.success()) {
        return Ok(());
    }
    let words = last_words.join().unwrap_or_default();
    Err(match words.trim() {
        "" => "The agent ended without saying why.".into(),
        words => words.to_owned(),
    })
}

fn last_lines(stream: impl Read) -> String {
    let mut lines = VecDeque::new();
    let mut stream = BufReader::new(stream);
    let mut line = Vec::new();
    while stream
        .read_until(b'\n', &mut line)
        .is_ok_and(|read| read > 0)
    {
        if lines.len() == STDERR_LINES {
            lines.pop_front();
        }
        lines.push_back(String::from_utf8_lossy(&line).into_owned());
        line.clear();
    }
    lines.into_iter().collect()
}
