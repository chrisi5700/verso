//! Conversations with a coding agent that runs as a separate program.
//!
//! [`Event`] is what every agent is translated to, [`Conversation`] is what
//! has been said and what is still to be sent, and [`Session`] is the running
//! program. Only the `claude` module knows how one particular agent talks.

mod claude;
mod conversation;
mod session;

pub use conversation::{Conversation, Item, Queued, Tool, ToolState, Turn};
pub use session::{Launch, Session};

use serde_json::Value;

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

/// A question that the agent waits on.
#[derive(Clone, Debug, PartialEq)]
pub struct Ask {
    pub id: String,
    pub tool: String,
    pub summary: String,
    /// Everything that would be done, for the reader to check.
    pub detail: String,
    /// Questions to choose answers for. Empty if it only asks for permission.
    pub questions: Vec<Question>,
    /// A way to not be asked again in this session, and what it is called.
    pub always: Option<(String, Value)>,
    input: Value,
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
