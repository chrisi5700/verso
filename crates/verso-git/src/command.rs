use crate::{Error, Result};
use std::ffi::OsStr;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use verso_core::git_command;

/// The only Git subcommands this crate can run.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Query {
    CatFile,
    Config,
    Diff,
    ForEachRef,
    HashObject,
    Log,
    LsFiles,
    MergeBase,
    MergeTree,
    Remote,
    RevList,
    RevParse,
    Status,
    WorktreeList,
}

impl Query {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::CatFile => "cat-file",
            Self::Config => "config",
            Self::Diff => "diff",
            Self::ForEachRef => "for-each-ref",
            Self::HashObject => "hash-object",
            Self::Log => "log",
            Self::LsFiles => "ls-files",
            Self::MergeBase => "merge-base",
            Self::MergeTree => "merge-tree",
            Self::Remote => "remote",
            Self::RevList => "rev-list",
            Self::RevParse => "rev-parse",
            Self::Status => "status",
            Self::WorktreeList => "worktree list",
        }
    }
}

/// Settings that keep output parseable and leave the index file alone.
///
/// `git diff` rewrites the index to refresh timestamps even when
/// `GIT_OPTIONAL_LOCKS=0`; only `diff.autoRefreshIndex` prevents that.
const CONFIG: &[&str] = &[
    "core.quotePath=false",
    "diff.autoRefreshIndex=false",
    "diff.suppressBlankEmpty=false",
];

pub(crate) fn run<S: AsRef<OsStr>>(
    dir: &Path,
    query: Query,
    args: impl IntoIterator<Item = S>,
) -> Result<Vec<u8>> {
    let output = command(dir, query, args)
        .stdin(Stdio::null())
        .output()
        .map_err(Error::Spawn)?;
    check(query, output)
}

pub(crate) fn run_with_input<S: AsRef<OsStr>>(
    dir: &Path,
    query: Query,
    args: impl IntoIterator<Item = S>,
    input: &[u8],
) -> Result<Vec<u8>> {
    let mut child = command(dir, query, args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(Error::Spawn)?;
    let written = child
        .stdin
        .take()
        .expect("stdin was requested")
        .write_all(input);
    let output = check(query, child.wait_with_output().map_err(Error::Spawn)?)?;
    written.map_err(Error::Spawn)?;
    Ok(output)
}

pub(crate) fn command<S: AsRef<OsStr>>(
    dir: &Path,
    query: Query,
    args: impl IntoIterator<Item = S>,
) -> Command {
    let mut command = git_command(dir);
    for setting in CONFIG {
        command.args(["-c", setting]);
    }
    command.args(query.name().split(' ')).args(args);
    command.env("GIT_OPTIONAL_LOCKS", "0");
    command
}

pub(crate) fn check(query: Query, output: Output) -> Result<Vec<u8>> {
    if output.status.success() {
        return Ok(output.stdout);
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(Error::Git {
        command: query.name(),
        message: match stderr.trim() {
            "" => output.status.to_string(),
            message => message.to_owned(),
        },
    })
}
