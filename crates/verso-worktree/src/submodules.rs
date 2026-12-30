//! What would be lost with the submodules of a worktree. Each worktree has its
//! own repositories of them, which are deleted along with it.

use crate::Done;
use crate::check::read;
use std::path::{Path, PathBuf};

/// Whether a worktree has submodules, for which Git has to be forced to delete
/// it. Fails if there is work in them that is nowhere else.
pub(crate) fn check_submodules(tree: &Path) -> Result<bool, String> {
    let own = folder(tree, "--git-dir")?.join("modules");
    let shared = folder(tree, "--git-common-dir")?.join("modules");
    let mut open = Vec::new();
    find_open(tree, &mut open)?;
    let mut repositories = Vec::new();
    for submodule in &open {
        let name = submodule.strip_prefix(tree).unwrap_or(submodule);
        let name = name.display().to_string();
        let all = ["--untracked-files=all", "--ignore-submodules=none"];
        let status = read(submodule, &["status", "--porcelain", all[0], all[1]])?;
        if !status.is_empty() {
            return Err(format!("Its submodule {name} has uncommitted files."));
        }
        repositories.push((folder(submodule, "--git-dir")?, name));
    }
    // Those that are not checked out any more can still have commits.
    let mut kept = Vec::new();
    find_kept(&own, &mut kept)?;
    for repository in kept {
        if !repositories.iter().any(|(known, _)| *known == repository) {
            let name = repository.strip_prefix(&own).unwrap_or(&repository);
            let name = name.display().to_string();
            repositories.push((repository, name));
        }
    }
    for (repository, name) in &repositories {
        let elsewhere = repository.strip_prefix(&own).ok();
        let elsewhere = elsewhere.map(|below| shared.join(below));
        check_kept(repository, name, elsewhere.as_deref())?;
    }
    Ok(own.exists() || !open.is_empty())
}

fn folder(directory: &Path, which: &str) -> Result<PathBuf, String> {
    let output = read(directory, &["rev-parse", "--path-format=absolute", which])?;
    let path = String::from_utf8(output).map_err(|error| error.to_string())?;
    Ok(PathBuf::from(path.trim_end_matches(['\r', '\n'])))
}

/// The submodules that are checked out, and those within them.
fn find_open(tree: &Path, found: &mut Vec<PathBuf>) -> Done {
    let files = read(tree, &["ls-files", "--stage", "-z"])?;
    for entry in files.split(|&byte| byte == 0) {
        let Some(entry) = entry.strip_prefix(b"160000 ") else {
            continue;
        };
        let entry = std::str::from_utf8(entry).map_err(|error| error.to_string())?;
        let path = entry.split_once('\t').map_or("", |(_, path)| path);
        let submodule = tree.join(path);
        if submodule.join(".git").exists() && !found.contains(&submodule) {
            found.push(submodule.clone());
            find_open(&submodule, found)?;
        }
    }
    Ok(())
}

/// The repositories in a folder of Git. Their names can have slashes.
fn find_kept(directory: &Path, found: &mut Vec<PathBuf>) -> Done {
    if !directory.exists() {
        return Ok(());
    }
    let unread = |error| format!("{}: {error}", directory.display());
    for entry in std::fs::read_dir(directory).map_err(unread)? {
        let path = entry.map_err(unread)?.path();
        if path.join("HEAD").is_file() && path.join("objects").is_dir() {
            find_kept(&path.join("modules"), found)?;
            found.push(path);
        } else if path.is_dir() {
            find_kept(&path, found)?;
        }
    }
    Ok(())
}

/// Fails if a repository has something that is neither on a remote nor in the
/// one `elsewhere`, which the main worktree uses.
fn check_kept(repository: &Path, name: &str, elsewhere: Option<&Path>) -> Done {
    let has = |what| read(repository, &["rev-parse", "--verify", "--quiet", what]).is_ok();
    if has("refs/stash") {
        return Err(format!("Its submodule {name} has stashed changes."));
    }
    let mut args = vec!["rev-parse", "--branches"];
    // There is none before the first commit.
    args.extend(has("HEAD").then_some("HEAD"));
    let tips = read(repository, &args)?;
    let tips = String::from_utf8_lossy(&tips);
    let tips: Vec<_> = tips.lines().collect();
    let only_here = |directory: &Path, known: &[&str]| {
        let mut args = vec!["rev-list", "--max-count=1"];
        args.extend(&tips);
        args.push("--not");
        args.extend(known);
        read(directory, &args).map(|commits| !commits.is_empty())
    };
    if tips.is_empty() || !only_here(repository, &["--remotes", "--tags"])? {
        return Ok(());
    }
    // It fails there if a commit is not known at all.
    let elsewhere = elsewhere.filter(|elsewhere| elsewhere.exists());
    match elsewhere.map(|elsewhere| only_here(elsewhere, &["--all"])) {
        Some(Ok(false)) => Ok(()),
        _ => Err(format!(
            "Its submodule {name} has commits that were not pushed."
        )),
    }
}
