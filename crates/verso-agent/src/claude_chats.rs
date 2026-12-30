//! The conversations that Claude Code keeps, including those held in a
//! terminal.
//!
//! It has a folder for every project with a file for every conversation, one
//! record per line. None of this is documented, so it is only read, and
//! whatever looks unfamiliar is passed over.

use crate::conversation::on_branch;
use crate::letters::Letter;
use crate::{Agent, Conversation, Event, Item, Notice, Side, claude, image_names, usage};
use serde::Deserialize;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use verso_core::background_command;

/// The files can be huge. What a list needs is near both ends.
const END: u64 = 64 * 1024;
pub const MAX_TITLE: usize = 120;
/// Nobody scrolls back further than this.
pub const MAX_ITEMS: usize = 2000;
/// Longer names of folders end in a hash.
const MAX_FOLDER: usize = 200;

/// An earlier conversation about a project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chat {
    pub agent: Agent,
    pub id: String,
    pub title: String,
    pub branch: String,
    pub changed: SystemTime,
    /// Whether some program is running it now.
    pub open: bool,
    /// Whether it began as a copy of another one.
    pub fork: bool,
    /// Where it is kept, if that has to be known.
    pub(crate) file: PathBuf,
}

pub(crate) fn home() -> Option<PathBuf> {
    match std::env::var_os("CLAUDE_CONFIG_DIR") {
        Some(home) if !home.is_empty() => Some(home.into()),
        _ => Some(std::env::home_dir()?.join(".claude")),
    }
}

/// Earlier conversations about the project in this folder, latest first.
pub fn chats(root: &Path) -> Vec<Chat> {
    let Some(home) = home() else {
        return Vec::new();
    };
    let open = running(&home);
    let mut chats: Vec<_> = folders(&home.join("projects"), root)
        .iter()
        .filter_map(|folder| std::fs::read_dir(folder).ok())
        .flatten()
        .filter_map(|file| chat(file.ok()?.path(), &open))
        .collect();
    chats.sort_by_key(|chat| std::cmp::Reverse(chat.changed));
    chats
}

/// Whether some program is running this conversation.
pub(crate) fn is_open(id: &str) -> bool {
    home().is_some_and(|home| running(&home).contains(id))
}

fn folders(projects: &Path, root: &Path) -> Vec<PathBuf> {
    let root = root.to_string_lossy();
    let mut name = String::new();
    for c in root.chars() {
        match c.is_ascii_alphanumeric() {
            true => name.push(c),
            false => (0..c.len_utf16()).for_each(|_| name.push('-')),
        }
    }
    if name.len() <= MAX_FOLDER {
        return vec![projects.join(name)];
    }
    let entries = std::fs::read_dir(projects).into_iter().flatten().flatten();
    let same = entries.filter(|entry| {
        let entry = entry.file_name();
        entry.to_string_lossy().starts_with(&name[..MAX_FOLDER])
    });
    same.map(|entry| entry.path()).collect()
}

/// The conversations of programs that are running.
fn running(home: &Path) -> HashSet<String> {
    let files = std::fs::read_dir(home.join("sessions"));
    let files = files.into_iter().flatten().flatten();
    let running = files.filter_map(|file| {
        let session: Value = serde_json::from_slice(&std::fs::read(file.path()).ok()?).ok()?;
        // Programs that crashed leave their file behind.
        let alive = is_running(session["pid"].as_u64()?);
        alive.then(|| session["sessionId"].as_str().map(String::from))?
    });
    running.collect()
}

fn is_running(process: u64) -> bool {
    if cfg!(target_os = "linux") {
        return Path::new("/proc").join(process.to_string()).exists();
    }
    if cfg!(windows) {
        let filter = format!("PID eq {process}");
        let list = background_command("tasklist")
            .args(["/NH", "/FI", &filter])
            .output();
        // Not knowing leads to a copy, which does no harm.
        return list.map_or(true, |list| {
            let list = String::from_utf8_lossy(&list.stdout).into_owned();
            list.split_whitespace()
                .any(|word| word == process.to_string())
        });
    }
    let asked = background_command("kill")
        .args(["-0", &process.to_string()])
        .output();
    asked.map_or(true, |asked| asked.status.success())
}

fn chat(file: PathBuf, open: &HashSet<String>) -> Option<Chat> {
    if file.extension()? != "jsonl" {
        return None;
    }
    let id = file.file_stem()?.to_str()?.to_owned();
    let mut content = File::open(&file).ok()?;
    let data = content.metadata().ok()?;
    let mut start = Vec::new();
    (&mut content).take(END).read_to_end(&mut start).ok()?;
    let mut end = Vec::new();
    let from = data.len().saturating_sub(END).max(start.len() as u64);
    content.seek(SeekFrom::Start(from)).ok()?;
    content.read_to_end(&mut end).ok()?;

    let (mut first, mut title, mut own_title) = (None, None, None);
    let mut branch = String::new();
    let (mut fork, mut asked) = (false, None);
    // Records cut in two cannot be read and are passed over.
    let lines = start
        .split(|b| *b == b'\n')
        .chain(end.split(|b| *b == b'\n'));
    for record in lines.filter_map(|line| serde_json::from_slice::<Value>(line).ok()) {
        if first.is_none() && record["isSidechain"] != true {
            let text = said(&record);
            first = text.map(|text| Letter::open(&text).map_or(text, |letter| letter.text));
        }
        if let Some(name) = record["gitBranch"].as_str() {
            name.clone_into(&mut branch);
        }
        match record["type"].as_str() {
            Some("derived-from") => {
                // It also names how the chats came about that led to this one.
                let own = |session: &&Value| {
                    session["started"]
                        .as_str()
                        .is_none_or(|started| started == id)
                };
                let sessions = record["sessions"].as_array().into_iter().flatten();
                fork |= sessions.filter(own).any(|session| session["via"] == "fork");
            }
            Some("last-prompt") => asked = record["lastPrompt"].as_str().map(String::from),
            Some("ai-title") => title = record["aiTitle"].as_str().map(String::from),
            Some("custom-title") => {
                own_title = record["customTitle"].as_str().map(String::from);
            }
            _ => {}
        }
    }
    // It begins like the original, and may have its title.
    let asked = asked.filter(|text| fork && !text.trim().is_empty());
    let title = own_title.or(asked).or(title).or(first)?;
    let title = title.trim().lines().next().unwrap_or_default();
    Some(Chat {
        agent: Agent::Claude,
        open: open.contains(&id),
        fork,
        id,
        title: title.chars().take(MAX_TITLE).collect(),
        branch,
        changed: data.modified().ok()?,
        file,
    })
}

/// What the user wrote, if that is what the record is about.
fn said(record: &Value) -> Option<String> {
    if record["type"] != "user" || record["isMeta"] == true || record["isCompactSummary"] == true {
        return None;
    }
    let content = &record["message"]["content"];
    let text = match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => {
            let texts = blocks
                .iter()
                .filter_map(|block| match block["type"].as_str()? {
                    "text" => block["text"].as_str(),
                    "image" => Some("[Image]"),
                    _ => None,
                });
            let texts = texts.filter(|text| !text.starts_with("<system-reminder>"));
            let mut texts: Vec<_> = texts.collect();
            if texts.iter().any(|text| image_names(text).next().is_some()) {
                // The text says where they belong.
                texts.retain(|text| *text != "[Image]" && !claude::is_label(text));
            }
            texts.join("\n")
        }
        _ => return None,
    };
    let part = |name: &str| {
        let (_, rest) = text.split_once(&format!("<{name}>"))?;
        Some(rest.split_once(&format!("</{name}>"))?.0.trim())
    };
    let trimmed = text.trim();
    if trimmed.starts_with("<command-") {
        let line = format!(
            "{} {}",
            part("command-name")?,
            part("command-args").unwrap_or("")
        );
        return Some(line.trim().to_owned());
    }
    if trimmed.starts_with("<bash-input>") {
        return Some(format!("! {}", part("bash-input")?));
    }
    let internal = [
        "<local-command-",
        "<task-notification",
        "<bash-std",
        "<system-reminder>",
    ];
    let internal = internal.iter().any(|start| trimmed.starts_with(start));
    (!internal && !trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// What is needed to see how a record hangs together with the others.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Link<'a> {
    #[serde(borrow, rename = "type")]
    kind: Cow<'a, str>,
    #[serde(borrow)]
    uuid: Option<Cow<'a, str>>,
    #[serde(borrow)]
    parent_uuid: Option<Cow<'a, str>>,
    /// Goes on where a summary cut the conversation.
    #[serde(borrow)]
    logical_parent_uuid: Option<Cow<'a, str>>,
    #[serde(default)]
    is_sidechain: bool,
}

/// Notes what was told together with a message.
pub(crate) fn recall_notice(talk: &mut Conversation, notice: Notice) {
    let note = match notice {
        Notice::Side => {
            talk.side = Some(Side::default());
            "Side chat.".into()
        }
        Notice::Ordinary => {
            talk.side = None;
            "This is an ordinary chat from here on.".into()
        }
        Notice::Branch(name) => on_branch(&name),
    };
    talk.apply(Event::Note(note));
}

/// Reads a whole conversation, so that it can be shown and gone on with.
pub fn open_chat(chat: &Chat, root: &Path) -> io::Result<Conversation> {
    let mut file = BufReader::new(File::open(&chat.file)?);
    let mut parents = HashMap::new();
    let mut records = Vec::new();
    let mut line = Vec::new();
    while file.read_until(b'\n', &mut line)? > 0 {
        // Most of the file is of no interest, so it is not kept.
        if let Ok(link) = serde_json::from_slice::<Link>(&line)
            && let Some(id) = link.uuid
            && !link.is_sidechain
        {
            let parent = link.parent_uuid.or(link.logical_parent_uuid);
            parents.insert(id.to_string(), parent.map(Cow::into_owned));
            if matches!(&*link.kind, "user" | "assistant" | "system")
                && let Ok(record) = serde_json::from_slice::<Value>(&line)
            {
                records.push(record);
            }
        }
        line.clear();
    }
    let mut talk = Conversation::default();
    for record in current(&records, &parents) {
        let time = record["timestamp"].as_str().and_then(usage::time);
        let time = time.and_then(|time| time.duration_since(UNIX_EPOCH).ok());
        talk.recall_at(time.map(|time| time.as_secs()));
        if let Some(notice) = claude::notice(record) {
            recall_notice(&mut talk, notice);
        }
        if let Some(text) = said(record) {
            match text.starts_with("[Request interrupted by user") {
                true => drop(talk.apply(Event::Note("Stopped".into()))),
                false => match Letter::open(&text) {
                    Some(letter) => talk.recall(Item::From(letter)),
                    None => talk.recall(Item::User(text)),
                },
            }
        }
        for event in claude::events(record, root) {
            // Written into a copy of a chat that was at work.
            if event != Event::TextDone("No response requested.".into()) {
                talk.apply(event);
            }
        }
        let model = record["message"]["model"].as_str();
        if let Some(model) = model.filter(|model| !model.starts_with('<')) {
            model.clone_into(&mut talk.model);
        }
    }
    talk.shorten(MAX_ITEMS);
    talk.session = Some(chat.id.clone());
    talk.title = Some(chat.title.clone());
    Ok(talk.restored())
}

/// Leaves out what was said before going back to an earlier message.
fn current<'a>(
    records: &'a [Value],
    parents: &HashMap<String, Option<String>>,
) -> impl Iterator<Item = &'a Value> {
    let spoken = |record: &&Value| record["type"] != "system";
    let last = records.iter().rfind(spoken);
    let mut next = last.and_then(|record| record["uuid"].as_str());
    let mut path = HashSet::new();
    while let Some(id) = next {
        if !path.insert(id) {
            break;
        }
        next = parents.get(id).and_then(Option::as_deref);
    }
    // Steps taken side by side branch off, but belong to the same answer.
    let answers: HashSet<_> = records
        .iter()
        .filter(|record| record["uuid"].as_str().is_some_and(|id| path.contains(id)))
        .filter_map(|record| record["message"]["id"].as_str())
        .collect();
    let mut steps = HashSet::new();
    let mut chosen = HashSet::new();
    for (index, record) in records.iter().enumerate() {
        let on_path = record["uuid"].as_str().is_some_and(|id| path.contains(id));
        let message = &record["message"];
        let same_answer = message["id"]
            .as_str()
            .is_some_and(|id| answers.contains(id));
        let blocks = message["content"].as_array().into_iter().flatten();
        let mut result = false;
        for block in blocks {
            if let (true, Some(id)) = (on_path || same_answer, block["id"].as_str()) {
                steps.insert(id);
            }
            result |= block["tool_use_id"]
                .as_str()
                .is_some_and(|id| steps.contains(id));
        }
        if on_path || same_answer || result {
            chosen.insert(index);
        }
    }
    let records = records.iter().enumerate();
    records.filter_map(move |(index, record)| chosen.contains(&index).then_some(record))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Image;
    use crate::{Item, ToolState};
    use serde_json::json;

    fn record(id: &str, parent: Value, message: Value) -> Value {
        let kind = message["role"].clone();
        json!({
            "type": kind, "uuid": id, "parentUuid": parent, "message": message,
            "gitBranch": "main", "isSidechain": false,
        })
    }

    fn user(id: &str, parent: Value, text: &str) -> Value {
        record(id, parent, json!({ "role": "user", "content": text }))
    }

    fn agent(id: &str, parent: &str, message: &str, block: Value) -> Value {
        let message =
            json!({ "role": "assistant", "id": message, "model": "m", "content": [block] });
        record(id, json!(parent), message)
    }

    fn done(id: &str, parent: &str, step: &str) -> Value {
        let block = json!({ "type": "tool_result", "tool_use_id": step, "content": "ok" });
        record(
            id,
            json!(parent),
            json!({ "role": "user", "content": [block] }),
        )
    }

    #[test]
    fn a_chat_is_listed_and_read_without_what_was_taken_back() {
        let home = tempfile::tempdir().unwrap();
        let root = Path::new("/work/my.app");
        let folder = &folders(home.path(), root)[0];
        assert!(folder.ends_with("-work-my-app"));
        std::fs::create_dir(folder).unwrap();
        let step = |id: &str| json!({ "type": "tool_use", "id": id, "name": "Bash", "input": {} });
        let text = json!({ "type": "text", "text": "answer" });
        let mut command = user(
            "m",
            json!("c"),
            "<command-name>/review</command-name>\n<command-args>high</command-args>",
        );
        command["origin"] = json!({});
        let mut meta = user("n", json!("m"), "internal");
        meta["isMeta"] = json!(true);
        let mut first = user("a", Value::Null, "first\nline");
        first["timestamp"] = json!("2000-02-29T12:00:01.5Z");
        let records = [
            json!({ "type": "ai-title", "aiTitle": "Old title" }),
            first,
            user("x", json!("a"), "taken back"),
            // Two steps side by side: the path goes only through the second.
            agent("b", "a", "answer-1", step("one")),
            agent("c", "b", "answer-1", step("two")),
            done("d", "b", "one"),
            done("e", "c", "two"),
            command,
            meta,
            agent("o", "n", "answer-2", text),
            json!({ "type": "ai-title", "aiTitle": "A title" }),
        ];
        let lines: String = records.iter().map(|record| format!("{record}\n")).collect();
        let file = folder.join("id-1.jsonl");
        // The last record is still being written.
        std::fs::write(&file, lines + "{\"type\":").unwrap();
        let mut chat = chat(file, &HashSet::from(["id-1".into()])).unwrap();
        assert_eq!(
            (&chat.title[..], &chat.branch[..], chat.open),
            ("A title", "main", true)
        );

        let talk = open_chat(&chat, root).unwrap();
        let shown: Vec<_> = talk
            .items()
            .iter()
            .map(|item| match item {
                Item::User(text) | Item::Agent(text) => text.clone(),
                Item::Tool(tool) => {
                    assert_eq!(tool.state, ToolState::Done);
                    tool.id.clone()
                }
                item => panic!("{item:?}"),
            })
            .collect();
        assert_eq!(
            shown,
            ["first\nline", "one", "two", "/review high", "answer"]
        );
        assert_eq!(
            (talk.session.as_deref(), &talk.model[..]),
            (Some("id-1"), "m")
        );
        assert!(!talk.is_working());
        assert_eq!((talk.time(0), talk.time(1)), (Some(951_825_601), None));
        chat.file = folder.join("missing.jsonl");
        assert!(open_chat(&chat, root).is_err());
    }

    #[test]
    fn a_closed_side_chat_is_found_by_its_question_and_only_reads() {
        let directory = tempfile::tempdir().unwrap();
        let mut question = claude::message("Why?", &[], Some(Notice::Side));
        question["uuid"] = json!("c");
        question["parentUuid"] = json!("b");
        let text = json!({ "type": "text", "text": "answer" });
        let records = [
            json!({ "type": "derived-from", "sessions": [
                { "id": "x", "via": "subprocess", "started": "main" },
                { "id": "main", "via": "fork" },
            ]}),
            user("a", Value::Null, "Pick a library"),
            agent("b", "a", "answer-1", text),
            question,
            json!({ "type": "ai-title", "aiTitle": "Libraries" }),
            json!({ "type": "last-prompt", "lastPrompt": "Why?" }),
        ];
        let write = |name: &str, records: &[Value]| {
            let lines: String = records.iter().map(|record| format!("{record}\n")).collect();
            let file = directory.path().join(name);
            std::fs::write(&file, lines).unwrap();
            chat(file, &HashSet::new()).unwrap()
        };
        let side = write("side.jsonl", &records);
        assert_eq!((&side.title[..], side.fork), ("Why?", true));
        let talk = open_chat(&side, Path::new("/")).unwrap();
        assert_eq!(talk.side, Some(Side::default()));
        assert_eq!(talk.items()[2..].len(), 2);

        let main = write("main.jsonl", &records[1..]);
        assert_eq!((&main.title[..], main.fork), ("Libraries", false));
    }

    #[test]
    fn pictures_leave_only_their_names() {
        let image = Image {
            number: 2,
            file: concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml").into(),
        };
        let text = format!("Look at {}", image.name());
        let message = claude::message(&text, &[image], Some(Notice::Side));
        assert_eq!(message["message"]["content"].as_array().unwrap().len(), 4);
        assert_eq!(claude::notice(&message), Some(Notice::Side));
        assert_eq!(said(&message), Some(text));
    }

    #[test]
    fn programs_that_crashed_do_not_count_as_running() {
        let home = tempfile::tempdir().unwrap();
        let sessions = home.path().join("sessions");
        std::fs::create_dir(&sessions).unwrap();
        for (name, process) in [("own", std::process::id()), ("gone", u32::MAX - 1)] {
            let session = json!({ "pid": process, "sessionId": name });
            std::fs::write(
                sessions.join(format!("{process}.json")),
                session.to_string(),
            )
            .unwrap();
        }
        assert_eq!(running(home.path()), HashSet::from(["own".into()]));
    }
}
