use crate::{Change, Done, check_branch, check_clean, check_idle, check_others, check_tip};
use crate::{run, tip};
use std::path::Path;

fn full(branch: &str) -> String {
    format!("refs/heads/{branch}")
}

/// Makes a branch at a commit without checking it out.
pub fn create(repository: &Path, name: &str, commit: &str) -> Done {
    // It should not be taken for a copy of what it starts from.
    run(
        repository,
        ["branch", "--no-track", "--end-of-options", name, commit],
    )
}

/// Makes a branch at the commit a worktree is at, and goes on there. No file
/// changes, so uncommitted ones are fine.
pub fn start(tree: &Path, name: &str) -> Done {
    let create = format!("--create={name}");
    run(tree, ["switch", "--quiet", "--no-track", &create])
}

pub fn rename(repository: &Path, from: &str, to: &str) -> Done {
    run(repository, ["branch", "-m", "--end-of-options", from, to])
}

/// Deletes a branch that is at the given commit. `create` brings it back.
pub fn delete(repository: &Path, name: &str, expected: &str) -> Done {
    check_tip(repository, &full(name), expected)?;
    // What would be lost was shown to the user.
    run(repository, ["branch", "-D", "--end-of-options", name])
}

/// How to bring other commits into a branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Join {
    Merge,
    /// Puts the commits of the branch on top of the others, as new ones.
    Rebase,
    /// The same, but leaves out all up to this commit.
    RebaseWithout(String),
}

/// Brings the commits of `other` into `branch`, which a worktree has. If that
/// needs a decision about a conflict, everything stays as it was.
///
/// Returns where the branch was and where it is now.
pub fn join(
    tree: &Path,
    branch: &str,
    other: &str,
    how: &Join,
) -> Result<(String, String), String> {
    // What waits there would be given up if this fails.
    check_idle(tree)?;
    check_branch(tree, branch)?;
    check_clean(tree)?;
    let before = tip(tree, "HEAD")?;
    let other = tip(tree, other)?;
    check_others(
        tree,
        &match how {
            Join::Merge => Change::Merge(&other),
            Join::Rebase | Join::RebaseWithout(_) => Change::Rebase(&other),
        },
    )?;
    let rebase = ["rebase", "--quiet", "--no-autostash"];
    let (work, abort) = match how {
        Join::Merge => (vec!["merge", "--quiet", "--no-edit", &other], "merge"),
        Join::Rebase => ([&rebase[..], &[&other]].concat(), "rebase"),
        Join::RebaseWithout(old) => {
            let old = ["--end-of-options", old];
            ([&rebase[..], &["--onto", &other], &old].concat(), "rebase")
        }
    };
    if let Err(why) = run(tree, work) {
        // Fails if it had not begun. Nothing else was under way.
        let _ = run(tree, [abort, "--abort"]);
        check_tip(tree, "HEAD", &before)?;
        return Err(format!("Nothing was changed. {why}"));
    }
    Ok((before, tip(tree, "HEAD")?))
}

/// Has a branch show another commit instead of the one it is at, and leaves the
/// commits it had. The same the other way round brings them back. `tree` is the
/// worktree that has it, if one does.
pub fn replace(repository: &Path, tree: Option<&Path>, branch: &str, from: &str, to: &str) -> Done {
    let Some(tree) = tree else {
        check_tip(repository, &full(branch), from)?;
        // Git refuses if a worktree has it after all.
        let args = ["branch", "--quiet", "--force", "--no-track"];
        return run(
            repository,
            [&args[..], &["--end-of-options", branch, to]].concat(),
        );
    };
    check_idle(tree)?;
    check_branch(tree, branch)?;
    go_back(tree, from, to)
}

/// Puts the branch of a worktree back to where it was before `join`.
pub fn go_back(tree: &Path, now: &str, before: &str) -> Done {
    check_clean(tree)?;
    check_tip(tree, "HEAD", now)?;
    check_others(tree, &Change::Show(before))?;
    run(tree, ["reset", "--quiet", "--keep", before])
}
