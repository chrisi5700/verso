//! Answers the phone over HTTP.

use crate::text::Text;
use crate::{Act, Call, Devices, Math, view};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashSet, VecDeque};
use std::io::{self, Read};
use std::net::{SocketAddr, TcpListener};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};
use tiny_http::{Header, Method, Request, Response};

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
}

struct Shared {
    server: tiny_http::Server,
    address: SocketAddr,
    devices: Arc<Devices>,
    call: OnCall,
    text: Text,
    /// Goes up with every change.
    changes: Mutex<u64>,
    changed: Condvar,
    over: AtomicBool,
    requests: AtomicUsize,
    /// What was done, by the names that the phone gave it. If the answer is lost
    /// on the way, it asks again, and that must not do it twice.
    done: Mutex<VecDeque<(String, Value)>>,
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
        let server = tiny_http::Server::from_listener(listener, None).map_err(io::Error::other)?;
        let shared = Arc::new(Shared {
            server,
            address,
            devices,
            call: Box::new(call),
            text: Text::new(math),
            changes: Mutex::new(0),
            changed: Condvar::new(),
            over: AtomicBool::new(false),
            requests: AtomicUsize::new(0),
            done: Mutex::default(),
        });
        let all = shared.clone();
        thread::spawn(move || {
            while !all.over.load(Ordering::Relaxed) {
                // It ends early when this is over.
                let Ok(request) = all.server.recv() else {
                    continue;
                };
                if all.requests.fetch_add(1, Ordering::Relaxed) >= MOST_REQUESTS {
                    all.requests.fetch_sub(1, Ordering::Relaxed);
                    respond(request, 503, "text/plain", "Too many requests");
                    continue;
                }
                let shared = all.clone();
                thread::spawn(move || {
                    shared.serve(request);
                    shared.requests.fetch_sub(1, Ordering::Relaxed);
                });
            }
        });
        Ok(Self { shared })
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
        self.shared.server.unblock();
    }
}

fn header(name: &str, value: &str) -> Option<Header> {
    Header::from_bytes(name, value).ok()
}

fn respond(request: Request, status: u16, kind: &str, body: &str) {
    let mut response = Response::from_string(body).with_status_code(status);
    let headers = [
        ("Content-Type", kind),
        ("Content-Security-Policy", POLICY),
        ("Cache-Control", "no-store"),
        ("Referrer-Policy", "no-referrer"),
        ("X-Content-Type-Options", "nosniff"),
    ];
    for header in headers
        .iter()
        .filter_map(|(name, value)| header(name, value))
    {
        response.add_header(header);
    }
    // The phone may have lost its connection.
    let _ = request.respond(response);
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
    fn serve(&self, mut request: Request) {
        // A web page that gives its own name this address gets nothing.
        let host = value_of(&request, "Host");
        if host != Some(self.address.to_string()) {
            return respond(request, 403, "text/plain", "Wrong address");
        }
        let file = match (request.method(), request.url()) {
            (Method::Get, "/") => Some(("text/html; charset=utf-8", PAGE)),
            (Method::Get, "/app.js") => Some(("text/javascript; charset=utf-8", SCRIPT)),
            (Method::Get, "/app.css") => Some(("text/css; charset=utf-8", STYLE)),
            (Method::Post, _) => None,
            _ => return respond(request, 404, "text/plain", "Not found"),
        };
        if let Some((kind, body)) = file {
            return respond(request, 200, kind, body);
        }
        let (status, body) = match self.answer(&mut request) {
            Ok(body) => (200, body),
            Err(Refused::Unknown) => (401, json!({})),
            Err(Refused::Nonsense) => (400, json!({})),
            Err(Refused::Gone) => (503, json!({})),
        };
        respond(request, status, "application/json", &body.to_string());
    }

    fn answer(&self, request: &mut Request) -> Result<Value, Refused> {
        let url = request.url().to_owned();
        let key = value_of(request, "Authorization").unwrap_or_default();
        let key = key.strip_prefix("Bearer ").unwrap_or_default().to_owned();
        if url != "/api/pair" && !self.devices.admit(&key) {
            return Err(Refused::Unknown);
        }
        let mut body = Vec::new();
        request
            .as_reader()
            .take(MOST_BYTES)
            .read_to_end(&mut body)?;
        match &*url {
            "/api/pair" => {
                let Pair { code } = serde_json::from_slice(&body)?;
                let key = self.devices.pair(&code, device_name(request))?;
                let key = key.ok_or(Refused::Unknown)?;
                (self.call)(Call::Paired);
                Ok(json!({ "key": key }))
            }
            "/api/poll" => self.poll(serde_json::from_slice(&body)?, &key),
            "/api/step" => {
                let Step { chat, index } = serde_json::from_slice(&body)?;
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
            "/api/act" => self.act(serde_json::from_slice(&body)?),
            _ => Err(Refused::Nonsense),
        }
    }

    /// Waits until there is something that the phone does not show yet.
    fn poll(&self, poll: Poll, key: &str) -> Result<Value, Refused> {
        let until = Instant::now() + LONGEST_WAIT;
        loop {
            let seen = *self.changes.lock().unwrap_or_else(PoisonError::into_inner);
            let (answer, look) = mpsc::channel();
            (self.call)(Call::Look {
                chat: poll.chat.clone(),
                count: poll.count.min(MOST_ITEMS),
                answer,
            });
            let mut view = view::look(&look.recv()?, &self.text);
            let state = view::hash(&view);
            if state != poll.state || Instant::now() >= until {
                view::without(&mut view, &poll.have);
                view["state"] = state.into();
                return Ok(view);
            }
            thread::sleep(BETWEEN_LOOKS);
            let changes = self.changes.lock().unwrap_or_else(PoisonError::into_inner);
            let left = until.saturating_duration_since(Instant::now());
            let same = |changes: &mut u64| *changes == seen;
            let waited = self.changed.wait_timeout_while(changes, left, same);
            drop(waited);
            if self.over.load(Ordering::Relaxed) {
                return Err(Refused::Gone);
            }
            // It may have been removed in the meantime.
            if !self.devices.admit(key) {
                return Err(Refused::Unknown);
            }
        }
    }

    fn act(&self, Named { name, act }: Named) -> Result<Value, Refused> {
        // The same one can come again while it is being done, and waits here.
        let mut done = self.done.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, outcome)) = done.iter().find(|(known, _)| *known == name) {
            return Ok(outcome.clone());
        }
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
    use std::io::Write;
    use std::net::TcpStream;
    use verso_agent::Item;

    /// Sends a request as a browser would, and returns the status and the body.
    fn ask(server: &Server, path: &str, key: &str, body: &str) -> (u16, Value) {
        let host = server.address().to_string();
        ask_as(server, &host, path, key, body)
    }

    fn ask_as(server: &Server, host: &str, path: &str, key: &str, body: &str) -> (u16, Value) {
        let mut stream = TcpStream::connect(server.address()).unwrap();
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
        let all = acts.clone();
        let devices = Arc::new(Devices::default());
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
            Call::Paired => {}
        };
        let math = Math {
            prepare: |text| text.to_owned(),
            draw: |_, _| None,
        };
        let address = "127.0.0.1:0".parse().unwrap();
        let server = Server::start(address, devices.clone(), math, call).unwrap();
        let code = devices.new_code().unwrap();
        assert!(server.link(&code).ends_with(&format!("/#{code}")));
        let body = json!({ "code": code }).to_string();
        let (status, paired) = ask(&server, "/api/pair", "", &body);
        assert_eq!((status, &*devices.all()[0].name), (200, "Android phone"));
        assert_eq!(ask(&server, "/api/pair", "", &body).0, 401);
        (server, paired["key"].as_str().unwrap().to_owned(), acts)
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
        assert_eq!(ask_as(&server, "evil.example", "/", &key, "").0, 403);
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
        let shared = server.shared.clone();
        let waiting = thread::spawn(move || {
            let waiting = Server { shared };
            let answer = ask(&waiting, "/api/poll", &key, &poll(&last));
            std::mem::forget(waiting);
            answer.0
        });
        thread::sleep(Duration::from_millis(600));
        drop(server);
        assert_eq!(waiting.join().unwrap(), 503);
        assert!(waits.elapsed() < LONGEST_WAIT / 2);
        assert_eq!(address.ip().to_string(), "127.0.0.1");
    }
}
