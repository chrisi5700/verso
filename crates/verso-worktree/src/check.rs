//! What has to be true of a worktree before something is changed there.

use crate::{Done, git_command, tip};
use std::collections::BTreeSet;
use std::path::Path;
use verso_core::RepoPath;
use verso_git::Repository;

/// How much of a command line paths may take, as Windows allows 32,000 letters.
const MOST: usize = 8_000;

/// What is about to happen to the files of a worktree.
pub(crate) enum Change<'a> {
    /// It gets the files of this commit.
    Show(&'a str),
    Merge(&'a str),
    /// The commits of the branch are made again on top of this one.
    Rebase(&'a str),
}

pub(crate) fn check_clean(tree: &Path) -> Done {
    let status = Repository::discover(tree).and_then(|tree| tree.status());
    let status = status.map_err(|error| error.to_string())?;
    let files = status.tracked.len() + status.untracked.len() + status.conflicted.len();
    match files {
        0 => Ok(()),
        1 => Err("It has an uncommitted file.".into()),
        _ => Err(format!("It has {files} uncommitted files.")),
    }
}

/// Fails if another branch than the user saw is checked out by now.
pub(crate) fn check_branch(tree: &Path, branch: &str) -> Done {
    let head = read(tree, &["symbolic-ref", "--quiet", "HEAD"]).unwrap_or_default();
    match String::from_utf8_lossy(&head).trim() == format!("refs/heads/{branch}") {
        true => Ok(()),
        false => Err(format!("{branch} is not checked out there any more.")),
    }
}

/// Fails if a merge or the like waits to be finished.
pub(crate) fn check_idle(tree: &Path) -> Done {
    let known = [
        ("MERGE_HEAD", "merge"),
        ("rebase-merge", "rebase"),
        ("rebase-apply", "rebase"),
        ("CHERRY_PICK_HEAD", "cherry-pick"),
        ("REVERT_HEAD", "revert"),
    ];
    for (file, what) in known {
        let path = read(tree, &["rev-parse", "--git-path", file])?;
        let path = String::from_utf8_lossy(&path);
        // It is given from the worktree on.
        if tree.join(path.trim_end_matches(['\r', '\n'])).exists() {
            return Err(format!("A {what} is not finished there."));
        }
    }
    Ok(())
}

/// Fails if a file that is not in Git would be replaced. Git itself takes the
/// ignored ones for worthless, but they may be settings or keys.
pub(crate) fn check_others(tree: &Path, change: &Change) -> Done {
    let added = ["--no-renames", "--diff-filter=A", "--name-only", "-z"];
    let between = |new: &str| {
        let args = [&["diff"], &added[..], &["HEAD", new, "--"]].concat();
        read(tree, &args)
    };
    let mut names = match change {
        Change::Show(commit) | Change::Rebase(commit) => between(commit)?,
        Change::Merge(commit) => match merged(tree, commit) {
            Some(result) => between(&result)?,
            None => between(commit)?,
        },
    };
    if let Change::Rebase(commit) = change {
        // A file may be in some of the commits and gone in the last.
        let own = format!("{commit}..HEAD");
        let args = [&["log", "--format="], &added[..], &[&own, "--"]].concat();
        names.extend(read(tree, &args)?);
    }

    // Only what is there already can be replaced: the file, a folder of that
    // name, or a file in the place of a folder.
    let mut there = BTreeSet::new();
    for name in names.split(|byte| *byte == 0).filter(|n| !n.is_empty()) {
        let Some(path) = RepoPath::new(name).to_path() else {
            continue;
        };
        for (above, part) in path.ancestors().enumerate() {
            if part.as_os_str().is_empty() {
                break;
            }
            if let Ok(found) = tree.join(part).symlink_metadata() {
                if above == 0 || !found.is_dir() {
                    there.insert(part.to_owned());
                }
                break;
            }
        }
    }
    let mut there = there.into_iter().peekable();
    let mut others = Vec::new();
    while there.peek().is_some() {
        let mut git = git_command(tree);
        git.args(["--literal-pathspecs", "ls-files", "--others", "-z", "--"]);
        let mut length = 0;
        while let Some(path) = there.next_if(|_| length < MOST) {
            length += path.as_os_str().len() + 3;
            git.arg(path);
        }
        let output = git.output();
        others.extend(succeeded(output)?);
    }
    let mut others = others.split(|byte| *byte == 0).filter(|n| !n.is_empty());
    let Some(first) = others.next() else {
        return Ok(());
    };
    let first = RepoPath::new(first);
    Err(match others.count() {
        0 => format!("It would replace {first}, which is not in Git here."),
        1 => format!("It would replace {first} and another file, which are not in Git here."),
        more => format!("It would replace {first} and {more} more files that are not in Git here."),
    })
}

/// What a merge would lead to, also if it has conflicts. Unknown if Git is too
/// old or the commits have nothing in common.
fn merged(tree: &Path, commit: &str) -> Option<String> {
    let mut git = git_command(tree);
    git.args([
        "merge-tree",
        "--write-tree",
        "--no-messages",
        "HEAD",
        commit,
    ]);
    let output = git.output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let first = text.lines().next().filter(|line| !line.is_empty())?;
    matches!(output.status.code(), Some(0 | 1)).then_some(())?;
    first
        .bytes()
        .all(|b| b.is_ascii_hexdigit())
        .then(|| first.to_owned())
}

pub(crate) fn read(tree: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    succeeded(git_command(tree).args(args).output())
}

fn succeeded(output: std::io::Result<std::process::Output>) -> Result<Vec<u8>, String> {
    let output = output.map_err(|error| format!("Git could not be started: {error}"))?;
    let found = output.stdout.clone();
    crate::finish(Ok(output)).map(|()| found)
}

/// Fails if something has moved since the user looked.
pub(crate) fn check_tip(directory: &Path, name: &str, expected: &str) -> Done {
    match tip(directory, name)? == expected {
        true => Ok(()),
        false => Err(format!("{name} has changed in the meantime.")),
    }
}
