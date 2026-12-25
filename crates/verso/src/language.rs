//! Language servers, started the first time something is asked of them.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use verso_lang::{Answer, Cancel, Client, Document, Location, Servers, Symbol};

/// Loading a large project takes minutes, and the reader can cancel.
const LIMIT: Duration = Duration::from_secs(600);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Question {
    Definition,
    References,
    Callers,
}

/// A place to go to, and the function it is in if the server says so.
#[derive(Clone, Debug)]
pub struct Place {
    pub location: Location,
    pub function: Option<String>,
}

/// One project's language servers. Every call here may block for a long time.
pub struct Languages {
    root: PathBuf,
    servers: Servers,
    running: Mutex<HashMap<String, Arc<Running>>>,
    /// What is being waited for, to tell the reader.
    waiting: Mutex<Option<String>>,
}

struct Running {
    client: Client,
    open: Mutex<HashMap<PathBuf, (Document, Arc<String>)>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Languages {
    pub fn new(root: PathBuf, servers: Servers) -> Self {
        Self {
            root,
            servers,
            running: Mutex::default(),
            waiting: Mutex::default(),
        }
    }

    pub fn limit() -> Cancel {
        Cancel::after(LIMIT)
    }

    /// What is keeping an answer, if anything.
    pub fn waiting(&self) -> Option<String> {
        let name = lock(&self.waiting).clone()?;
        let running = lock(&self.running).get(&name).cloned();
        let work = running.and_then(|running| running.client.activity().into_iter().next());
        Some(match work {
            Some(work) => match work.percentage {
                Some(done) => format!("{name}: {} {done}%", work.title),
                None => format!("{name}: {}", work.title),
            },
            None => format!("Waiting for {name}"),
        })
    }

    fn server(&self, name: &str, cancel: &Cancel) -> Result<Arc<Running>, String> {
        let config = self.servers.named(name).ok_or("no such language server")?;
        *lock(&self.waiting) = Some(name.to_owned());
        let running = {
            let mut running = lock(&self.running);
            match running.get(name) {
                Some(running) => running.clone(),
                None => {
                    let client = Client::start(config, &self.root).map_err(|e| e.to_string())?;
                    let started = Arc::new(Running {
                        client,
                        open: Mutex::default(),
                    });
                    running.insert(name.to_owned(), started.clone());
                    started
                }
            }
        };
        let ready = running.client.wait_until_ready(cancel);
        if ready.is_err() && !cancel.is_cancelled() {
            // It has stopped. The next question starts it again.
            lock(&self.running).remove(name);
        }
        ready.map_err(|error| error.to_string())?;
        Ok(running)
    }

    /// Asks about the symbol at a byte of a file whose current text is `text`.
    pub fn ask(
        &self,
        question: Question,
        path: &Path,
        text: Arc<String>,
        at: usize,
        cancel: &Cancel,
    ) -> Result<Answer<Place>, String> {
        let mut servers = self.servers.for_root(&self.root);
        let server = servers
            .find(|server| server.language_of(path).is_some())
            .ok_or("No language server is set up for this file in this project.")?;
        let answer = self.server(&server.name, cancel).and_then(|running| {
            let mut open = lock(&running.open);
            match open.get_mut(path) {
                Some((document, known)) => {
                    if **known != *text {
                        document.replace(text.to_string());
                        *known = text;
                    }
                }
                None => {
                    let opened = running.client.open(path, text.to_string());
                    let opened = opened.map_err(|error| error.to_string())?;
                    open.insert(path.to_owned(), (opened, text));
                }
            }
            let (document, _) = &open[path];
            let places = |answer: Answer<Location>| Answer {
                found: answer.found.into_iter().map(Place::from).collect(),
                skipped: answer.skipped,
            };
            let answer = match question {
                Question::Definition => document.definition(at, cancel).map(places),
                Question::References => document.references(at, cancel).map(places),
                Question::Callers => document.callers(at, cancel).map(|answer| Answer {
                    found: answer
                        .found
                        .into_iter()
                        .flat_map(|caller| {
                            let name = caller.function.name;
                            caller.calls.into_iter().map(move |location| Place {
                                location,
                                function: Some(name.clone()),
                            })
                        })
                        .collect(),
                    skipped: answer.skipped,
                }),
            };
            answer.map_err(|error| error.to_string())
        });
        *lock(&self.waiting) = None;
        answer
    }

    /// Finds symbols by name in every language of the project.
    pub fn symbols(&self, name: &str, cancel: &Cancel) -> Result<Vec<Symbol>, String> {
        let mut found = Vec::new();
        let mut problem = None;
        let mut any = false;
        for server in self.servers.for_root(&self.root) {
            any = true;
            let answer = self.server(&server.name, cancel).and_then(|running| {
                let answer = running.client.symbols(name, cancel);
                answer.map_err(|error| error.to_string())
            });
            match answer {
                Ok(answer) => found.extend(answer.found),
                Err(error) => problem = Some(error),
            }
        }
        *lock(&self.waiting) = None;
        match problem {
            _ if !any => Err("No language server is set up for this project.".into()),
            Some(problem) if found.is_empty() => Err(problem),
            _ => Ok(found),
        }
    }
}

impl From<Location> for Place {
    fn from(location: Location) -> Self {
        Self {
            location,
            function: None,
        }
    }
}
