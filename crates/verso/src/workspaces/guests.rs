//! Who works in this window, for the worlds of Vers.

use super::{What, Workspaces};
use crate::agent::{AgentEvent, AgentPane, News};
use crate::builds;
use gpui::{App, Context, Entity, EntityId, SharedString, Window};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::time::Instant;
use verso_agent::{Agent, Entry, Item, READER, Tool, ToolState, Turn};
use verso_vers::{Doing, Guest, Kind, Live};

/// Somebody in the house, and what there is to know about them.
#[derive(Clone)]
pub(crate) struct Resident {
    pub guest: Guest,
    pub title: SharedString,
    /// The worktree and its branch.
    pub place: SharedString,
    pub doing: SharedString,
    pub since: Option<Instant>,
    pub go: Go,
}

/// What a click leads to.
#[derive(Clone)]
pub(crate) enum Go {
    Chat(PathBuf, EntityId),
    Helper(PathBuf, EntityId, String),
    Output(PathBuf),
}

fn number(of: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    of.hash(&mut hasher);
    hasher.finish()
}

/// What an agent does, from the last things in its chat.
fn doing(items: &[Item], is_writing: bool) -> (Doing, String) {
    let running = items.iter().rev().take(20).find_map(|item| match item {
        Item::Tool(tool) if tool.state == ToolState::Running => Some(tool),
        _ => None,
    });
    if let Some(tool) = running {
        return uses(tool);
    }
    match items.last() {
        Some(Item::Agent(_)) if is_writing => (Doing::Write, "Writes an answer".into()),
        // The provider does not answer.
        Some(Item::Note(note)) if note.contains("Trying again") => (Doing::Rest, note.clone()),
        Some(Item::User(text)) if text.trim() == "/compact" => {
            (Doing::Pack, "Makes its context smaller".into())
        }
        _ => (Doing::Think, "Thinks".into()),
    }
}

fn uses(tool: &Tool) -> (Doing, String) {
    let (doing, what) = match &*tool.name {
        "Read" | "Grep" | "Glob" | "ToolSearch" | "WebSearch" | "WebFetch" | "Skill" => {
            (Doing::Read, "Reads")
        }
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => (Doing::Edit, "Edits"),
        "Agent" | "Task" => (Doing::Watch, "Waits for a subagent"),
        "TodoWrite" | "ExitPlanMode" => (Doing::Think, "Plans"),
        _ => (Doing::Command, "Runs"),
    };
    let about = tool.summary.lines().next().unwrap_or_default().trim();
    let text = match (about, doing) {
        ("", Doing::Command) => format!("{what} {}", tool.name),
        ("", _) => what.to_owned(),
        (about, _) => format!("{what}: {about}"),
    };
    (doing, text)
}

impl Workspaces {
    /// Everybody who is in the house now.
    pub(crate) fn guests(&self, cx: &App) -> (Live, Vec<Resident>) {
        let queue = builds::queue(cx);
        let (entries, beside) = (queue.entries(), queue.beside());
        // Those before it that do not run yet.
        let before = |index: usize| entries[..index].iter().filter(|e| !e.runs).count();
        let mut all: Vec<Resident> = Vec::new();
        for open in &self.open {
            let view = open.view.read(cx);
            let place: SharedString = match view.branch() {
                Some(branch) => format!("{}, on {branch}", open.name()).into(),
                None => open.name().into(),
            };
            for index in 0..view.chats.len() {
                let chat = view.chats.pane(index);
                let pane = chat.read(cx);
                if pane.is_empty() || pane.helper_of().is_some() {
                    continue;
                }
                let own = |entry: &&Entry| Some(entry.step.session) == pane.session();
                let runs = entries.iter().chain(&beside).filter(own).find(|e| e.runs);
                let waits = entries.iter().position(|entry| own(&entry) && !entry.runs);
                let (what, text, since) = self.state_of(
                    pane,
                    runs,
                    waits.map(|index| (before(index), &entries[index])),
                    cx,
                );
                let id = number(chat.entity_id());
                let kind = match pane.agent(cx) {
                    Agent::Claude => Kind::Claudlet,
                    Agent::Codex => Kind::Dot,
                };
                all.push(Resident {
                    guest: Guest {
                        id,
                        kind,
                        parent: None,
                        doing: what,
                    },
                    title: super::calls::chat_title(pane).into(),
                    place: place.clone(),
                    doing: text.into(),
                    since,
                    go: Go::Chat(open.root.clone(), chat.entity_id()),
                });
                // Earlier ones may never have said that they ended.
                let helpers = pane.talk.helpers().iter();
                let helpers = helpers.filter(|one| one.is_running() && pane.is_working());
                for helper in helpers {
                    let (what, text) = doing(&helper.items, false);
                    all.push(Resident {
                        guest: Guest {
                            id: number((chat.entity_id(), &helper.step)),
                            kind,
                            parent: Some(id),
                            doing: what,
                        },
                        title: helper.about.clone().into(),
                        place: place.clone(),
                        doing: text.into(),
                        since: None,
                        go: Go::Helper(open.root.clone(), chat.entity_id(), helper.step.clone()),
                    });
                }
            }
        }
        // What the reader runs belongs to nobody.
        let own = entries
            .iter()
            .enumerate()
            .chain(beside.iter().map(|e| (0, e)));
        for (index, entry) in own.filter(|(_, entry)| entry.step.session == READER) {
            all.push(Resident {
                guest: Guest {
                    id: number((&entry.step.root, &entry.step.id)),
                    kind: Kind::Parcel,
                    parent: None,
                    doing: match entry.runs {
                        true => Doing::Tend,
                        false => Doing::Queue(before(index)),
                    },
                },
                title: builds::called(entry, cx).into(),
                place: "Started by you".into(),
                doing: if entry.runs { "Runs" } else { "Waits" }.into(),
                since: Some(entry.since),
                go: Go::Output(entry.step.root.clone()),
            });
        }
        let live = Live {
            guests: all.iter().map(|who| who.guest.clone()).collect(),
            // If the first one waits, another Verso has its turn.
            burns: !entries.is_empty() || !beside.is_empty(),
        };
        (live, all)
    }

    fn state_of(
        &self,
        pane: &AgentPane,
        runs: Option<&Entry>,
        waits: Option<(usize, &Entry)>,
        cx: &App,
    ) -> (Doing, String, Option<Instant>) {
        if pane.talk.ask().is_some() {
            return (Doing::Ask, "Needs your answer".into(), None);
        }
        if pane.talk.turn() == Turn::Idle {
            return match pane.news() {
                Some(News::Failed) => (Doing::Failed, "Failed".into(), None),
                Some(_) => (Doing::News, "Is done".into(), None),
                None if runs.is_some() => (Doing::Tend, "Its command runs".into(), None),
                None => (Doing::Idle, "Is free".into(), None),
            };
        }
        if let Some(entry) = runs {
            let text = format!("Runs {}", builds::called(entry, cx));
            return (Doing::Tend, text, Some(entry.since));
        }
        if let Some((before, entry)) = waits {
            let text = match before {
                0 => format!("Is next with {}", builds::called(entry, cx)),
                _ => format!("Waits behind {before} with {}", builds::called(entry, cx)),
            };
            return (Doing::Queue(before), text, Some(entry.since));
        }
        let (what, text) = doing(pane.talk.items(), pane.talk.is_writing());
        (what, text, Some(pane.since()))
    }

    /// Goes to the chat of somebody in the house.
    pub(crate) fn go_to_guest(&mut self, go: &Go, window: &mut Window, cx: &mut Context<Self>) {
        let (root, chat) = match go {
            Go::Output(root) => return self.go(root, What::Output, window, cx),
            Go::Chat(root, chat) | Go::Helper(root, chat, _) => (root, chat),
        };
        if let Go::Helper(_, _, step) = go {
            let panes = self.panes(cx).into_iter();
            let pane: Option<Entity<AgentPane>> = panes
                .map(|(_, pane)| pane)
                .find(|pane| pane.entity_id() == *chat);
            self.go(root, What::Nothing, window, cx);
            if let Some(pane) = pane {
                pane.update(cx, |_, cx| cx.emit(AgentEvent::Helper(step.clone())));
            }
            return;
        }
        self.go(root, What::Chat(*chat), window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_step_says_what_is_done() {
        let tool = |name: &str, state| {
            Item::Tool(Tool {
                name: name.into(),
                summary: "src/main.rs".into(),
                state,
                ..Tool::default()
            })
        };
        let text = Item::Agent("Hello".into());
        let read = tool("Read", ToolState::Running);
        assert_eq!(
            doing(&[read], false),
            (Doing::Read, "Reads: src/main.rs".into())
        );
        let edited = tool("Edit", ToolState::Done);
        assert_eq!(doing(&[edited], false).0, Doing::Think);
        assert_eq!(doing(std::slice::from_ref(&text), true).0, Doing::Write);
        assert_eq!(doing(&[text], false).0, Doing::Think);
        let other = tool("mcp__a__b", ToolState::Running);
        assert_eq!(doing(&[other], false).0, Doing::Command);
    }
}
