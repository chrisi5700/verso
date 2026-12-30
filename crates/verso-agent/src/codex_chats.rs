//! The conversations that Codex keeps, including those held in a terminal. It
//! is asked for them, as how it keeps them is its own business.

use crate::claude::{is_label, notice_in, text};
use crate::claude_chats::{MAX_ITEMS, MAX_TITLE, recall_notice};
use crate::letters::Letter;
use crate::{Agent, Chat, Conversation, Item, codex};
use serde_json::{Value, json};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, SystemTime};
use verso_core::background_command;

/// Reading a long conversation takes a while.
const PATIENCE: Duration = Duration::from_secs(20);
const MOST: u32 = 200;

/// Starts Codex only to answer one question.
fn ask(command: &str, root: &Path, method: &str, params: Value) -> io::Result<Value> {
    let mut child = background_command(command)
        .args(codex::arguments(None))
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut input = child.stdin.take().expect("stdin was requested");
    let output = child.stdout.take().expect("stdout was requested");
    let (sender, answers) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(output).lines().map_while(Result::ok) {
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            // Fails once nobody waits for more.
            if message["method"].is_null() && sender.send(message).is_err() {
                return;
            }
        }
    });
    let mut talk = || {
        let next = || answers.recv_timeout(PATIENCE).map_err(io::Error::other);
        writeln!(input, "{}", codex::hello(1))?;
        input.flush()?;
        next()?;
        let question = json!({ "id": 2, "method": method, "params": params });
        writeln!(input, "{}\n{question}", codex::ready())?;
        input.flush()?;
        let mut answer = next()?;
        match answer["error"]["message"].as_str() {
            Some(error) => Err(io::Error::other(error.to_owned())),
            None => Ok(answer["result"].take()),
        }
    };
    let answer = talk();
    // Fails if it has already ended.
    let _ = child.kill();
    let _ = child.wait();
    answer
}

/// Earlier conversations about the project in this folder, latest first.
pub fn chats(command: &str, root: &Path) -> Vec<Chat> {
    let params = json!({ "cwd": root, "limit": MOST });
    // Without Codex there are none.
    let found = ask(command, root, "thread/list", params).unwrap_or_default();
    let found = found["data"].as_array().into_iter().flatten();
    found.filter_map(chat).collect()
}

fn chat(thread: &Value) -> Option<Chat> {
    let began = text(&thread["preview"]);
    let began = Letter::open(&began).map_or(began, |letter| letter.text);
    let title = thread["name"].as_str().unwrap_or(&began);
    let title = title.trim().lines().next()?;
    let changed = Duration::from_secs(thread["updatedAt"].as_u64()?);
    Some(Chat {
        agent: Agent::Codex,
        id: thread["id"].as_str()?.to_owned(),
        title: title.chars().take(MAX_TITLE).collect(),
        branch: text(&thread["gitInfo"]["branch"]),
        changed: SystemTime::UNIX_EPOCH + changed,
        // Only noticed when going on with it.
        open: false,
        fork: thread["forkedFromId"].is_string(),
        file: PathBuf::new(),
    })
}

pub fn open_chat(chat: &Chat, command: &str, root: &Path) -> io::Result<Conversation> {
    let params = json!({ "threadId": chat.id, "includeTurns": true });
    let found = ask(command, root, "thread/read", params)?;
    Ok(recalled(chat, &found["thread"], root))
}

fn recalled(chat: &Chat, thread: &Value, root: &Path) -> Conversation {
    let mut talk = Conversation::default();
    talk.agent = Agent::Codex;
    let turns = thread["turns"].as_array().into_iter().flatten();
    for turn in turns {
        let began = turn["startedAt"].as_u64();
        for item in turn["items"].as_array().into_iter().flatten() {
            if item["type"] == "userMessage" {
                talk.recall_at(began);
                said(&mut talk, item);
            }
            // Only the turn has a time, and this may be much later.
            talk.recall_at(None);
            for event in codex::recalled(item, root) {
                talk.apply(event);
            }
        }
    }
    talk.shorten(MAX_ITEMS);
    talk.model = text(&thread["model"]);
    talk.effort = text(&thread["reasoningEffort"]);
    talk.session = Some(chat.id.clone());
    talk.title = Some(chat.title.clone());
    talk.restored()
}

/// Notes what the user or another agent wrote.
fn said(talk: &mut Conversation, item: &Value) {
    let parts = item["content"].as_array().into_iter().flatten();
    let mut texts = Vec::new();
    for part in parts.filter_map(|part| part["text"].as_str()) {
        match notice_in(part) {
            Some(notice) => recall_notice(talk, notice),
            None if is_label(part) => {}
            None => texts.push(part),
        }
    }
    let text = texts.join("\n");
    if text.trim().is_empty() {
        return;
    }
    talk.recall(match Letter::open(&text) {
        Some(letter) => Item::From(letter),
        None => Item::User(text),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn earlier_chats_are_read() {
        let part = |text: &str| json!({ "type": "text", "text": text, "text_elements": [] });
        let notice = crate::claude::notice_text(&crate::Notice::Branch("feat".into()));
        let thread = json!({
            "id": "t", "preview": "Look\nat it", "name": null, "updatedAt": 5,
            "forkedFromId": null, "gitInfo": { "branch": "main" }, "model": "gpt",
            "turns": [{ "items": [
                { "type": "userMessage", "id": "1", "content": [
                    part("Look at [Pasted Image #2]"), part("[Pasted Image #2]:"),
                    { "type": "localImage", "path": "/x.png" }, part(&notice),
                ]},
                { "type": "commandExecution", "id": "2", "status": "completed", "exitCode": 0,
                  "command": "/usr/bin/zsh -lc 'ls'", "commandActions": [],
                  "aggregatedOutput": "a\n" },
                { "type": "agentMessage", "id": "3", "text": "Fine" },
            ]}],
        });
        let chat = chat(&thread).unwrap();
        assert_eq!((&chat.title[..], &chat.branch[..]), ("Look", "main"));
        let talk = recalled(&chat, &thread, Path::new("/"));
        assert!(!talk.is_working());
        assert_eq!(talk.session.as_deref(), Some("t"));
        let [
            Item::Note(_),
            Item::User(text),
            Item::Tool(tool),
            Item::Agent(_),
        ] = talk.items()
        else {
            panic!("{:?}", talk.items());
        };
        assert_eq!(text, "Look at [Pasted Image #2]");
        assert_eq!((&tool.summary[..], &tool.output[..]), ("ls", "a\n"));
    }

    #[test]
    fn without_codex_there_are_no_chats() {
        assert!(chats("no-such-agent", Path::new(".")).is_empty());
    }
}
