//! Conversations with a coding agent that runs as a separate program.
//!
//! [`Event`] is what every agent is translated to, [`Conversation`] is what
//! has been said and what is still to be sent, and [`Session`] is the running
//! program. [`chats`] are earlier conversations, wherever they took place. Only
//! the `claude` and `codex` modules know how a particular agent talks and what it
//! keeps.

mod claude;
mod claude_chats;
mod codex;
mod codex_chats;
mod conversation;
mod helper;
mod history;
mod image;
mod letters;
mod queue;
mod read_only;
mod relay;
mod session;
mod times;
mod usage;
mod workload;

pub use claude_chats::Chat;
pub use conversation::{Conversation, Item, Queued, Received, Side, Tool, ToolState, Turn};
pub use helper::Helper;
pub use history::{note, requests};
pub use image::{Image, image_names};
pub use letters::{Call, Letter, Maker, Sender, Sends, Wish, starts, welcome};
pub use queue::{Entry, Judge, Queue, READER, Step};
pub use relay::{HOOK, relay};
pub use session::{Launch, Session};
pub use usage::{Request, Tokens, project_of};
pub use workload::{Load, Workload, workload};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;

/// The programs that can be the agent of a chat.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Agent {
    #[default]
    Claude,
    Codex,
}

impl Agent {
    pub const ALL: [Self; 2] = [Self::Claude, Self::Codex];

    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Codex => "Codex",
        }
    }

    pub fn maker(self) -> Maker {
        match self {
            Self::Claude => Maker::Anthropic,
            Self::Codex => Maker::OpenAi,
        }
    }

    fn called(name: &str) -> Option<Self> {
        let mut all = Self::ALL.into_iter();
        all.find(|agent| agent.name().eq_ignore_ascii_case(name))
    }
}

/// Earlier conversations with an agent about the project in this folder,
/// latest first. `command` is the program, which some have to ask.
pub fn chats(agent: Agent, command: &str, root: &Path) -> Vec<Chat> {
    match agent {
        Agent::Claude => claude_chats::chats(root),
        Agent::Codex => codex_chats::chats(command, root),
    }
}

/// Reads a whole conversation, so that it can be shown and gone on with.
pub fn open_chat(chat: &Chat, command: &str, root: &Path) -> std::io::Result<Conversation> {
    match chat.agent {
        Agent::Claude => claude_chats::open_chat(chat, root),
        Agent::Codex => codex_chats::open_chat(chat, command, root),
    }
}

/// Something an agent reports.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// A turn begins. Repeated for every turn.
    Started {
        session: String,
        model: String,
        /// How the agent decides what it may do without asking.
        mode: String,
    },
    /// What there is to choose from.
    Offer(Offer),
    Skills(Vec<Skill>),
    /// What is in force now, as far as this event tells.
    Using {
        model: Option<String>,
        effort: Option<String>,
        mode: Option<String>,
    },
    Thinking,
    /// More of the text being written.
    Text(String),
    /// The whole text that was being written.
    TextDone(String),
    Tool(Tool),
    ToolDone {
        id: String,
        failed: bool,
        output: String,
    },
    /// A subagent begins to work, or goes on.
    HelperStarted {
        /// The step that did this.
        step: String,
        about: String,
        kind: String,
        task: String,
        background: bool,
    },
    /// What the subagent of a step does.
    Helper {
        step: String,
        event: Box<Event>,
    },
    HelperEnded {
        step: String,
        state: ToolState,
    },
    /// Something for Verso to do, which has to be answered.
    Call(Call),
    Ask(Ask),
    /// A question no longer needs an answer.
    Withdrawn(String),
    /// How many tokens the last request took.
    Context(u64),
    Note(String),
    Ended {
        /// What went wrong, if anything did.
        error: Option<String>,
        /// The answer as a whole.
        result: String,
        /// Estimated by the agent for the conversation so far, in dollars.
        cost: Option<f64>,
        /// How many tokens fit in one request.
        window: Option<u64>,
    },
    /// The program has ended, with its last words if it failed.
    Exited(Option<String>),
}

/// Something to tell the agent together with the next message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Notice {
    /// This is a side chat from here on, which only reads.
    Side,
    /// It is one no longer.
    Ordinary,
    /// Another branch is checked out than when it last worked.
    Branch(String),
}

/// What the reader chose. The agent decides about the rest.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Picks {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub mode: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    Model,
    Effort,
    Mode,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Offer {
    pub models: Vec<Model>,
    pub modes: Vec<Mode>,
    pub skills: Vec<Skill>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    /// What to ask for.
    pub id: String,
    /// What the agent says it uses after that.
    pub full_id: String,
    pub name: String,
    pub about: String,
    /// Replaced by a newer one.
    pub older: bool,
    /// Whether this leaves the choice to the agent.
    pub default: bool,
    pub efforts: Vec<String>,
}

/// How the agent decides what it may do without asking.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mode {
    pub id: &'static str,
    pub name: &'static str,
    pub about: &'static str,
    /// Whether nothing at all is checked.
    pub unchecked: bool,
}

/// Something to call by writing `/` and its name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skill {
    pub name: String,
    /// What can be written after the name.
    pub hint: String,
    pub about: String,
    /// Whether it comes with the agent.
    pub builtin: bool,
}

/// The first if there is no other.
fn only<T>(mut several: impl Iterator<Item = T>) -> Option<T> {
    let first = several.next()?;
    several.next().is_none().then_some(first)
}

impl Offer {
    /// The model that goes by this name, preferably not as the default.
    pub fn model(&self, id: &str) -> Option<&Model> {
        // A longer context window is noted behind the name.
        let id = id.split('[').next().unwrap_or(id);
        let mut models = self.models.iter().filter(|m| m.id == id || m.full_id == id);
        let first = models.next()?;
        if first.default {
            return models.next().or(Some(first));
        }
        Some(first)
    }

    /// The model that someone means who may not know its exact id: "Astra 6.3"
    /// is `gpt-6.3-astra`. `None` if it could be several.
    pub fn model_meant(&self, name: &str) -> Option<&Model> {
        let words = |text: &str| {
            let text = text.to_lowercase();
            let words = text.split(|c: char| !c.is_alphanumeric());
            let mut words: Vec<_> = words.filter(|w| !w.is_empty()).map(String::from).collect();
            words.sort();
            words
        };
        let wanted = words(name);
        if wanted.is_empty() {
            return None;
        }
        let names = |model: &Model| [&model.id, &model.full_id, &model.name].map(|n| words(n));
        let exact = |model: &&Model| names(model).contains(&wanted);
        let close = |model: &&Model| {
            let mut names = names(model).into_iter();
            names.any(|name| wanted.iter().all(|word| name.contains(word)))
        };
        // The default is one of the others under another name.
        let own = || self.models.iter().filter(|model| !model.default);
        own()
            .find(exact)
            .or_else(|| self.models.iter().find(exact))
            .or_else(|| only(own().filter(|m| !m.older).filter(close)))
            .or_else(|| only(own().filter(close)))
    }

    pub fn mode(&self, id: &str) -> Option<&Mode> {
        self.modes.iter().find(|mode| mode.id == id)
    }
}

/// A question that the agent waits on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ask {
    pub id: String,
    /// No other question ever has this one, while programs count their ids from
    /// the start again. Given to it by the [`Conversation`].
    pub token: String,
    pub tool: String,
    pub summary: String,
    /// Everything that would be done, for the reader to check.
    pub detail: String,
    /// Questions to choose answers for. Empty if it only asks for permission.
    pub questions: Vec<Question>,
    /// A way to not be asked again in this session, and what it is called.
    pub always: Option<(String, Value)>,
    input: Value,
    /// Which step it is about.
    step: String,
}

impl Ask {
    /// Whether it asks for the consent to a plan, which is Markdown.
    pub fn is_plan(&self) -> bool {
        self.tool == "ExitPlanMode"
    }

    pub fn title(&self) -> String {
        match &*self.tool {
            _ if !self.questions.is_empty() => "The agent has a question".into(),
            _ if self.is_plan() => "Go ahead with this plan?".into(),
            tool if starts(tool) => "Start another agent?".into(),
            tool => format!("Allow {tool}?"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub text: String,
    /// Each with an explanation.
    pub options: Vec<(String, String)>,
    pub several: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    Allow,
    /// Allow this and what [`Ask::always`] describes.
    AllowAlways,
    Deny,
    /// The options chosen for each question.
    Answers(Vec<Vec<String>>),
}
