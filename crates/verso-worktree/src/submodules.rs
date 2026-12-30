//! The submodules of a worktree. Each worktree has its own repositories of
//! them, which Git neither makes nor deletes along with it by itself.

use crate::check::read;
use crate::{Done, remote};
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

/// The names and paths in a list of submodules, which `source` tells Git where
/// to find.
fn listed(directory: &Path, source: [&str; 2]) -> Vec<(String, String)> {
    let mut args = vec!["config", "--null"];
    args.extend(source);
    args.extend(["--get-regexp", r"^submodule\..*\.path$"]);
    // It fails if there is no list, or an empty one.
    let found = read(directory, &args).unwrap_or_default();
    let entries = found.split(|&byte| byte == 0);
    let entries = entries.filter_map(|entry| {
        let (key, path) = std::str::from_utf8(entry).ok()?.split_once('\n')?;
        let name = key.strip_prefix("submodule.")?.strip_suffix(".path")?;
        Some((name.to_owned(), path.to_owned()))
    });
    entries.collect()
}

/// The paths of the submodules that a commit has, without those within them.
pub fn submodules_at(repository: &Path, commit: &str) -> Vec<String> {
    let list = format!("{commit}:.gitmodules");
    let found = listed(repository, ["--blob", &list]);
    found.into_iter().map(|(_, path)| path).collect()
}

/// Gets the submodules of a worktree that are not checked out yet, and those
/// within them. What is there stays as it is. `say` is told the path of each
/// before it begins. Returns how many there were.
pub fn fill(tree: &Path, say: &dyn Fn(&str)) -> Result<usize, String> {
    let shared = folder(tree, "--git-common-dir")?.join("modules");
    let (mut filled, mut problems) = (0, Vec::new());
    fill_below(tree, tree, &shared, say, &mut filled, &mut problems)?;
    if problems.is_empty() {
        return Ok(filled);
    }
    const MOST: usize = 3;
    let more = problems.len().saturating_sub(MOST);
    problems.truncate(MOST);
    if more > 0 {
        problems.push(format!("{more} more could not be had either."));
    }
    Err(problems.join("\n"))
}

/// Leaves out what Git says besides the reason why it could not copy something.
fn reason(said: &str) -> String {
    let besides = [
        "Cloning into",
        "Failed to clone",
        "fatal: clone of",
        "Please make sure you have",
        "and the repository exists",
    ];
    let mut lines: Vec<_> = said.lines().map(str::trim).collect();
    lines.retain(|line| !line.is_empty() && !besides.iter().any(|start| line.starts_with(start)));
    // It tries twice.
    let mut reason = Vec::new();
    for line in lines {
        let line = line.strip_prefix("fatal: ").unwrap_or(line);
        if !reason.contains(&line) {
            reason.push(line);
        }
    }
    match reason.is_empty() {
        true => said.to_owned(),
        false => reason.join(" "),
    }
}

/// `shared` has the repositories that the main worktree uses.
fn fill_below(
    top: &Path,
    tree: &Path,
    shared: &Path,
    say: &dyn Fn(&str),
    filled: &mut usize,
    problems: &mut Vec<String>,
) -> Done {
    let submodules = listed(tree, ["--file", ".gitmodules"]);
    if submodules.is_empty() {
        return Ok(());
    }
    let present = links(tree)?;
    // The reader may have told Git to leave some out.
    let some = read(tree, &["config", "--get-all", "submodule.active"]).is_ok();
    for (name, path) in submodules {
        if !present.contains(&path) {
            continue;
        }
        let folder = tree.join(&path);
        let shared = shared.join(&name);
        if !folder.join(".git").exists() {
            let active = ["submodule--helper", "is-active", "--", &path];
            if some && read(tree, &active).is_err() {
                continue;
            }
            let shown = folder.strip_prefix(top).unwrap_or(&folder);
            let shown = shown.display().to_string();
            say(&shown);
            let mut args = vec!["submodule", "--quiet", "update", "--init"];
            // What the main worktree has is copied from there instead of being
            // downloaded again. Git cannot do so if it has only a part.
            let from = shared.display().to_string();
            if shared.join("objects").is_dir() && !shared.join("shallow").exists() {
                args.extend(["--reference", &from, "--dissociate"]);
            }
            args.extend(["--", &path]);
            if let Err(why) = remote::run(tree, &args) {
                problems.push(format!("{shown}: {}", reason(&why)));
                continue;
            }
            // Git leaves those alone that are marked so.
            if !folder.join(".git").exists() {
                continue;
            }
            *filled += 1;
        }
        fill_below(top, &folder, &shared.join("modules"), say, filled, problems)?;
    }
    Ok(())
}

fn folder(directory: &Path, which: &str) -> Result<PathBuf, String> {
    let output = read(directory, &["rev-parse", "--path-format=absolute", which])?;
    let path = String::from_utf8(output).map_err(|error| error.to_string())?;
    Ok(PathBuf::from(path.trim_end_matches(['\r', '\n'])))
}

/// The paths at which the index has submodules.
fn links(tree: &Path) -> Result<Vec<String>, String> {
    let files = read(tree, &["ls-files", "--stage", "-z"])?;
    let entries = files.split(|&byte| byte == 0);
    let entries = entries.filter_map(|entry| entry.strip_prefix(b"160000 "));
    let paths = entries.map(|entry| {
        let entry = std::str::from_utf8(entry).map_err(|error| error.to_string())?;
        let path = entry.split_once('\t').map_or("", |(_, path)| path);
        Ok(path.to_owned())
    });
    paths.collect()
}

/// The submodules that are checked out, and those within them.
fn find_open(tree: &Path, found: &mut Vec<PathBuf>) -> Done {
    for path in links(tree)? {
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
