use crate::{Ask, Event, Reply, claude};
use serde_json::Value;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Stdio};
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
}

/// A running agent. Dropping it stops the current turn and ends the program.
pub struct Session {
    outgoing: Option<mpsc::Sender<Value>>,
    child: Arc<Mutex<Option<Child>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Session {
    /// Returns at once. Failing to start is reported as [`Event::Exited`],
    /// which is always the last event.
    pub fn start(launch: Launch, mut report: impl FnMut(Event) + Send + 'static) -> Self {
        let (outgoing, messages) = mpsc::channel::<Value>();
        let child = Arc::new(Mutex::new(None));
        let shared = child.clone();
        // This keeps the channel open, so dropping the session sends a mark.
        let answers = outgoing.clone();
        thread::spawn(move || {
            let ended = run(launch, messages, answers, &shared, &mut report);
            report(Event::Exited(ended.err()));
        });
        Self {
            outgoing: Some(outgoing),
            child,
        }
    }

    fn write(&self, message: Value) {
        if let Some(outgoing) = &self.outgoing {
            // Fails if the program has ended, which is reported by itself.
            let _ = outgoing.send(message);
        }
    }

    pub fn send(&self, text: &str) {
        self.write(claude::message(text));
    }

    pub fn reply(&self, ask: &Ask, reply: &Reply) {
        self.write(claude::reply(ask, reply));
    }

    /// Asks it to end the current turn.
    pub fn interrupt(&self) {
        self.write(claude::interrupt());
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
        self.write(Value::Null);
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
    messages: mpsc::Receiver<Value>,
    answers: mpsc::Sender<Value>,
    shared: &Mutex<Option<Child>>,
    report: &mut impl FnMut(Event),
) -> Result<(), String> {
    let mut child = background_command(&launch.command)
        .args(claude::arguments(launch.resume.as_deref()))
        .args(&launch.arguments)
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
            // Nothing follows this, and closing the pipe ends the program.
            if message.is_null() || writeln!(input, "{message}").and(input.flush()).is_err() {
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
        if let Some(refusal) = claude::refusal(&message) {
            // Fails if the program has ended.
            let _ = answers.send(refusal);
        }
        claude::events(&message, &launch.root)
            .into_iter()
            .for_each(&mut *report);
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
