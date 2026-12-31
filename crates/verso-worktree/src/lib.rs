//! The only part of Verso that changes a Git repository, each time because the
//! user asked for just that.
//!
//! Work that is not committed is never lost: what could touch it is refused.
//! What moves or deletes a branch names the commit it expects there, and says
//! where the branch was, so that it can be put back.

mod branch;
mod check;
mod commit;
mod remote;
mod submodules;

pub use branch::{Join, create, delete, go_back, join, rename, replace, start};
pub use commit::{Files, commit, uncommit};
pub use remote::{Push, fetch, fetch_quietly, fetch_request, pull, push};
pub use submodules::{fill, submodules_at};

use check::{Change, check_branch, check_clean, check_idle, check_others, check_tip};
use std::ffi::OsStr;
use std::path::Path;
use verso_core::git_command;
use verso_git::{NoGit, Repository};

/// What to check out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Branch(String),
    /// A branch that is only on a remote. One of the same name is made here.
    Remote {
        remote: String,
        name: String,
    },
    /// A commit without a branch.
    Commit(String),
}

/// What a new worktree shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Start {
    Existing(Target),
    /// A new branch that begins at a commit.
    New {
        name: String,
        commit: String,
    },
}

type Done = Result<(), String>;

fn run<S: AsRef<OsStr>>(directory: &Path, args: impl IntoIterator<Item = S>) -> Done {
    let output = git_command(directory).args(args).output();
    finish(output)
}

fn finish(output: std::io::Result<std::process::Output>) -> Done {
    let output = output.map_err(|error| format!("Git could not be started: {error}"))?;
    if output.status.success() {
        return Ok(());
    }
    let message = String::from_utf8_lossy(&output.stderr);
    let message = message.trim();
    Err(match message.is_empty() {
        true => format!("Git failed with {}", output.status),
        false => message.to_owned(),
    })
}

/// Makes a repository of a folder that is not in one. Its files are left as they
/// are and none are committed.
pub fn init(folder: &Path) -> Done {
    match Repository::open(folder).map(|folder| folder.no_git()) {
        // Someone else was faster.
        Ok(None) => Ok(()),
        Ok(Some(NoGit::Missing)) => run(folder, ["init"]),
        Ok(Some(NoGit::Refused(why))) => Err(why),
        Err(error) => Err(error.to_string()),
    }
}

/// Shows something else in a worktree without uncommitted files.
pub fn check_out(tree: &Path, target: &Target) -> Done {
    check_clean(tree)?;
    let commit = match target {
        // Git has no way to say that no more options follow.
        Target::Branch(name) if name.starts_with('-') => {
            return Err(format!("{name} is not a branch."));
        }
        Target::Branch(name) => tip(tree, &format!("refs/heads/{name}"))?,
        Target::Remote { remote, name } => tip(tree, &format!("refs/remotes/{remote}/{name}"))?,
        Target::Commit(commit) => tip(tree, commit)?,
    };
    check_others(tree, &Change::Show(&commit))?;
    match target {
        Target::Branch(name) => run(tree, ["switch", "--quiet", "--no-guess", name]),
        Target::Remote { remote, name } => {
            let from = format!("{remote}/{name}");
            let create = format!("--create={name}");
            run(tree, ["switch", "--quiet", &create, "--track", &from])
        }
        Target::Commit(commit) => run(tree, ["switch", "--quiet", "--detach", commit]),
    }
}

/// Makes a new worktree in a folder that does not exist yet.
pub fn add(repository: &Path, folder: &Path, start: &Start) -> Done {
    if folder.exists() {
        return Err(format!("{} exists already.", folder.display()));
    }
    let mut args = ["worktree", "add", "--quiet"]
        .map(|arg| arg.as_ref())
        .to_vec();
    let from;
    let (options, target): (Vec<&str>, &str) = match start {
        Start::Existing(Target::Branch(name)) => (vec![], name),
        Start::Existing(Target::Remote { remote, name }) => {
            from = format!("{remote}/{name}");
            (vec!["--track", "-b", name], &from)
        }
        Start::Existing(Target::Commit(commit)) => (vec!["--detach"], commit),
        // It should not be taken for a copy of what it starts from.
        Start::New { name, commit } => (vec!["--no-track", "-b", name], commit),
    };
    args.extend(options.into_iter().map(OsStr::new));
    args.extend([OsStr::new("--"), folder.as_ref(), target.as_ref()]);
    run(repository, args)
}

/// Deletes the folder of a worktree, with what Git ignores in it. Its branch
/// stays.
pub fn remove(repository: &Path, folder: &Path) -> Done {
    let mut args = vec![OsStr::new("worktree"), OsStr::new("remove")];
    if folder.exists() {
        check_clean(folder)?;
        check_commits(folder)?;
        // Git refuses all that have submodules, whatever is in them. One that
        // is locked stays even so.
        if submodules::check_submodules(folder)? {
            args.push(OsStr::new("--force"));
        }
    }
    args.extend([OsStr::new("--"), folder.as_os_str()]);
    run(repository, args)
}

/// Commits that no branch has would be lost with the worktree.
fn check_commits(tree: &Path) -> Done {
    let read = || {
        let tree = Repository::discover(tree)?;
        let status = tree.status()?;
        let Some(head) = status.head.filter(|_| status.branch.is_none()) else {
            return Ok(true);
        };
        let places = ["refs/heads", "refs/remotes", "refs/tags"].map(String::from);
        Ok(!tree.containing(&head, &places)?.is_empty())
    };
    let kept = read().map_err(|error: verso_git::Error| error.to_string())?;
    match kept {
        true => Ok(()),
        false => Err("It has commits that are on no branch.".into()),
    }
}

/// The commit a branch or `HEAD` is at.
fn tip(directory: &Path, name: &str) -> Result<String, String> {
    let commit = format!("{name}^{{commit}}");
    let args = ["rev-parse", "--verify", "--quiet", "--end-of-options"];
    let output = git_command(directory).args(args).arg(commit).output();
    let output = output.map_err(|error| format!("Git could not be started: {error}"))?;
    match output.status.success() {
        true => Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned()),
        false => Err(format!("{name} has no commit.")),
    }
}
