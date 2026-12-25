//! Language servers and per-language review rules.
//!
//! LSP types and position encodings stay inside this crate. Callers work with
//! paths and byte offsets, and learn what a server can do from
//! [`Capabilities`] rather than from its name.
//!
//! Calls that wait for a server block, so make them from a background thread.

mod cancel;
mod client;
mod config;
mod query;
mod text;
mod transport;
mod uri;

pub use cancel::Cancel;
pub use client::{Capabilities, Client, Document, Progress};
pub use config::{ServerConfig, Servers};
pub use query::{Answer, Caller, Location, Symbol, SymbolKind};

use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid language server configuration: {0}")]
    Config(#[from] toml::de::Error),
    #[error("could not start {command}: {source}")]
    Start {
        command: String,
        source: std::io::Error,
    },
    #[error("the language server stopped: {0}")]
    Stopped(String),
    #[error("the language server does not support {0}")]
    Unsupported(&'static str),
    #[error("the request was cancelled or timed out")]
    Cancelled,
    #[error("the code changed while the language server was answering")]
    Outdated,
    #[error("{method} failed: {message} ({code})")]
    Server {
        method: &'static str,
        code: i64,
        message: String,
    },
    #[error("unexpected reply to {method}: {source}")]
    Reply {
        method: &'static str,
        source: serde_json::Error,
    },
    #[error("no language is configured for {0}")]
    UnknownLanguage(PathBuf),
    #[error("{0} is already open")]
    AlreadyOpen(PathBuf),
    #[error("{0} is not an absolute path")]
    RelativePath(PathBuf),
    #[error("byte {0} is not a character position in the document")]
    InvalidOffset(usize),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;
