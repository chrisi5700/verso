//! Lets a phone follow the agents and answer them, while they go on working on
//! this computer.
//!
//! [`Server`] shows a page to devices that were paired with a code. What there
//! is to see and to do comes from whoever started it, who gets every [`Call`].
//! It is meant for the address that Tailscale gives this computer: nobody else
//! can reach that, and everything sent to it is encrypted.

mod devices;
mod server;
mod tailscale;
mod text;
mod view;

pub use devices::{Device, Devices};
pub use server::{PORT, Server};
pub use tailscale::{Unreachable, address};
pub use text::{Math, Picture};

use serde::Deserialize;
use std::sync::mpsc::Sender;
use verso_agent::{Agent, Ask, Item, Queued};

/// What the phone wants. Whoever gets it answers through the sender.
pub enum Call {
    /// All chats, and the last items of one of them.
    Look {
        chat: Option<String>,
        count: usize,
        answer: Sender<Look>,
    },
    /// The phone shows what happened last in this chat.
    Seen { chat: String },
    /// A single item of a chat with everything in it.
    Item {
        chat: String,
        index: usize,
        answer: Sender<Option<Item>>,
    },
    /// Something to do. The answer is the chat to show, or why it failed.
    Act {
        act: Act,
        answer: Sender<Result<Option<String>, String>>,
    },
    /// The paired devices are others than before.
    Paired,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Act {
    Send {
        chat: String,
        text: String,
    },
    Stop {
        chat: String,
    },
    /// Goes on with the queue after it was paused.
    Resume {
        chat: String,
    },
    /// Takes a message out of the queue.
    Unqueue {
        chat: String,
        id: u64,
    },
    Answer {
        chat: String,
        /// See [`Ask::token`].
        ask: String,
        answer: Answer,
    },
    /// Begins a chat in the same worktree as another one.
    New {
        beside: String,
        agent: Agent,
        text: String,
    },
}

/// To never be asked again can only be allowed at the computer.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Allow,
    Deny,
    /// The options chosen for each question.
    Options(Vec<Vec<String>>),
}

#[derive(Clone, Debug, Default)]
pub struct Look {
    pub chats: Vec<Line>,
    /// The chat that was asked for, if it is still open.
    pub open: Option<Open>,
}

/// A chat in the list.
#[derive(Clone, Debug, Default)]
pub struct Line {
    /// See [`verso_agent::Conversation::address`].
    pub address: String,
    pub title: Option<String>,
    /// The worktree it is about, which no other one is called.
    pub place: String,
    pub agent: Agent,
    pub state: Option<&'static str>,
    pub works: bool,
    pub asks: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Open {
    /// How many items there are, of which `items` are the last.
    pub total: usize,
    pub items: Vec<Item>,
    /// When these were sent, in seconds since 1970, where that is known.
    pub times: Vec<Option<u64>>,
    pub queue: Vec<Queued>,
    /// Whether the queue waits for the reader.
    pub paused: bool,
    pub ask: Option<Ask>,
}
