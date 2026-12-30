//! Subagents: helpers that an agent starts for a piece of its own work.

use crate::letters::Letter;
use crate::times::{Times, now};
use crate::{Event, Item, ToolState};
use serde::{Deserialize, Serialize};

/// Longer output is kept only for the steps of the agent itself.
const MAX_OUTPUT: usize = 4_000;
/// How many items are kept. The task stays, and what came next goes first.
const MAX_ITEMS: usize = 400;

/// What one of them did. It is found by the step that started it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Helper {
    pub step: String,
    /// What it is for, in a few words.
    pub about: String,
    /// Such as "Explore".
    pub kind: String,
    /// Whether the agent goes on without waiting for it.
    pub background: bool,
    pub state: ToolState,
    pub items: Vec<Item>,
    #[serde(default, skip_serializing_if = "Times::is_empty")]
    pub(crate) times: Times,
    /// Changes with everything else.
    #[serde(skip)]
    pub version: u64,
}

impl Helper {
    pub fn new(step: String) -> Self {
        Self {
            step,
            about: String::new(),
            kind: String::new(),
            background: false,
            state: ToolState::Running,
            items: Vec::new(),
            times: Times::default(),
            version: 0,
        }
    }

    fn push(&mut self, item: Item) {
        self.times.add(self.items.len(), Some(now()));
        self.items.push(item);
    }

    pub fn is_running(&self) -> bool {
        self.state == ToolState::Running
    }

    /// Notes what it is asked to do.
    pub(crate) fn begin(&mut self, letter: Letter) {
        self.state = ToolState::Running;
        self.version += 1;
        if !letter.text.is_empty() {
            self.push(Item::From(letter));
        }
    }

    pub(crate) fn end(&mut self, state: ToolState) {
        if !self.is_running() {
            return;
        }
        self.state = state;
        self.version += 1;
        for item in &mut self.items {
            if let Item::Tool(tool) = item
                && tool.state == ToolState::Running
            {
                tool.state = ToolState::Stopped;
            }
        }
    }

    pub(crate) fn apply(&mut self, event: Event) {
        self.version += 1;
        match event {
            Event::TextDone(text) => self.push(Item::Agent(text)),
            Event::Tool(tool) => self.push(Item::Tool(tool)),
            Event::ToolDone {
                id,
                failed,
                mut output,
            } => {
                let tool = self.items.iter_mut().rev().find_map(|item| match item {
                    Item::Tool(tool) if tool.id == id => Some(tool),
                    _ => None,
                });
                if let Some(tool) = tool {
                    if output.len() > MAX_OUTPUT {
                        output.truncate(output.floor_char_boundary(MAX_OUTPUT));
                        output += "\n[Cut off here]";
                    }
                    tool.output = output;
                    tool.state = match failed {
                        true => ToolState::Failed,
                        false => ToolState::Done,
                    };
                }
            }
            _ => {}
        }
        if self.items.len() > MAX_ITEMS {
            self.items.remove(1);
            self.times.remove(1);
        }
    }

    /// What it is doing, for those who do not read along.
    pub fn doing(&self) -> Option<&str> {
        self.items.iter().rev().find_map(|item| match item {
            Item::Tool(tool) if tool.summary.is_empty() => Some(&tool.name[..]),
            Item::Tool(tool) => Some(&tool.summary[..]),
            _ => None,
        })
    }
}
