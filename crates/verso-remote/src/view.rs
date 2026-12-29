//! What the phone gets to see, as JSON.

use crate::text::Text;
use crate::{Look, Open};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use verso_agent::{Ask, Item, Tool, ToolState};

/// More of a step would take long to load on the way.
const MOST_LETTERS: usize = 20_000;

pub fn hash(value: &Value) -> String {
    let mut hasher = DefaultHasher::new();
    value.to_string().hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn step_state(state: ToolState) -> &'static str {
    match state {
        ToolState::Running => "running",
        ToolState::Done => "done",
        ToolState::Failed => "failed",
        ToolState::Stopped => "stopped",
    }
}

fn item(item: &Item, words: &Text) -> Value {
    match item {
        Item::User(text) => json!({ "kind": "user", "text": text }),
        Item::From(letter) => json!({
            "kind": "from", "name": letter.from.name, "html": words.html(&letter.text),
        }),
        Item::Agent(text) => json!({ "kind": "agent", "html": words.html(text) }),
        Item::Tool(tool) => json!({
            "kind": "step", "name": tool.name, "text": tool.summary,
            "state": step_state(tool.state),
        }),
        Item::Note(text) => json!({ "kind": "note", "text": text }),
        Item::Error(text) => json!({ "kind": "error", "text": text }),
    }
}

/// What a step did, which only loads when the reader wants to see it.
pub fn step(tool: &Tool) -> Value {
    json!({ "detail": shorten(&tool.detail), "output": shorten(&tool.output) })
}

fn shorten(text: &str) -> String {
    match text.char_indices().nth(MOST_LETTERS) {
        Some((end, _)) => format!("{}\n\u{2026}", &text[..end]),
        None => text.into(),
    }
}

fn ask(ask: &Ask, words: &Text) -> Value {
    let questions = ask.questions.iter().map(|question| {
        json!({
            "text": question.text, "options": question.options, "several": question.several,
        })
    });
    let plan = ask.is_plan().then(|| words.html(&ask.detail));
    json!({
        "id": ask.id, "title": ask.title(), "questions": questions.collect::<Vec<_>>(),
        "detail": match ask.questions.is_empty() && plan.is_none() {
            true => shorten(&ask.detail),
            false => String::new(),
        },
        "plan": plan,
    })
}

fn open(open: &Open, words: &Text) -> Value {
    let items = open.items.iter().map(|of| {
        let item = item(of, words);
        json!({ "hash": hash(&item), "item": item })
    });
    let queue = open.queue.iter().map(|queued| {
        let from = queued.from.as_ref().map(|from| &from.name);
        json!({ "id": queued.id, "text": queued.text, "from": from, "held": queued.held })
    });
    json!({
        "first": open.total - open.items.len(),
        "items": items.collect::<Vec<_>>(),
        "queue": queue.collect::<Vec<_>>(),
        "paused": open.paused,
        "ask": open.ask.as_ref().map(|of| ask(of, words)),
    })
}

pub fn look(look: &Look, words: &Text) -> Value {
    let chats = look.chats.iter().map(|line| {
        json!({
            "chat": line.address, "title": line.title, "place": line.place,
            "agent": line.agent.name(), "state": line.state, "works": line.works,
            "asks": line.asks,
        })
    });
    json!({
        "chats": chats.collect::<Vec<_>>(),
        "open": look.open.as_ref().map(|of| open(of, words)),
    })
}

/// Leaves out the items that the phone has already.
pub fn without(view: &mut Value, have: &HashSet<String>) {
    // Asking with [] would put in what is missing.
    let items = view.pointer_mut("/open/items");
    let Some(items) = items.and_then(Value::as_array_mut) else {
        return;
    };
    for item in items {
        if item["hash"]
            .as_str()
            .is_some_and(|hash| have.contains(hash))
        {
            item["item"] = Value::Null;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::tests::text as words;

    #[test]
    fn items_that_the_phone_has_are_not_sent_again() {
        let look = |text: &str| {
            let items = vec![Item::User("a".into()), Item::Agent(text.into())];
            let open = Some(Open {
                total: 5,
                items,
                ..Open::default()
            });
            super::look(
                &Look {
                    chats: Vec::new(),
                    open,
                },
                &words(),
            )
        };
        let first = look("b");
        assert_eq!(first["open"]["first"], 3);
        let hashes = first["open"]["items"].as_array().unwrap().iter();
        let hashes = hashes.map(|item| item["hash"].as_str().unwrap().to_owned());
        let mut next = look("b c");
        assert_ne!(hash(&first), hash(&next));
        without(&mut next, &hashes.collect());
        assert!(next["open"]["items"][0]["item"].is_null());
        assert_eq!(next["open"]["items"][1]["item"]["html"], "<p>b c</p>");
    }

    #[test]
    fn no_chat_stays_none() {
        let mut view = look(&Look::default(), &words());
        without(&mut view, &HashSet::new());
        assert_eq!(view, json!({ "chats": [], "open": null }));
    }

    #[test]
    fn long_steps_are_cut_between_letters() {
        let tool = Tool {
            output: "\u{e4}".repeat(MOST_LETTERS + 1),
            ..Tool::default()
        };
        let output = step(&tool)["output"].as_str().unwrap().chars().count();
        assert_eq!(output, MOST_LETTERS + 2);
    }
}
