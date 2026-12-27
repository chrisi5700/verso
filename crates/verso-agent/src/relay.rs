//! Lets Codex ask whether a command may run now.
//!
//! Codex starts a program before every command and waits for it. That is Verso
//! itself with [`HOOK`], which asks the Verso that started Codex and ends once
//! it gets an answer. If anything goes wrong, the command just runs.

use serde_json::Value;
use std::hash::{BuildHasher, RandomState};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

/// The argument that makes Verso do this and nothing else.
pub const HOOK: &str = "--agent-hook";
/// Says where to ask, and a word that others on this computer do not know.
const PLACE: &str = "VERSO_HOOK";
/// Whoever connects has to say what they want by then.
const PATIENCE: Duration = Duration::from_secs(10);

/// Asks whether a command may run, and returns once it may.
pub fn relay() {
    let mut step = String::new();
    // Without a question there is nothing to wait for.
    let _ = std::io::stdin().read_to_string(&mut step);
    let _ = wait(&step, &std::env::var(PLACE).unwrap_or_default());
    println!("{{}}");
}

fn wait(step: &str, place: &str) -> Option<()> {
    let (port, word) = place.split_once(':')?;
    let step: Value = serde_json::from_str(step).ok()?;
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port.parse().ok()?)).ok()?;
    writeln!(stream, "{word}\n{step}").ok()?;
    // It is closed when the command may run, and also if Verso ends.
    stream.read_to_end(&mut Vec::new()).ok()?;
    Some(())
}

/// How Codex has to call this program.
pub fn command(program: &Path) -> Option<String> {
    let program = program.to_str()?;
    if cfg!(windows) {
        return Some(format!("\"{program}\" {HOOK}"));
    }
    Some(format!("'{}' {HOOK}", program.replace('\'', "'\\''")))
}

/// Takes the questions of one agent until it is dropped.
pub struct Relay {
    address: SocketAddr,
    word: String,
    over: Arc<AtomicBool>,
}

/// Lets the command run when it is dropped.
pub struct Held(TcpStream);

impl Drop for Held {
    fn drop(&mut self) {
        // Fails if nobody waits any more.
        let _ = self.0.shutdown(Shutdown::Both);
    }
}

impl Relay {
    pub fn new(ask: impl Fn(Value, Held) + Send + Sync + 'static) -> std::io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let address = listener.local_addr()?;
        // The standard library seeds these from the system.
        let part = || RandomState::new().hash_one(address);
        let word = format!("{:016x}{:016x}", part(), part());
        let over = Arc::new(AtomicBool::new(false));
        let (known, ended, ask) = (word.clone(), over.clone(), Arc::new(ask));
        thread::spawn(move || {
            for stream in listener.incoming() {
                if ended.load(Ordering::Relaxed) {
                    return;
                }
                let Ok(stream) = stream else { continue };
                let (known, ask) = (known.clone(), ask.clone());
                thread::spawn(move || {
                    if let Some(step) = question(&stream, &known) {
                        ask(step, Held(stream));
                    }
                });
            }
        });
        Ok(Self {
            address,
            word,
            over,
        })
    }

    /// The variable for Codex, which it passes on.
    pub fn place(&self) -> (&'static str, String) {
        (PLACE, format!("{}:{}", self.address.port(), self.word))
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.over.store(true, Ordering::Relaxed);
        // It looks at that when somebody connects.
        let _ = TcpStream::connect(self.address);
    }
}

fn question(stream: &TcpStream, known: &str) -> Option<Value> {
    stream.set_read_timeout(Some(PATIENCE)).ok()?;
    let mut lines = BufReader::new(stream).lines();
    if lines.next()?.ok()? != known {
        return None;
    }
    serde_json::from_str(&lines.next()?.ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::mpsc;

    #[test]
    fn a_command_waits_until_it_may_run() {
        let (sender, steps) = mpsc::channel();
        let relay = Relay::new(move |step, held| sender.send((step, held)).unwrap()).unwrap();
        let (_, place) = relay.place();
        let (done, over) = mpsc::channel();
        let asks = {
            let place = place.clone();
            thread::spawn(move || {
                wait(&json!({ "a": "b\nc" }).to_string(), &place).unwrap();
                done.send(()).unwrap();
            })
        };
        let (step, held) = steps.recv_timeout(PATIENCE).unwrap();
        assert_eq!(step["a"], "b\nc");
        assert!(over.recv_timeout(Duration::from_millis(100)).is_err());
        drop(held);
        over.recv_timeout(PATIENCE).unwrap();
        asks.join().unwrap();

        // Others get nowhere, and without an answer it does not wait.
        let (port, _) = place.split_once(':').unwrap();
        wait("{}", &format!("{port}:wrong"));
        assert!(steps.recv_timeout(Duration::from_millis(100)).is_err());
        assert_eq!(wait("{}", ""), None);
        drop(relay);
    }
}
