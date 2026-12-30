//! Read-only access to Git repositories.
//!
//! This crate runs the user's `git` but can only invoke the subcommands listed
//! in `command::Query`, none of which change history, refs, the index or the
//! working tree. Anything that writes belongs in a separate crate behind an
//! explicit user action.

mod branches;
mod command;
mod diff;
mod known;
mod pace;
mod repository;
mod status;

pub use branches::{Branch, Commit, Worktree};
pub use diff::{
    Body, ChangeKind, ChangeSet, Content, DiffLine, FileChange, FileVersion, Hunk, LineOrigin,
};
pub use repository::{Comparison, Endpoint, NoGit, Repository};
pub use status::{Status, StatusEntry};

use std::fmt;
use verso_core::RepoPath;

/// A full object name, in SHA-1 or SHA-256 form.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Oid(Box<str>);

impl Oid {
    pub(crate) fn parse(hex: &[u8]) -> Option<Self> {
        let hex = std::str::from_utf8(hex).ok()?;
        (matches!(hex.len(), 40 | 64) && hex.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| Self(hex.into()))
    }

    /// Git writes an all-zero name when an object is absent or not yet hashed.
    pub(crate) fn is_zero(&self) -> bool {
        self.0.bytes().all(|b| b == b'0')
    }

    /// The tree without files, which stands for the state before a first commit.
    pub fn empty_tree() -> Self {
        Self("4b825dc642cb6eb9a060e54bf8d69288fbee4904".into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Oid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for Oid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Oid({})", self.0)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("could not run git: {0}")]
    Spawn(#[source] std::io::Error),
    #[error("{0} is not a commit")]
    NoCommit(String),
    #[error("git {command} failed: {message}")]
    Git {
        command: &'static str,
        message: String,
    },
    #[error("unexpected output from git {command}: {detail}")]
    Parse {
        command: &'static str,
        detail: String,
    },
    #[error("Git cannot compare {before:?} with {after:?}")]
    UnsupportedComparison { before: Endpoint, after: Endpoint },
    #[error("{0} changed after it was compared")]
    Stale(RepoPath),
    #[error("{0} is a submodule and has no text")]
    Submodule(RepoPath),
    #[error("{0} is not a valid path on this system")]
    InvalidPath(RepoPath),
    #[error("could not read {path}: {source}")]
    Read {
        path: RepoPath,
        source: std::io::Error,
    },
}

pub type Result<T, E = Error> = std::result::Result<T, E>;
