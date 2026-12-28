//! The connection to a debug adapter: requests with their answers, and events.

use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};
use verso_core::framed;

/// How long an answer may take. Loading symbols does not count, as the answer
/// to that is not waited for.
const PATIENCE: Duration = Duration::from_secs(15);
/// How long it may take until a debugger listens.
const CONNECT: Duration = Duration::from_secs(10);
/// How much of what was said is kept.
const LOG_LINES: usize = 2000;
/// Longer messages are cut in the log.
const LOG_LENGTH: usize = 2000;

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) enum Incoming {
    Event(String, Value),
    /// The answer to something that was sent with [`Client::tell`].
    Answer(&'static str, Result<Value, String>),
    Closed,
}

/// Something the debugger wants done.
pub(crate) struct Request {
    pub seq: i64,
    pub command: String,
    pub arguments: Value,
}

enum Waiting {
    /// Someone waits for it.
    Asked(Sender<Result<Value, String>>),
    /// It comes with the events.
    Told(&'static str),
}

pub(crate) struct Client {
    outgoing: Mutex<Option<Sender<Value>>>,
    /// `None` once no answer can come any more.
    waiting: Mutex<Option<HashMap<i64, Waiting>>>,
    last: AtomicI64,
    log: Mutex<VecDeque<String>>,
    child: Mutex<Option<Child>>,
    /// The connection, unless it talks through its input and output.
    stream: Mutex<Option<TcpStream>>,
    /// Tells that it is over.
    events: Mutex<Option<Sender<Incoming>>>,
}

pub(crate) struct Started {
    pub client: Arc<Client>,
    pub incoming: Receiver<Incoming>,
    pub requests: Receiver<Request>,
}

/// A port that nobody uses now.
pub(crate) fn free_port() -> Option<u16> {
    let listener = TcpListener::bind("127.0.0.1:0").ok()?;
    Some(listener.local_addr().ok()?.port())
}

fn connect(
    address: &str,
    child: &mut Option<Child>,
    stopping: &dyn Fn() -> bool,
) -> Result<TcpStream, String> {
    let until = Instant::now() + CONNECT;
    loop {
        match TcpStream::connect(address) {
            Ok(stream) => return Ok(stream),
            Err(error) => {
                let ended = child
                    .as_mut()
                    .is_some_and(|c| !matches!(c.try_wait(), Ok(None)));
                if ended || child.is_none() || stopping() || Instant::now() > until {
                    return Err(format!("Could not connect to {address}: {error}"));
                }
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
}

impl Client {
    /// Starts a debugger, connects to one, or both. `stopping` says whether
    /// nobody wants it any more.
    pub fn start(
        command: Option<Command>,
        address: Option<&str>,
        stopping: &dyn Fn() -> bool,
    ) -> Result<Started, String> {
        let client = Arc::new(Self {
            outgoing: Mutex::default(),
            waiting: Mutex::new(Some(HashMap::new())),
            last: AtomicI64::new(0),
            log: Mutex::default(),
            child: Mutex::default(),
            stream: Mutex::default(),
            events: Mutex::default(),
        });
        let mut child = None;
        if let Some(mut command) = command {
            client.note("start", &format!("{command:?}"));
            let piped = || match address {
                Some(_) => Stdio::null(),
                None => Stdio::piped(),
            };
            command.stdin(piped()).stdout(Stdio::piped());
            let mut started = command.stderr(Stdio::piped()).spawn().map_err(|error| {
                let program = command.get_program().to_string_lossy();
                format!("Could not start {program}: {error}")
            })?;
            let errors = started.stderr.take();
            client.collect(errors);
            child = Some(started);
        }
        let (output, input): (Box<dyn Read + Send>, Box<dyn Write + Send>) = match address {
            Some(address) => {
                let stream = match connect(address, &mut child, stopping) {
                    Ok(stream) => stream,
                    Err(problem) => {
                        *lock(&client.child) = child;
                        client.end();
                        return Err(problem);
                    }
                };
                // Small messages must not wait for others.
                let _ = stream.set_nodelay(true);
                if let Some(child) = &mut child {
                    client.collect(child.stdout.take());
                }
                let output = stream.try_clone().map_err(|error| error.to_string())?;
                *lock(&client.stream) = stream.try_clone().ok();
                (Box::new(output), Box::new(stream))
            }
            None => {
                let pipes = child.as_mut().and_then(|child| {
                    let (output, input) = (child.stdout.take()?, child.stdin.take()?);
                    Some((output, input))
                });
                let (output, input) = pipes.ok_or("There is no debugger to talk to.")?;
                (Box::new(output), Box::new(input))
            }
        };
        *lock(&client.child) = child;
        let (incoming, requests) = client.talk(output, input);
        Ok(Started {
            client,
            incoming,
            requests,
        })
    }

    /// Keeps what it says apart from the protocol.
    fn collect(self: &Arc<Self>, output: Option<impl Read + Send + 'static>) {
        let Some(output) = output else {
            return;
        };
        let (client, mut output) = (self.clone(), BufReader::new(output));
        thread::spawn(move || {
            let mut line = Vec::new();
            while output.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
                client.note("says", String::from_utf8_lossy(&line).trim_end());
                line.clear();
            }
        });
    }

    fn talk(
        self: &Arc<Self>,
        output: impl Read + Send + 'static,
        mut input: impl Write + Send + 'static,
    ) -> (Receiver<Incoming>, Receiver<Request>) {
        let (sender, messages) = channel::<Value>();
        *lock(&self.outgoing) = Some(sender);
        thread::spawn(move || {
            for message in messages {
                if framed::write(&mut input, &message).is_err() {
                    break;
                }
            }
        });
        let (events, incoming) = channel();
        *lock(&self.events) = Some(events.clone());
        let (wanted, requests) = channel();
        let client = self.clone();
        thread::spawn(move || {
            let mut output = BufReader::new(output);
            loop {
                match framed::read(&mut output) {
                    // Fails once nobody listens any more.
                    Ok(Some(message)) => drop(client.receive(message, &events, &wanted)),
                    Ok(None) => break,
                    Err(error) => {
                        client.note("lost", &error.to_string());
                        break;
                    }
                }
            }
            *lock(&client.outgoing) = None;
            // Whoever waits is told by this.
            *lock(&client.waiting) = None;
            let _ = events.send(Incoming::Closed);
        });
        (incoming, requests)
    }

    fn receive(
        &self,
        mut message: Value,
        events: &Sender<Incoming>,
        wanted: &Sender<Request>,
    ) -> Option<()> {
        let kind = message["type"].as_str().unwrap_or_default().to_owned();
        let name = |key: &str| message[key].as_str().unwrap_or_default().to_owned();
        self.note("<-", &message.to_string());
        match &kind[..] {
            "event" => {
                let event = name("event");
                let body = message["body"].take();
                events.send(Incoming::Event(event, body)).ok()
            }
            "request" => {
                let request = Request {
                    seq: message["seq"].as_i64().unwrap_or_default(),
                    command: name("command"),
                    arguments: message["arguments"].take(),
                };
                wanted.send(request).ok()
            }
            _ => {
                let id = message["request_seq"].as_i64()?;
                let waiting = lock(&self.waiting).as_mut()?.remove(&id)?;
                let answer = match message["success"].as_bool() {
                    Some(true) => Ok(message["body"].take()),
                    _ => Err(problem(&message)),
                };
                match waiting {
                    Waiting::Asked(sender) => sender.send(answer).ok(),
                    Waiting::Told(command) => events.send(Incoming::Answer(command, answer)).ok(),
                }
            }
        }
    }

    /// `shown` is for the log, if the arguments are nothing for it.
    fn send(&self, command: &str, arguments: Value, shown: Option<Value>, waiting: Waiting) {
        let id = self.last.fetch_add(1, Ordering::Relaxed) + 1;
        if let Some(all) = lock(&self.waiting).as_mut() {
            all.insert(id, waiting);
        }
        let mut message = json!({ "seq": id, "type": "request", "command": command });
        if !arguments.is_null() {
            message["arguments"] = shown.unwrap_or_else(|| arguments.clone());
        }
        self.note("->", &message.to_string());
        if !arguments.is_null() {
            message["arguments"] = arguments;
        }
        self.write(message);
    }

    fn write(&self, message: Value) {
        if let Some(outgoing) = &*lock(&self.outgoing) {
            // Fails if it has just ended.
            let _ = outgoing.send(message);
        }
    }

    /// Sends a request whose answer comes with the events.
    pub fn tell(&self, command: &'static str, arguments: Value) {
        self.send(command, arguments, None, Waiting::Told(command));
    }

    /// The same, but the log gets something else.
    pub fn tell_secretly(&self, command: &'static str, arguments: Value, shown: Value) {
        self.send(command, arguments, Some(shown), Waiting::Told(command));
    }

    /// Sends a request and waits for the answer.
    pub fn ask(&self, command: &str, arguments: Value) -> Result<Value, String> {
        let (sender, answer) = channel();
        self.send(command, arguments, None, Waiting::Asked(sender));
        match answer.recv_timeout(PATIENCE) {
            Ok(answer) => answer,
            Err(RecvTimeoutError::Timeout) => {
                Err(format!("The debugger does not answer \"{command}\"."))
            }
            Err(RecvTimeoutError::Disconnected) => Err("The debugger has ended.".into()),
        }
    }

    pub fn answer(&self, request: &Request, answer: Result<Value, String>) {
        let id = self.last.fetch_add(1, Ordering::Relaxed) + 1;
        let mut message = json!({
            "seq": id, "type": "response", "request_seq": request.seq,
            "command": request.command, "success": answer.is_ok(),
        });
        match answer {
            Ok(body) => message["body"] = body,
            Err(problem) => message["message"] = problem.into(),
        }
        self.note("->", &message.to_string());
        self.write(message);
    }

    fn note(&self, what: &str, text: &str) {
        let mut log = lock(&self.log);
        if log.len() == LOG_LINES {
            log.pop_front();
        }
        let cut = text.char_indices().nth(LOG_LENGTH).map(|(at, _)| at);
        let more = if cut.is_some() { "\u{2026}" } else { "" };
        log.push_back(format!(
            "{what} {}{more}",
            &text[..cut.unwrap_or(text.len())]
        ));
    }

    /// Everything that was said lately, for finding out what went wrong.
    pub fn log(&self) -> String {
        let log = lock(&self.log);
        log.iter().map(|line| format!("{line}\n")).collect()
    }

    /// What it printed last apart from the protocol, which is where most say
    /// why they do not work.
    pub fn last_words(&self) -> Option<String> {
        let log = lock(&self.log);
        let said: Vec<_> = log.iter().filter_map(|l| l.strip_prefix("says ")).collect();
        let said = said[said.len().saturating_sub(5)..].join("\n");
        (!said.trim().is_empty()).then_some(said)
    }

    /// Ends the debugger if it does not do so by itself.
    pub fn end(&self) {
        *lock(&self.outgoing) = None;
        let child = lock(&self.child).take();
        let stream = lock(&self.stream).take();
        if child.is_none() && stream.is_none() {
            return;
        }
        thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(2);
            let Some(mut child) = child else {
                thread::sleep(Duration::from_secs(2));
                // Fails if it has just closed it.
                let _ = stream.map(|stream| stream.shutdown(Shutdown::Both));
                return;
            };
            while Instant::now() < until {
                if !matches!(child.try_wait(), Ok(None)) {
                    return;
                }
                thread::sleep(Duration::from_millis(20));
            }
            // Fails if it has just ended.
            let _ = child.kill();
            let _ = child.wait();
        });
    }

    /// Ends the debugger or the connection to it at once.
    pub fn kill(&self) {
        if let Some(child) = lock(&self.child).as_mut() {
            let _ = child.kill();
        }
        if let Some(stream) = &*lock(&self.stream) {
            let _ = stream.shutdown(Shutdown::Both);
        }
        // Something it started can keep its output open.
        *lock(&self.waiting) = None;
        if let Some(events) = &*lock(&self.events) {
            let _ = events.send(Incoming::Closed);
        }
    }
}

/// Why a request failed, in words.
fn problem(message: &Value) -> String {
    let error = &message["body"]["error"];
    if let Some(format) = error["format"].as_str() {
        let mut text = format.to_owned();
        for (name, value) in error["variables"].as_object().into_iter().flatten() {
            let value = value
                .as_str()
                .map_or_else(|| value.to_string(), str::to_owned);
            text = text.replace(&format!("{{{name}}}"), &value);
        }
        return text;
    }
    match message["message"].as_str() {
        Some(text) if !text.is_empty() => text.to_owned(),
        _ => "The debugger does not say why.".into(),
    }
}
