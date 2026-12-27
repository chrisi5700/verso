use crate::claude::{Command, Progress};
use crate::{
    Ask, Call, Event, Image, Notice, Pick, Picks, Queue, Reply, Step, claude, claude_chats,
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
}

enum Outgoing {
    Message(String, Vec<Image>, Option<Notice>),
    Other(Value),
    /// Nothing follows.
    End,
}

/// A running agent. Dropping it stops the current turn and ends the program.
pub struct Session {
    outgoing: Option<mpsc::Sender<Outgoing>>,
    child: Arc<Mutex<Option<Child>>>,
    read_only: Arc<AtomicBool>,
    gate: Gate,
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
    fn enter(&self, command: Command, first: bool) {
        let step = Step {
            session: self.session,
            id: command.id,
            command: command.command,
            about: command.about,
            root: self.root.clone(),
        };
        let (outgoing, go) = (self.outgoing.clone(), command.go);
        // Fails if the program has ended.
        let go = move || drop(outgoing.send(Outgoing::Other(go)));
        self.queue.enter(step, first, go);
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

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Session {
    /// Returns at once. Failing to start is reported as [`Event::Exited`],
    /// which is always the last event.
    ///
    /// Its heavy commands wait for their turn in the queue.
    pub fn start(
        launch: Launch,
        queue: Queue,
        mut report: impl FnMut(Event) + Send + 'static,
    ) -> Self {
        static LAST: AtomicU64 = AtomicU64::new(0);
        let (outgoing, messages) = mpsc::channel::<Outgoing>();
        let child = Arc::new(Mutex::new(None));
        let shared = child.clone();
        let read_only = Arc::new(AtomicBool::new(launch.read_only));
        let guard = read_only.clone();
        // This keeps the channel open, so dropping the session sends a mark.
        let answers = outgoing.clone();
        // Cannot fail, as the other end is still here.
        let _ = outgoing.send(Outgoing::Other(claude::hello(launch.read_only)));
        let gate = Gate {
            queue,
            session: LAST.fetch_add(1, Ordering::Relaxed) + 1,
            root: launch.root.clone(),
            outgoing: answers,
        };
        let own = gate.clone();
        thread::spawn(move || {
            let ended = run(launch, messages, &own, &shared, &guard, &mut report);
            own.queue.leave_all(own.session, true);
            report(Event::Exited(ended.err()));
        });
        Self {
            outgoing: Some(outgoing),
            child,
            read_only,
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
        self.read_only.store(false, Ordering::Relaxed);
    }

    pub fn reply(&self, ask: &Ask, reply: &Reply) {
        match Command::allowed(ask, reply) {
            // It gave up its turn to ask.
            Some(command) => self.gate.enter(command, true),
            None => self.write(Outgoing::Other(claude::reply(ask, reply))),
        }
    }

    /// Answers what it asked Verso to do.
    pub fn answer(&self, call: &Call, outcome: Result<&str, &str>) {
        self.write(Outgoing::Other(claude::outcome(call, outcome)));
    }

    /// Changes what it uses from now on, which it reports.
    pub fn pick(&self, pick: Pick, value: &str) {
        self.write(Outgoing::Other(claude::pick(pick, value)));
    }

    /// Asks it to end the current turn.
    pub fn interrupt(&self) {
        self.write(Outgoing::Other(claude::interrupt()));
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

fn run(
    launch: Launch,
    messages: mpsc::Receiver<Outgoing>,
    gate: &Gate,
    shared: &Mutex<Option<Child>>,
    read_only: &AtomicBool,
    report: &mut impl FnMut(Event),
) -> Result<(), String> {
    let resume = launch.resume.as_deref();
    // Two programs writing to one conversation would garble it.
    let mut copied = !launch.fork && resume.is_some_and(claude_chats::is_open);
    let mut child = background_command(&launch.command)
        .args(claude::arguments(resume, launch.fork || copied))
        .args(&launch.arguments)
        .args(claude::picked(&launch.picks))
        .current_dir(&launch.root)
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
    thread::spawn(move || {
        for message in messages {
            let message = match message {
                Outgoing::Message(text, images, notice) => claude::message(&text, &images, notice),
                Outgoing::Other(message) => message,
                // Closing the pipe ends the program.
                Outgoing::End => break,
            };
            if writeln!(input, "{message}").and(input.flush()).is_err() {
                break;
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
        for progress in claude::progress(&message) {
            gate.note(progress);
        }
        let read_only = read_only.load(Ordering::Relaxed);
        let answer = match claude::command(&message) {
            // Heavy ones are refused anyway.
            Some(command) if read_only => Some(command.go),
            Some(command) => {
                gate.enter(command, false);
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
            report(claude::allowed(event, &launch.arguments));
            if started && std::mem::take(&mut copied) {
                let note = "This chat is still open in another program, so you go on with a \
                            copy of it. What is said there does not show up here.";
                report(Event::Note(note.into()));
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
