use crate::{Change, Done, check_branch, check_others, finish, git_command, tip};
use std::path::Path;
use std::process::Stdio;

/// How a branch goes to a remote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Push {
    /// Refused if the remote has commits that are not here.
    Add,
    /// Replaces what is there, if it is still at this commit.
    Replace(String),
}

/// Settings under which nothing asks for a password or a key, in a window or
/// anywhere else.
const SILENT: [(&str, &str); 5] = [
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GIT_ASKPASS", ""),
    ("GCM_INTERACTIVE", "never"),
    // SSH would ask in the terminal Verso was started from.
    ("SSH_ASKPASS_REQUIRE", "force"),
    ("SSH_ASKPASS", "false"),
];

pub(crate) fn run(directory: &Path, args: &[&str]) -> Done {
    let mut git = git_command(directory);
    // Questions go to a window, never to the terminal Verso was started from.
    git.env("SSH_ASKPASS_REQUIRE", "force").args(args);
    finish(git.output())
}

fn check_name(name: &str) -> Done {
    match name.starts_with('-') || name.is_empty() {
        true => Err(format!("{name} is not a name.")),
        false => Ok(()),
    }
}

/// Asks all remotes what is new. No branch of this repository changes.
pub fn fetch(repository: &Path) -> Done {
    run_again(repository, &["fetch", "--quiet", "--all"])
}

/// The same without being asked to: it fails where a question would come up,
/// and leaves out what can wait.
pub fn fetch_quietly(repository: &Path) -> Done {
    let mut git = git_command(repository);
    // A server that does not answer should not be waited for forever.
    git.args(["-c", "http.lowSpeedLimit=1", "-c", "http.lowSpeedTime=30"]);
    git.args(["fetch", "--quiet", "--all", "--no-recurse-submodules"]);
    git.args(["--no-auto-maintenance", "--no-write-fetch-head"]);
    finish(git.envs(SILENT).stdin(Stdio::null()).output())
}

/// Does it again if another fetch has just written the same.
fn run_again(directory: &Path, args: &[&str]) -> Done {
    match run(directory, args) {
        Err(why) if why.contains("cannot lock ref") => run(directory, args),
        done => done,
    }
}

/// Adds the commits that a remote has to a branch. Refused if the branch has
/// commits of its own. `tree` is the worktree that has it, if one does.
pub fn pull(repository: &Path, tree: Option<&Path>, remote: &str, branch: &str) -> Done {
    check_name(remote)?;
    let from = format!("refs/heads/{branch}");
    let there = format!("refs/remotes/{remote}/{branch}");
    let explain = |why: String| match why.contains("ast-forward") {
        true => format!("{branch} and the one on {remote} both have new commits."),
        false => why,
    };
    match tree {
        Some(tree) => {
            run_again(repository, &["fetch", "--quiet", remote, &from])?;
            // The same commit under its own name, for a clear message.
            let new = tip(repository, &there)?;
            check_branch(tree, branch)?;
            check_others(tree, &Change::Merge(&new))?;
            run(tree, &["merge", "--quiet", "--ff-only", &new]).map_err(explain)
        }
        None => {
            let both = format!("{from}:{from}");
            // With --quiet it would not say why it refuses.
            run_again(repository, &["fetch", remote, &both]).map_err(explain)
        }
    }
}

/// Sends a branch to the branch of the same name on a remote.
pub fn push(repository: &Path, remote: &str, branch: &str, how: &Push) -> Done {
    check_name(remote)?;
    let name = format!("refs/heads/{branch}");
    let both = format!("{name}:{name}");
    let lease;
    let mut args = vec!["push", "--quiet", "--set-upstream"];
    if let Push::Replace(expected) = how {
        lease = format!("--force-with-lease={name}:{expected}");
        args.push(&lease);
    }
    args.extend([remote, &both]);
    run(repository, &args).map_err(|why| {
        let behind = ["fetch first", "non-fast-forward", "stale info"];
        match behind.iter().any(|sign| why.contains(sign)) {
            true => format!("{remote} has commits of {branch} that are not here. Fetch first."),
            false => why,
        }
    })
}

/// Gets the commits of a pull request from GitHub, for example one from a copy
/// of the repository, into a branch here. Refused if that branch has commits
/// of its own.
pub fn fetch_request(repository: &Path, remote: &str, number: u64, branch: &str) -> Done {
    check_name(remote)?;
    let both = format!("refs/pull/{number}/head:refs/heads/{branch}");
    run(repository, &["fetch", remote, &both])
}
