use crate::{Error, Result};
use std::ffi::OsStr;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use verso_core::background_command;

/// The only Git subcommands this crate can run.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Query {
    CatFile,
    Diff,
    HashObject,
    LsFiles,
    MergeBase,
    RevParse,
    Status,
}

impl Query {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::CatFile => "cat-file",
            Self::Diff => "diff",
            Self::HashObject => "hash-object",
            Self::LsFiles => "ls-files",
            Self::MergeBase => "merge-base",
            Self::RevParse => "rev-parse",
            Self::Status => "status",
        }
    }
}

/// Variables that would point Git at another repository or alter its output.
/// They are set when Verso is started from a Git hook, for example.
const CLEARED: &[&str] = &[
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_DIFF_OPTS",
    "GIT_DIR",
    "GIT_GLOB_PATHSPECS",
    "GIT_ICASE_PATHSPECS",
    "GIT_INDEX_FILE",
    "GIT_LITERAL_PATHSPECS",
    "GIT_NAMESPACE",
    "GIT_NOGLOB_PATHSPECS",
    "GIT_OBJECT_DIRECTORY",
    "GIT_PREFIX",
    "GIT_WORK_TREE",
];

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

fn command<S: AsRef<OsStr>>(
    dir: &Path,
    query: Query,
    args: impl IntoIterator<Item = S>,
) -> Command {
    let mut command = background_command("git");
    command.arg("-C").arg(dir);
    for setting in CONFIG {
        command.args(["-c", setting]);
    }
    command.arg(query.name()).args(args);
    for name in CLEARED {
        command.env_remove(name);
    }
    command
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C");
    command
}

fn check(query: Query, output: Output) -> Result<Vec<u8>> {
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
