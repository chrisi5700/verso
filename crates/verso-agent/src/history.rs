//! What Verso itself remembers about the requests to models, whichever program
//! made them. The programs delete their chats after a while.
//!
//! It is one file with a record per line, to which lines are only ever added.
//! It holds numbers and names of models, but nothing that was said.

use crate::Agent;
use crate::usage::{Found, Request, Tokens, read_since};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Some file systems are not exact about when a file was changed.
const MARGIN: Duration = Duration::from_secs(60);
/// Goes up when more is noted about each request, so that it is looked up for
/// those that are known already.
const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Line {
    Request(Record),
    /// Everything that was written down before this time has been read.
    Read {
        read_until: u64,
        #[serde(default)]
        version: u32,
    },
}

#[derive(Serialize, Deserialize)]
struct Record {
    id: String,
    /// In seconds since 1970.
    time: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent: Option<Agent>,
    maker: String,
    model: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    fast: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project: Option<String>,
    #[serde(flatten)]
    tokens: Tokens,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cost: Option<f64>,
}

impl Record {
    fn new(id: String, request: &Request) -> Self {
        let project = request.project.as_ref();
        Self {
            id,
            time: seconds(request.time),
            agent: request.agent,
            maker: request.maker.clone(),
            model: request.model.clone(),
            fast: request.fast,
            project: project.map(|folder| folder.to_string_lossy().into_owned()),
            tokens: request.tokens,
            cost: request.cost,
        }
    }

    fn request(self) -> Option<(String, Request)> {
        let request = Request {
            agent: self.agent,
            maker: self.maker,
            model: self.model,
            fast: self.fast,
            time: UNIX_EPOCH.checked_add(Duration::from_secs(self.time))?,
            project: self.project.map(PathBuf::from),
            tokens: self.tokens,
            cost: self.cost,
        };
        Some((self.id, request))
    }
}

fn seconds(time: SystemTime) -> u64 {
    let since = time.duration_since(UNIX_EPOCH);
    since.map_or(0, |since| since.as_secs())
}

/// All requests that are known, in no order, and why they could not be saved if
/// so. New ones are added to the file. Without one, only what the programs still
/// keep is known. This can read many files, so it belongs on another thread.
pub fn requests(history: Option<&Path>) -> (Vec<Request>, Option<io::Error>) {
    let (found, error) = match history.map(|file| update(file, read_since)) {
        Some(Ok(found)) => (found, None),
        Some(Err(error)) => (read_since(None), Some(error)),
        None => (read_since(None), None),
    };
    (found.into_values().collect(), error)
}

/// Adds a request that Verso made itself.
pub fn note(history: &Path, id: String, request: &Request) -> io::Result<()> {
    // The line before it may have been cut off.
    let mut line = vec![b'\n'];
    serde_json::to_writer(&mut line, &Line::Request(Record::new(id, request)))?;
    line.push(b'\n');
    open(history)?.write_all(&line)
}

/// Opens the file for one Verso at a time, as several can run at once. It is
/// free again when it is closed.
fn open(path: &Path) -> io::Result<File> {
    if let Some(directory) = path.parent() {
        std::fs::create_dir_all(directory)?;
    }
    let mut options = File::options();
    let file = options.read(true).append(true).create(true).open(path)?;
    file.lock()?;
    Ok(file)
}

fn update(path: &Path, read: impl FnOnce(Option<SystemTime>) -> Found) -> io::Result<Found> {
    let mut file = open(path)?;
    let mut text = Vec::new();
    file.read_to_end(&mut text)?;
    let mut known = Found::new();
    let mut read_until = None;
    // A line that was cut off or is from a later version is passed over.
    let lines = text.split(|byte| *byte == b'\n');
    for line in lines.filter_map(|line| serde_json::from_slice(line).ok()) {
        match line {
            Line::Read {
                read_until: until,
                version,
            } => read_until = (version == VERSION).then_some(until),
            Line::Request(record) => {
                // A later line has the final count.
                known.extend(record.request());
            }
        }
    }

    let now = SystemTime::now();
    let since = read_until.and_then(|until| UNIX_EPOCH.checked_add(Duration::from_secs(until)));
    let mut new = Vec::new();
    if text.last().is_some_and(|byte| *byte != b'\n') {
        new.push(b'\n');
    }
    let mut add = |line: &Line| -> io::Result<()> {
        serde_json::to_writer(&mut new, line)?;
        new.push(b'\n');
        Ok(())
    };
    for (id, request) in read(since) {
        if let Some(known) = known.get(&id) {
            let more = request.tokens.all() > known.tokens.all();
            let placed = known.project.is_none() && request.project.is_some();
            if !more && !placed {
                continue;
            }
        }
        add(&Line::Request(Record::new(id.clone(), &request)))?;
        known.insert(id, request);
    }
    // It comes last, so that a write that fails halfway is made up for.
    add(&Line::Read {
        read_until: seconds(now.checked_sub(MARGIN).unwrap_or(now)),
        version: VERSION,
    })?;
    file.write_all(&new)?;
    Ok(known)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn request(output: u64) -> Request {
        Request {
            agent: Some(Agent::Claude),
            project: None,
            cost: None,
            maker: "anthropic".into(),
            model: "m".into(),
            fast: output == 7,
            time: UNIX_EPOCH + Duration::from_secs(5),
            tokens: Tokens {
                output,
                ..Tokens::default()
            },
        }
    }

    fn found(requests: &[(&str, u64)]) -> Found {
        let requests = requests.iter();
        let requests = requests.map(|(id, output)| (id.to_string(), request(*output)));
        requests.collect::<HashMap<_, _>>()
    }

    #[test]
    fn requests_outlive_the_chats_they_were_made_in() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("verso").join("usage.jsonl");
        let first = update(&file, |since| {
            assert_eq!(since, None);
            found(&[("a", 1), ("b", 7)])
        });
        assert_eq!(first.unwrap(), found(&[("a", 1), ("b", 7)]));

        // Verso was ended while it wrote.
        let mut text = std::fs::read(&file).unwrap();
        text.extend(b"{\"id\":\"c\",");
        std::fs::write(&file, &text).unwrap();
        let second = update(&file, |since| {
            let ago = SystemTime::now().duration_since(since.unwrap()).unwrap();
            assert!(ago >= MARGIN && ago < MARGIN * 2);
            // One had not been counted to its end, and one was seen again.
            found(&[("a", 3), ("b", 7), ("d", 4)])
        });
        let all = found(&[("a", 3), ("b", 7), ("d", 4)]);
        assert_eq!(second.unwrap(), all);
        assert_eq!(update(&file, |_| Found::new()).unwrap(), all);
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(text.matches("\"b\"").count(), 1);
        assert!(!text.contains("cache_read"));
    }

    #[test]
    fn what_verso_asks_is_noted_and_projects_are_added_to_older_records() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("usage.jsonl");
        // From before projects were noted.
        let old = r#"{"id":"a","time":5,"agent":"Claude","maker":"anthropic","model":"m","output":1}
{"read_until":99}"#;
        std::fs::write(&file, old).unwrap();
        let own = Request {
            agent: None,
            cost: Some(0.25),
            ..request(0)
        };
        note(&file, "own".into(), &own).unwrap();
        let placed = Request {
            project: Some("/p".into()),
            ..request(1)
        };
        let all = Found::from([("a".into(), placed.clone()), ("own".into(), own)]);
        let found = update(&file, |since| {
            assert_eq!(since, None);
            Found::from([("a".into(), placed)])
        });
        assert_eq!(found.unwrap(), all);
        let again = update(&file, |since| {
            assert!(since.is_some());
            Found::new()
        });
        assert_eq!(again.unwrap(), all);
    }
}
