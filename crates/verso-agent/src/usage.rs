//! How many tokens each request to a model took, from what Claude Code and Codex
//! keep about conversations. That includes those held in a terminal.
//!
//! None of it is documented, so whatever looks unfamiliar is passed over.

use crate::{Agent, claude_chats};
use memchr::memmem::Finder;
use serde::Deserialize;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

/// There can be a gigabyte to read.
const THREADS: usize = 4;

/// Each token is in only one of these.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tokens {
    /// Read without the cache.
    pub input: u64,
    pub cache_read: u64,
    /// Kept in the cache for minutes.
    pub cache_write: u64,
    /// Kept in the cache for an hour, which costs more.
    pub cache_write_long: u64,
    pub output: u64,
}

impl Tokens {
    /// How long the request was.
    pub fn prompt(&self) -> u64 {
        self.input + self.cache_read + self.cache_write + self.cache_write_long
    }

    pub fn all(&self) -> u64 {
        self.prompt() + self.output
    }
}

impl std::ops::AddAssign for Tokens {
    fn add_assign(&mut self, other: Self) {
        self.input += other.input;
        self.cache_read += other.cache_read;
        self.cache_write += other.cache_write;
        self.cache_write_long += other.cache_write_long;
        self.output += other.output;
    }
}

/// One request to a model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub agent: Agent,
    pub model: String,
    /// Whether it was answered faster for a higher price.
    pub fast: bool,
    pub time: SystemTime,
    pub tokens: Tokens,
}

/// All requests that are still known, in no order. This reads many files, so it
/// belongs on another thread.
pub fn requests() -> Vec<Request> {
    let claude = claude_chats::home().map(|home| vec![home.join("projects")]);
    let codex = codex_home().map(|home| ["sessions", "archived_sessions"].map(|d| home.join(d)));
    requests_in(
        &claude.unwrap_or_default(),
        &codex.map(Vec::from).unwrap_or_default(),
    )
}

fn codex_home() -> Option<PathBuf> {
    match std::env::var_os("CODEX_HOME") {
        Some(home) if !home.is_empty() => Some(home.into()),
        _ => Some(std::env::home_dir()?.join(".codex")),
    }
}

/// Requests by what names them, if anything does.
type Found = Vec<(Option<String>, Request)>;

fn requests_in(claude: &[PathBuf], codex: &[PathBuf]) -> Vec<Request> {
    let mut files = Vec::new();
    for (agent, folders) in [(Agent::Claude, claude), (Agent::Codex, codex)] {
        for folder in folders {
            find_files(folder, &mut |file, length| {
                files.push((length, agent, file))
            });
        }
    }
    // A long one at the end would keep a single thread busy.
    files.sort_by_key(|(length, ..)| std::cmp::Reverse(*length));
    let next = AtomicUsize::new(0);
    let work = || {
        let mut found = Found::new();
        while let Some((_, agent, file)) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
            // One that cannot be read may just have been deleted.
            let _ = match agent {
                Agent::Claude => read_claude(file, &mut found),
                Agent::Codex => read_codex(file, &mut found),
            };
        }
        found
    };
    let found: Vec<Found> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..THREADS).map(|_| scope.spawn(work)).collect();
        let done = threads.into_iter().map(|thread| thread.join());
        done.map(|found| found.expect("reading does not panic"))
            .collect()
    });
    let mut named: HashMap<String, Request> = HashMap::new();
    let mut requests = Vec::new();
    for (name, request) in found.into_iter().flatten() {
        let Some(name) = name else {
            requests.push(request);
            continue;
        };
        // Every part of an answer repeats the request, and so does every copy of
        // a chat. Some were noted before their tokens had been counted.
        match named.get_mut(&name) {
            Some(known) if known.tokens.all() >= request.tokens.all() => {}
            Some(known) => *known = request,
            None => drop(named.insert(name, request)),
        }
    }
    requests.extend(named.into_values());
    requests.retain(|request| request.tokens.all() > 0);
    requests
}

fn find_files(folder: &Path, found: &mut impl FnMut(PathBuf, u64)) {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    for entry in entries {
        let path = entry.path();
        let Ok(data) = entry.metadata() else {
            continue;
        };
        // Links are not followed, so this ends.
        if data.is_dir() {
            find_files(&path, found);
        } else if data.is_file() && path.extension().is_some_and(|end| end == "jsonl") {
            found(path, data.len());
        }
    }
}

/// Calls back with every line that contains one of the texts.
fn lines_with(file: &Path, texts: &[&str], mut read: impl FnMut(&[u8])) -> std::io::Result<()> {
    let finders: Vec<_> = texts.iter().map(|text| Finder::new(*text)).collect();
    let mut file = BufReader::with_capacity(256 * 1024, File::open(file)?);
    let mut line = Vec::new();
    while file.read_until(b'\n', &mut line)? > 0 {
        if finders.iter().any(|finder| finder.find(&line).is_some()) {
            read(&line);
        }
        line.clear();
    }
    Ok(())
}

#[derive(Deserialize)]
struct ClaudeRecord<'a> {
    #[serde(borrow, rename = "type")]
    kind: Cow<'a, str>,
    #[serde(borrow)]
    timestamp: Cow<'a, str>,
    message: ClaudeMessage,
}

#[derive(Deserialize)]
struct ClaudeMessage {
    id: String,
    model: String,
    usage: ClaudeUsage,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ClaudeUsage {
    input_tokens: u64,
    output_tokens: u64,
    cache_read_input_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
    cache_creation: Option<ClaudeCache>,
    speed: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ClaudeCache {
    ephemeral_1h_input_tokens: u64,
}

fn read_claude(file: &Path, found: &mut Found) -> std::io::Result<()> {
    lines_with(file, &["\"usage\""], |line| {
        let Ok(record) = serde_json::from_slice::<ClaudeRecord>(line) else {
            return;
        };
        let ClaudeMessage { id, model, usage } = record.message;
        // Some answers are written by Claude Code itself.
        if record.kind != "assistant" || model.starts_with('<') {
            return;
        }
        let Some(time) = time(&record.timestamp) else {
            return;
        };
        let written = usage.cache_creation_input_tokens.unwrap_or_default();
        let long = usage.cache_creation.unwrap_or_default();
        let long = long.ephemeral_1h_input_tokens.min(written);
        let request = Request {
            agent: Agent::Claude,
            model,
            fast: usage.speed.as_deref() == Some("fast"),
            time,
            tokens: Tokens {
                input: usage.input_tokens,
                cache_read: usage.cache_read_input_tokens.unwrap_or_default(),
                cache_write: written - long,
                cache_write_long: long,
                output: usage.output_tokens,
            },
        };
        found.push((Some(id), request));
    })
}

fn read_codex(file: &Path, found: &mut Found) -> std::io::Result<()> {
    let texts = [
        "\"turn_context\"",
        "\"token_usage_record\"",
        "\"token_count\"",
    ];
    let mut model = String::from("unknown");
    // Newer versions note every request. Older ones only told the window about
    // it, sometimes twice, and newer ones still do that too.
    let mut has_records = false;
    let mut last_total = Value::Null;
    lines_with(file, &texts, |line| {
        let Ok(mut record) = serde_json::from_slice::<Value>(line) else {
            return;
        };
        let mut payload = record["payload"].take();
        let (name, usage) = match record["type"].as_str() {
            Some("turn_context") => {
                if let Some(name) = payload["model"].as_str() {
                    name.clone_into(&mut model);
                }
                return;
            }
            Some("token_usage_record") => {
                has_records = true;
                let name = payload["response_id"].as_str().map(String::from);
                (name, payload["usage"].take())
            }
            Some("event_msg") if payload["type"] == "token_count" && !has_records => {
                let total = payload["info"]["total_token_usage"].take();
                if total == last_total {
                    return;
                }
                last_total = total;
                (None, payload["info"]["last_token_usage"].take())
            }
            _ => return,
        };
        let Some(time) = record["timestamp"].as_str().and_then(time) else {
            return;
        };
        let count = |name: &str| usage[name].as_u64().unwrap_or_default();
        let (cache_read, cache_write) = (
            count("cached_input_tokens"),
            count("cache_write_input_tokens"),
        );
        let request = Request {
            agent: Agent::Codex,
            model: model.clone(),
            fast: false,
            time,
            tokens: Tokens {
                // Here the input is all of it.
                input: count("input_tokens").saturating_sub(cache_read + cache_write),
                cache_read,
                cache_write,
                cache_write_long: 0,
                output: count("output_tokens"),
            },
        };
        found.push((name, request));
    })
}

/// Reads a time such as `2026-12-27T17:56:14.737Z`, to the second.
fn time(text: &str) -> Option<SystemTime> {
    let part = |range: std::ops::Range<usize>| text.get(range)?.parse::<u64>().ok();
    let (year, month, day) = (part(0..4)?, part(5..7)?, part(8..10)?);
    let (hour, minute, second) = (part(11..13)?, part(14..16)?, part(17..19)?);
    if year < 1970 || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // Years that begin in March have the leap day at their end.
    let (year, month) = match month {
        1 | 2 => (year - 1, month + 9),
        _ => (year, month - 3),
    };
    let leap_days = year / 4 - year / 100 + year / 400;
    let days = year * 365 + leap_days + (month * 153 + 2) / 5 + day - 1;
    // From March of the year 0 to 1970.
    let days = days.checked_sub(719_468)?;
    let seconds = days * 86_400 + hour * 3600 + minute * 60 + second;
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(seconds))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn write(file: &Path, records: &[Value]) {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let lines: String = records.iter().map(|record| format!("{record}\n")).collect();
        // The last record is still being written.
        std::fs::write(file, lines + "{\"usage\"").unwrap();
    }

    #[test]
    fn times_are_read() {
        let seconds = |text| {
            let time = time(text)?.duration_since(SystemTime::UNIX_EPOCH);
            Some(time.unwrap().as_secs())
        };
        assert_eq!(seconds("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(seconds("2000-02-29T12:00:01.5Z"), Some(951_825_601));
        assert_eq!(seconds("2026-12-27T17:56:14.737Z"), Some(1_798_394_174));
        assert_eq!(seconds("yesterday"), None);
    }

    #[test]
    fn each_request_to_claude_counts_once() {
        let home = tempfile::tempdir().unwrap();
        let answer = |id: &str, model: &str, output: u64| {
            json!({
                "type": "assistant", "timestamp": "2026-12-27T17:56:14.737Z",
                "message": { "id": id, "model": model, "content": [], "usage": {
                    "input_tokens": if output == 0 { 0 } else { 2 }, "output_tokens": output,
                    "cache_read_input_tokens": 0, "cache_creation_input_tokens": output,
                    "cache_creation": { "ephemeral_1h_input_tokens": output / 2 },
                    "speed": if id == "b" { "fast" } else { "standard" },
                }},
            })
        };
        let said = json!({ "type": "user", "message": { "content": "\"usage\"" } });
        let first = [
            said,
            answer("a", "m", 0),
            answer("a", "m", 10),
            answer("a", "m", 10),
            answer("x", "<synthetic>", 5),
        ];
        write(&home.path().join("p/one.jsonl"), &first);
        // A copy of the chat, in which a subagent went on.
        let copy = [answer("a", "m", 10), answer("b", "m", 4)];
        write(&home.path().join("p/one/subagents/two.jsonl"), &copy);
        let mut found = requests_in(&[home.path().to_owned()], &[]);
        found.sort_by_key(|request| request.tokens.output);
        let tokens = Tokens {
            input: 2,
            cache_read: 0,
            cache_write: 5,
            cache_write_long: 5,
            output: 10,
        };
        assert_eq!(found.len(), 2);
        assert!(found[0].fast && !found[1].fast);
        assert_eq!((&found[1].model[..], found[1].tokens), ("m", tokens));
    }

    #[test]
    fn requests_to_codex_are_read_from_old_and_new_versions() {
        let home = tempfile::tempdir().unwrap();
        let record = |kind: &str, payload: Value| json!({ "timestamp": "2026-12-27T17:56:14Z", "type": kind, "payload": payload });
        let model = |name: &str| record("turn_context", json!({ "model": name }));
        let usage = |input: u64| {
            json!({ "input_tokens": input, "cached_input_tokens": 60,
                "cache_write_input_tokens": 0, "output_tokens": 7 })
        };
        let told = |input: u64, total: u64| {
            let info =
                json!({ "last_token_usage": usage(input), "total_token_usage": usage(total) });
            record("event_msg", json!({ "type": "token_count", "info": info }))
        };
        let noted = |id: &str, input: u64| {
            let payload = json!({ "response_id": id, "usage": usage(input) });
            record("token_usage_record", payload)
        };
        let nothing = record("event_msg", json!({ "type": "token_count", "info": null }));
        let old = [
            nothing,
            model("old"),
            told(100, 100),
            told(100, 100),
            told(100, 200),
        ];
        write(&home.path().join("2026/old.jsonl"), &old);
        let new = [model("new"), noted("r", 160), told(160, 160)];
        write(&home.path().join("2026/new.jsonl"), &new);
        write(&home.path().join("2026/fork.jsonl"), &new);
        let mut found = requests_in(&[], &[home.path().to_owned()]);
        found.sort_by_key(|request| request.tokens.input);
        let found: Vec<_> = found
            .iter()
            .map(|r| (&r.model[..], r.tokens.input, r.tokens.all()))
            .collect();
        assert_eq!(
            found,
            [("old", 40, 107), ("old", 40, 107), ("new", 100, 167)]
        );
    }
}
