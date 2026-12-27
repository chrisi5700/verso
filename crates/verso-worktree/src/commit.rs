use crate::{Done, check_branch, check_tip, finish, git_command, run, tip};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use verso_core::RepoPath;
use verso_git::Repository;

/// What goes into a commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Files {
    /// What the user has staged.
    Staged,
    /// These files as they are on disk. What is staged of others stays staged.
    Listed(Vec<RepoPath>),
}

fn on_disk(paths: &[RepoPath]) -> Result<Vec<PathBuf>, String> {
    let paths = paths.iter().map(|path| {
        let name = || format!("{path} has a name this system cannot use.");
        path.to_path().ok_or_else(name)
    });
    paths.collect()
}

/// Commits to the branch a worktree has, and returns the new commit.
pub fn commit(tree: &Path, branch: &str, message: &str, files: &Files) -> Result<String, String> {
    check_branch(tree, branch)?;
    let status = Repository::discover(tree).and_then(|tree| tree.status());
    let status = status.map_err(|error| error.to_string())?;
    if !status.conflicted.is_empty() {
        return Err("There are conflicts that are not resolved yet.".into());
    }
    let mut new = Vec::new();
    let mut paths = Vec::new();
    if let Files::Listed(listed) = files {
        if listed.is_empty() {
            return Err("No file is chosen.".into());
        }
        for path in listed {
            if status.untracked.iter().any(|p| p == path) {
                new.push(path.clone());
            }
            // Both ends of a rename belong together.
            let entry = |e: &&verso_git::StatusEntry| e.path == *path;
            let entry = status.tracked.iter().find(entry);
            let from = entry.and_then(|entry| entry.original.as_ref());
            paths.extend(from.cloned());
            paths.push(path.clone());
        }
    }
    let on_new = |args: &[&str]| {
        let mut git = git_command(tree);
        git.arg("--literal-pathspecs").args(args).arg("--");
        finish(git.args(on_disk(&new)?).output())
    };
    if !new.is_empty() {
        on_new(&["add", "--intent-to-add"])?;
    }
    let mut git = git_command(tree);
    git.args(["--literal-pathspecs", "commit", "--quiet"]);
    // Lines that begin with # are part of what the user wrote.
    git.args(["--cleanup=whitespace", "--file=-"]);
    if !paths.is_empty() {
        git.args(["--only", "--"]).args(on_disk(&paths)?);
    }
    git.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let done = finish(git.spawn().and_then(|mut child| {
        if let Some(mut input) = child.stdin.take() {
            input.write_all(message.as_bytes())?;
        }
        child.wait_with_output()
    }));
    if let Err(why) = done {
        if !new.is_empty() {
            on_new(&["reset", "--quiet"])?;
        }
        return Err(why);
    }
    tip(tree, "HEAD")
}

/// Takes back the last commit of a worktree. Its files stay as they are, and
/// what was in it is staged.
pub fn uncommit(tree: &Path, commit: &str) -> Done {
    check_tip(tree, "HEAD", commit)?;
    let before = tip(tree, "HEAD~1")?;
    run(tree, ["reset", "--quiet", "--soft", &before])
}
