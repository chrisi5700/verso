//! Answers the phone over HTTP.

use crate::text::Text;
use crate::{Act, Call, Devices, Math, view};
use flate2::{Compression, write::GzEncoder};
use serde::Deserialize;
use serde_json::{Value, json};
use socket2::{SockRef, TcpKeepalive};
use std::collections::HashSet;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};
use tiny_http::{Method, Request};

/// Always the same, as the phone keeps its key for this address.
pub const PORT: u16 = 8737;
/// How long the phone waits for something new until it asks again.
const LONGEST_WAIT: Duration = Duration::from_secs(25);
/// An agent that writes causes changes all the time.
const BETWEEN_LOOKS: Duration = Duration::from_millis(400);
const MOST_BYTES: u64 = 1 << 20;
const MOST_ITEMS: usize = 2000;
const MOST_REQUESTS: usize = 64;
/// How many of the last things done are remembered.
const REMEMBERED: usize = 500;
/// After how long a silent connection is checked, and how often then. Without
/// this, those of a phone that has lost its connection stay forever.
const SILENT: Duration = Duration::from_secs(30);
const CHECKED: Duration = Duration::from_secs(10);
/// Less is not worth compressing.
const SMALL: usize = 1000;

const PAGE: &str = include_str!("../page/index.html");
const SCRIPT: &str = include_str!("../page/app.js");
const STYLE: &str = include_str!("../page/app.css");
/// The page loads nothing from elsewhere, whatever an agent writes.
const POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; \
    connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

type OnCall = Box<dyn Fn(Call) + Send + Sync>;

/// Runs until it is dropped.
pub struct Server {
    shared: Arc<Shared>,
    /// Not shared with those who answer requests, as one of them can be stuck
    /// and would keep the port.
    http: Arc<tiny_http::Server>,
}

struct Shared {
    address: SocketAddr,
    devices: Arc<Devices>,
    call: OnCall,
    text: Text,
    /// Goes up with every change.
    changes: Mutex<u64>,
    changed: Condvar,
    over: AtomicBool,
    requests: AtomicUsize,
}

#[derive(Deserialize)]
struct Pair {
    code: String,
}

#[derive(Deserialize)]
struct Poll {
    chat: Option<String>,
    count: usize,
    have: HashSet<String>,
    /// The drawings that it has.
    #[serde(default)]
    drawings: HashSet<String>,
    /// What the phone shows.
    state: String,
}

#[derive(Deserialize)]
struct Step {
    chat: String,
    index: usize,
}

#[derive(Deserialize)]
struct Named {
    name: String,
    act: Act,
}

/// Why there is no answer.
enum Refused {
    /// The device is not paired.
    Unknown,
    Nonsense,
    /// Verso is closing or cannot answer.
    Gone,
}

impl From<serde_json::Error> for Refused {
    fn from(_: serde_json::Error) -> Self {
        Self::Nonsense
    }
}

impl From<mpsc::RecvError> for Refused {
    fn from(_: mpsc::RecvError) -> Self {
        Self::Gone
    }
}

impl From<io::Error> for Refused {
    fn from(_: io::Error) -> Self {
        Self::Gone
    }
}

impl Server {
    /// `call` runs on other threads.
    pub fn start(
        address: SocketAddr,
        devices: Arc<Devices>,
        math: Math,
        call: impl Fn(Call) + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let listener = TcpListener::bind(address)?;
        let address = listener.local_addr()?;
        let alive = TcpKeepalive::new().with_time(SILENT).with_interval(CHECKED);
        // Connections take this over. It works without, too.
        let _ = SockRef::from(&listener).set_tcp_keepalive(&alive);
        let http = tiny_http::Server::from_listener(listener, None).map_err(io::Error::other)?;
        let http = Arc::new(http);
        let shared = Arc::new(Shared {
            address,
            devices,
            call: Box::new(call),
            text: Text::new(math),
            changes: Mutex::new(0),
            changed: Condvar::new(),
            over: AtomicBool::new(false),
            requests: AtomicUsize::new(0),
        });
        let (all, incoming) = (shared.clone(), http.clone());
        thread::spawn(move || {
            while !all.over.load(Ordering::Relaxed) {
                // It ends early when this is over.
                let Ok(request) = incoming.recv() else {
                    continue;
                };
                let shared = all.clone();
                thread::spawn(move || shared.take(request));
            }
        });
        Ok(Self { shared, http })
    }

    /// What a phone opens to be paired with this code.
    pub fn link(&self, code: &str) -> String {
        // What comes after the # is never sent, not even by the browser.
        format!("http://{}/#{code}", self.shared.address)
    }

    pub fn address(&self) -> SocketAddr {
        self.shared.address
    }

    /// Tells the phones that there is something new.
    pub fn changed(&self) {
        let changes = self.shared.changes.lock();
        *changes.unwrap_or_else(PoisonError::into_inner) += 1;
        self.shared.changed.notify_all();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shared.over.store(true, Ordering::Relaxed);
        self.changed();
        self.http.unblock();
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        413 => "Content Too Large",
        _ => "Service Unavailable",
    }
}

fn squeezed(body: &[u8]) -> io::Result<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(body)?;
    encoder.finish()
}

/// `last` ends the connection. tiny_http has no way to say that, so this writes
/// the answer by itself.
fn respond(request: Request, status: u16, kind: &str, body: &str, last: bool) {
    let takes = value_of(&request, "Accept-Encoding").unwrap_or_default();
    let small = (body.len() > SMALL && takes.contains("gzip")).then(|| squeezed(body.as_bytes()));
    let small = small.and_then(Result::ok);
    let mut head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: {kind}\r\nContent-Security-Policy: {POLICY}\r\n\
         Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\n\
         X-Content-Type-Options: nosniff\r\n",
        reason(status)
    );
    if small.is_some() {
        head += "Content-Encoding: gzip\r\n";
    }
    if last {
        head += "Connection: close\r\n";
    }
    let body = small.as_deref().unwrap_or(body.as_bytes());
    head += &format!("Content-Length: {}\r\n\r\n", body.len());
    let mut writer = request.into_writer();
    // The phone may have lost its connection.
    let _ = writer
        .write_all(head.as_bytes())
        .and_then(|()| writer.write_all(body))
        .and_then(|()| writer.flush());
}

fn value_of(request: &Request, name: &'static str) -> Option<String> {
    let mut headers = request.headers().iter();
    let found = headers.find(|header| header.field.equiv(name))?;
    Some(found.value.as_str().to_owned())
}

/// What to call a device, from what its browser says.
fn device_name(request: &Request) -> &'static str {
    let agent = value_of(request, "User-Agent").unwrap_or_default();
    let known = [
        ("Android", "Android phone"),
        ("iPhone", "iPhone"),
        ("iPad", "iPad"),
        ("Windows", "Windows computer"),
        ("Macintosh", "Mac"),
        ("Linux", "Linux computer"),
    ];
    let found = known.iter().find(|(word, _)| agent.contains(word));
    found.map_or("Device", |(_, name)| name)
}

impl Shared {
    /// Reads a request and answers it, unless there are too many.
    fn take(&self, mut request: Request) {
        // The connection can break off in the middle of it, which is noticed
        // late or never. So it only counts once it is there.
        let mut body = Vec::new();
        let read = request.as_reader().take(MOST_BYTES + 1);
        if { read }.read_to_end(&mut body).is_err() {
            return;
        }
        if body.len() as u64 > MOST_BYTES {
            return respond(request, 413, "text/plain", "Too long", true);
        }
        if self.requests.fetch_add(1, Ordering::Relaxed) < MOST_REQUESTS {
            self.serve(request, &body);
        } else {
            respond(request, 503, "text/plain", "Too many requests", true);
        }
        self.requests.fetch_sub(1, Ordering::Relaxed);
    }

    fn serve(&self, request: Request, body: &[u8]) {
        // A web page that gives its own name this address gets nothing.
        let host = value_of(&request, "Host");
        if host != Some(self.address.to_string()) {
            return respond(request, 403, "text/plain", "Wrong address", true);
        }
        let file = match (request.method(), request.url()) {
            (Method::Get, "/") => Some(("text/html; charset=utf-8", PAGE)),
            (Method::Get, "/app.js") => Some(("text/javascript; charset=utf-8", SCRIPT)),
            (Method::Get, "/app.css") => Some(("text/css; charset=utf-8", STYLE)),
            (Method::Post, _) => None,
            _ => return respond(request, 404, "text/plain", "Not found", true),
        };
        if let Some((kind, body)) = file {
            return respond(request, 200, kind, body, true);
        }
        let (status, body) = match self.answer(&request, body) {
            Ok(body) => (200, body),
            Err(Refused::Unknown) => (401, json!({})),
            Err(Refused::Nonsense) => (400, json!({})),
            Err(Refused::Gone) => (503, json!({})),
        };
        // Once this is over, nobody answers on this connection any more, and the
        // phone would wait in vain. Only the polls are worth keeping it for.
        let last = request.url() != "/api/poll" || self.over.load(Ordering::Relaxed);
        respond(request, status, "application/json", &body.to_string(), last);
    }

    /// Whether this device may still do things.
    fn check(&self, key: &str) -> Result<(), Refused> {
        if self.over.load(Ordering::Relaxed) {
            return Err(Refused::Gone);
        }
        self.devices
            .admit(key)
            .then_some(())
            .ok_or(Refused::Unknown)
    }

    fn answer(&self, request: &Request, body: &[u8]) -> Result<Value, Refused> {
        let url = request.url().to_owned();
        let key = value_of(request, "Authorization").unwrap_or_default();
        let key = key.strip_prefix("Bearer ").unwrap_or_default().to_owned();
        if url != "/api/pair" {
            self.check(&key)?;
        }
        match &*url {
            "/api/pair" => {
                let Pair { code } = serde_json::from_slice(body)?;
                let key = self.devices.pair(&code, device_name(request))?;
                let key = key.ok_or(Refused::Unknown)?;
                (self.call)(Call::Paired);
                Ok(json!({ "key": key }))
            }
            "/api/poll" => self.poll(serde_json::from_slice(body)?, &key),
            "/api/step" => {
                let Step { chat, index } = serde_json::from_slice(body)?;
                let (answer, item) = mpsc::channel();
                (self.call)(Call::Item {
                    chat,
                    index,
                    answer,
                });
                match item.recv()? {
                    Some(verso_agent::Item::Tool(tool)) => Ok(view::step(&tool)),
                    _ => Err(Refused::Nonsense),
                }
            }
            "/api/act" => self.act(serde_json::from_slice(body)?, &key),
            _ => Err(Refused::Nonsense),
        }
    }

    /// Waits until there is something that the phone does not show yet.
    fn poll(&self, poll: Poll, key: &str) -> Result<Value, Refused> {
        let until = Instant::now() + LONGEST_WAIT;
        let mut shown = true;
        loop {
            let seen = *self.changes.lock().unwrap_or_else(PoisonError::into_inner);
            let (answer, look) = mpsc::channel();
            (self.call)(Call::Look {
                chat: poll.chat.clone(),
                count: poll.count.min(MOST_ITEMS),
                answer,
            });
            let (mut view, mut drawings) = view::look(&look.recv()?, &self.text);
            let state = view::hash(&view);
            // Only what has arrived there counts as seen.
            if shown
                && state == poll.state
                && let Some(chat) = poll.chat.clone()
            {
                (self.call)(Call::Seen { chat });
            }
            shown = false;
            if state != poll.state || Instant::now() >= until {
                view::without(&mut view, &poll.have);
                view["state"] = state.into();
                drawings.retain(|hash, _| !poll.drawings.contains(hash));
                let drawings = drawings
                    .iter()
                    .map(|(hash, svg)| (hash.clone(), json!(**svg)));
                view["drawings"] = Value::Object(drawings.collect());
                return Ok(view);
            }
            thread::sleep(BETWEEN_LOOKS);
            let changes = self.changes.lock().unwrap_or_else(PoisonError::into_inner);
            let left = until.saturating_duration_since(Instant::now());
            let same = |changes: &mut u64| *changes == seen;
            let waited = self.changed.wait_timeout_while(changes, left, same);
            drop(waited);
            // It may have been removed in the meantime.
            self.check(key)?;
        }
    }

    fn act(&self, Named { name, act }: Named, key: &str) -> Result<Value, Refused> {
        // The same one can come again while it is being done, and waits here.
        let mut done = self
            .devices
            .done
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some((_, outcome)) = done.iter().find(|(known, _)| *known == name) {
            return Ok(outcome.clone());
        }
        // Waiting can take long, and it may have been removed or all turned off.
        self.check(key)?;
        let (answer, outcome) = mpsc::channel();
        (self.call)(Call::Act { act, answer });
        let outcome = match outcome.recv()? {
            Ok(chat) => json!({ "chat": chat }),
            Err(why) => json!({ "problem": why }),
        };
        if done.len() == REMEMBERED {
            done.pop_front();
        }
        done.push_back((name, outcome.clone()));
        Ok(outcome)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Answer, Line, Look, Open};
    use std::net::TcpStream;
    use verso_agent::Item;

    /// Sends a request as a browser would, and returns the status and the body.
    fn ask(server: &Server, path: &str, key: &str, body: &str) -> (u16, Value) {
        let host = server.address().to_string();
        ask_at(server.address(), &host, path, key, body)
    }

    fn ask_at(at: SocketAddr, host: &str, path: &str, key: &str, body: &str) -> (u16, Value) {
        let mut stream = TcpStream::connect(at).unwrap();
        let method = if body.is_empty() { "GET" } else { "POST" };
        let head = format!(
            "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\
             User-Agent: Mozilla/5.0 (Linux; Android 16)\r\n\
             Authorization: Bearer {key}\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(head.as_bytes()).unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        let status = answer[9..12].parse().unwrap();
        let (_, body) = answer.split_once("\r\n\r\n").unwrap();
        (status, serde_json::from_str(body).unwrap_or_default())
    }

    /// Shows one chat with everything that was sent.
    fn server() -> (Server, String, Arc<Mutex<Vec<Act>>>) {
        let acts: Arc<Mutex<Vec<Act>>> = Arc::default();
        let devices = Arc::new(Devices::default());
        let address = "127.0.0.1:0".parse().unwrap();
        let server = start(address, &devices, &acts).unwrap();
        let code = devices.new_code().unwrap();
        assert!(server.link(&code).ends_with(&format!("/#{code}")));
        let body = json!({ "code": code }).to_string();
        let (status, paired) = ask(&server, "/api/pair", "", &body);
        assert_eq!((status, &*devices.all()[0].name), (200, "Android phone"));
        assert_eq!(ask(&server, "/api/pair", "", &body).0, 401);
        (server, paired["key"].as_str().unwrap().to_owned(), acts)
    }

    fn start(
        address: SocketAddr,
        devices: &Arc<Devices>,
        acts: &Arc<Mutex<Vec<Act>>>,
    ) -> io::Result<Server> {
        let all = acts.clone();
        let call = move |call| match call {
            Call::Look { chat, answer, .. } => {
                let acts = all.lock().unwrap();
                let items = acts.iter().map(|act| Item::User(format!("{act:?}")));
                let items: Vec<_> = items.collect();
                let open = Open {
                    total: items.len(),
                    items,
                    ..Open::default()
                };
                let line = Line {
                    address: "x".into(),
                    ..Line::default()
                };
                let open = chat.is_some().then_some(open);
                let chats = vec![line];
                answer.send(Look { chats, open }).unwrap();
            }
            Call::Act { act, answer } => {
                all.lock().unwrap().push(act);
                answer.send(Ok(None)).unwrap();
            }
            Call::Item { answer, .. } => answer.send(None).unwrap(),
            Call::Paired | Call::Seen { .. } => {}
        };
        let math = Math {
            prepare: |text| text.to_owned(),
            draw: |_, _| None,
        };
        Server::start(address, devices.clone(), math, call)
    }

    fn poll(state: &str) -> String {
        json!({ "chat": "x", "count": 9, "have": [], "state": state }).to_string()
    }

    #[test]
    fn only_paired_devices_get_answers() {
        let (server, key, _) = server();
        for path in ["/", "/app.js", "/app.css"] {
            assert_eq!(ask(&server, path, "", "").0, 200);
        }
        assert_eq!(ask(&server, "/other", &key, "").0, 404);
        for path in ["/api/poll", "/api/act", "/api/step"] {
            assert_eq!(ask(&server, path, "", &poll("")).0, 401);
            assert_eq!(ask(&server, path, "wrong", &poll("")).0, 401);
        }
        assert_eq!(ask(&server, "/api/poll", &key, &poll("")).0, 200);
        assert_eq!(ask(&server, "/api/poll", &key, "{").0, 400);
        // A name that leads here does not help the page of somebody else.
        assert_eq!(
            ask_at(server.address(), "evil.example", "/", &key, "").0,
            403
        );
    }

    #[test]
    fn what_is_sent_twice_is_done_once() {
        let (server, key, acts) = server();
        let send = |name: &str| {
            let act = json!({ "send": { "chat": "x", "text": "Go on" } });
            let body = json!({ "name": name, "act": act }).to_string();
            assert_eq!(ask(&server, "/api/act", &key, &body).0, 200);
        };
        thread::scope(|scope| {
            (0..4).for_each(|_| drop(scope.spawn(|| send("a"))));
        });
        send("b");
        assert_eq!(acts.lock().unwrap().len(), 2);
        // The phone cannot allow something forever.
        let act = json!({ "answer": { "chat": "x", "ask": "1", "answer": "allow_always" } });
        let body = json!({ "name": "c", "act": act }).to_string();
        assert_eq!(ask(&server, "/api/act", &key, &body).0, 400);
        let act = json!({ "answer": { "chat": "x", "ask": "1", "answer": "allow" } });
        let act: Act = serde_json::from_value(act).unwrap();
        assert!(matches!(
            act,
            Act::Answer {
                answer: Answer::Allow,
                ..
            }
        ));
    }

    #[test]
    fn the_phone_waits_for_changes_and_is_let_go_at_the_end() {
        let (server, key, acts) = server();
        let (_, first) = ask(&server, "/api/poll", &key, &poll(""));
        let state = first["state"].as_str().unwrap();
        let waits = Instant::now();
        thread::scope(|scope| {
            let next = scope.spawn(|| ask(&server, "/api/poll", &key, &poll(state)));
            thread::sleep(Duration::from_millis(600));
            assert!(!next.is_finished());
            acts.lock().unwrap().push(Act::Stop { chat: "x".into() });
            server.changed();
            let (_, next) = next.join().unwrap();
            assert_eq!(next["open"]["items"].as_array().unwrap().len(), 1);
        });
        assert!(waits.elapsed() < LONGEST_WAIT / 2);

        let (_, last) = ask(&server, "/api/poll", &key, &poll(""));
        let last = last["state"].as_str().unwrap().to_owned();
        let address = server.address();
        let waiting = thread::spawn(move || {
            ask_at(
                address,
                &address.to_string(),
                "/api/poll",
                &key,
                &poll(&last),
            )
            .0
        });
        thread::sleep(Duration::from_millis(600));
        drop(server);
        assert_eq!(waiting.join().unwrap(), 503);
        assert!(waits.elapsed() < LONGEST_WAIT / 2);
        assert_eq!(address.ip().to_string(), "127.0.0.1");
    }

    #[test]
    fn a_new_server_knows_what_was_done_and_forgets_removed_phones() {
        let (server, key, acts) = server();
        let devices = server.shared.devices.clone();
        let act = json!({ "send": { "chat": "x", "text": "Go on" } });
        let body = json!({ "name": "a", "act": act }).to_string();
        assert_eq!(ask(&server, "/api/act", &key, &body).0, 200);
        drop(server);
        let server = start("127.0.0.1:0".parse().unwrap(), &devices, &acts).unwrap();
        assert_eq!(ask(&server, "/api/act", &key, &body).0, 200);
        assert_eq!(acts.lock().unwrap().len(), 1);

        // It is removed while its message is on the way.
        let body = body.replace("\"a\"", &format!("\"{}\"", "b".repeat(5000)));
        let mut stream = TcpStream::connect(server.address()).unwrap();
        let head = format!(
            "POST /api/act HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {key}\r\n\
             Content-Length: {}\r\n\r\n",
            server.address(),
            body.len()
        );
        stream.write_all(head.as_bytes()).unwrap();
        thread::sleep(Duration::from_millis(100));
        devices.remove(&devices.all()[0]).unwrap();
        stream.write_all(body.as_bytes()).unwrap();
        let mut status = [0; 12];
        stream.read_exact(&mut status).unwrap();
        assert_eq!(&status[9..], b"401");
        assert_eq!(acts.lock().unwrap().len(), 1);
    }

    #[test]
    fn requests_that_break_off_block_nothing() {
        let (server, key, acts) = server();
        let address = server.address();
        let broken: Vec<_> = (0..=MOST_REQUESTS)
            .map(|_| {
                let mut stream = TcpStream::connect(address).unwrap();
                let head = "POST /api/poll HTTP/1.1\r\nContent-Length: 9999\r\n\r\n{";
                stream.write_all(head.as_bytes()).unwrap();
                stream
            })
            .collect();
        thread::sleep(Duration::from_millis(200));
        assert_eq!(ask(&server, "/api/poll", &key, &poll("")).0, 200);
        let long = " ".repeat(MOST_BYTES as usize + 1);
        assert_eq!(ask(&server, "/api/act", &key, &long).0, 413);

        // The port is free again soon after it is over.
        let devices = server.shared.devices.clone();
        drop(server);
        let until = Instant::now() + Duration::from_secs(2);
        let again = loop {
            match start(address, &devices, &acts) {
                Err(_) if Instant::now() < until => thread::sleep(Duration::from_millis(20)),
                again => break again,
            }
        };
        assert_eq!(ask(&again.unwrap(), "/api/poll", &key, &poll("")).0, 200);
        drop(broken);
    }

    #[test]
    fn long_answers_are_compressed() {
        let (server, ..) = server();
        let mut stream = TcpStream::connect(server.address()).unwrap();
        let head = format!(
            "GET /app.js HTTP/1.1\r\nHost: {}\r\nAccept-Encoding: gzip, deflate\r\n\
             Connection: close\r\n\r\n",
            server.address()
        );
        stream.write_all(head.as_bytes()).unwrap();
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).unwrap();
        let end = answer
            .windows(4)
            .position(|bytes| bytes == b"\r\n\r\n")
            .unwrap();
        let head = String::from_utf8_lossy(&answer[..end]);
        assert!(head.contains("Content-Encoding: gzip"), "{head}");
        let mut script = String::new();
        let mut body = flate2::read::GzDecoder::new(&answer[end + 4..]);
        body.read_to_string(&mut script).unwrap();
        assert_eq!(script, SCRIPT);
    }
}
