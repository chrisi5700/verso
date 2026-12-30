//! Making, renaming, copying and deleting files and folders. Nothing here ever
//! replaces something that exists.

use std::fs;
use std::io::{Error, ErrorKind};
use std::path::{Path, PathBuf};
use verso_core::RepoPath;

/// Names that Windows keeps for devices, with any ending.
const DEVICES: [&str; 6] = ["con", "prn", "aux", "nul", "conin$", "conout$"];

/// What is wrong with a name, if anything.
fn check(name: &str, windows: bool) -> Result<(), String> {
    let problem = match name {
        "" => "A name is missing.".to_owned(),
        "." | ".." => format!("\"{name}\" cannot be a name."),
        // Git's own files, in any spelling that some system takes for them.
        _ if name
            .trim_end_matches(['.', ' '])
            .eq_ignore_ascii_case(".git") =>
        {
            "Git keeps the name .git for itself.".to_owned()
        }
        _ if name.contains(['/', '\\']) => "A name cannot contain a slash.".to_owned(),
        _ if name.chars().any(char::is_control) => {
            "A name cannot contain control characters.".to_owned()
        }
        _ => match windows.then(|| check_windows(name)).flatten() {
            Some(problem) => problem,
            None => return Ok(()),
        },
    };
    Err(problem)
}

fn check_windows(name: &str) -> Option<String> {
    if let Some(bad) = name.chars().find(|&c| "<>:\"|?*".contains(c)) {
        return Some(format!("A name cannot contain {bad} on Windows."));
    }
    if name.ends_with(['.', ' ']) {
        return Some("A name cannot end with a dot or space on Windows.".into());
    }
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    let stem = stem.to_lowercase();
    let port = |stem: &str| {
        let number = stem.strip_prefix("com").or(stem.strip_prefix("lpt"));
        number.is_some_and(|n| n.len() == 1 && n != "0" && n.parse::<u8>().is_ok())
    };
    (DEVICES.contains(&stem.as_str()) || port(&stem))
        .then(|| format!("Windows keeps the name {stem} for itself."))
}

/// Where a new file or folder goes that the reader named. The name may begin
/// with further folders. `folder` is empty or ends in a slash.
pub(crate) fn new_path(folder: &str, name: &str) -> Result<String, String> {
    let name = name.trim();
    let name = match cfg!(windows) {
        true => name.replace('\\', "/"),
        false => name.to_owned(),
    };
    // Someone who types a slash at the end means a folder.
    let name = name.strip_suffix('/').unwrap_or(&name);
    for part in name.split('/') {
        check(part, cfg!(windows))?;
    }
    Ok(format!("{folder}{name}"))
}

/// The path after giving the last part of it another name.
pub(crate) fn renamed(path: &str, name: &str) -> Result<String, String> {
    let name = name.trim();
    check(name, cfg!(windows))?;
    Ok(format!("{}{name}", split(path).0))
}

/// The folder something is in, empty or ending in a slash, and its name.
pub(crate) fn split(path: &str) -> (&str, &str) {
    let start = path.rfind('/').map_or(0, |slash| slash + 1);
    path.split_at(start)
}

/// A name for a copy, such as `main copy.rs`.
pub(crate) fn copy_name(name: &str) -> String {
    match name.rfind('.') {
        // A name such as `.gitignore` is all there is.
        Some(dot) if dot > 0 => format!("{} copy{}", &name[..dot], &name[dot..]),
        _ => format!("{name} copy"),
    }
}

fn full(root: &Path, path: &str) -> Result<PathBuf, Error> {
    let path = RepoPath::new(path).to_path();
    let path = path.ok_or_else(|| Error::other("Its name is not valid on this system."))?;
    Ok(root.join(path))
}

fn taken(path: &str) -> Error {
    let name = split(path).1;
    Error::new(ErrorKind::AlreadyExists, format!("{name} exists already."))
}

fn make_parent(path: &Path) -> Result<(), Error> {
    path.parent().map_or(Ok(()), fs::create_dir_all)
}

pub(crate) fn make_file(root: &Path, path: &str) -> Result<(), Error> {
    let file = full(root, path)?;
    make_parent(&file)?;
    match fs::File::create_new(file) {
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Err(taken(path)),
        made => made.map(drop),
    }
}

pub(crate) fn make_folder(root: &Path, path: &str) -> Result<(), Error> {
    let folder = full(root, path)?;
    make_parent(&folder)?;
    match fs::create_dir(folder) {
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Err(taken(path)),
        made => made,
    }
}

pub(crate) fn copy_file(root: &Path, from: &str, to: &str) -> Result<(), Error> {
    let source = full(root, from)?;
    if !source.is_file() {
        return Err(Error::other("Only files can be duplicated."));
    }
    // Copying alone would replace what is there.
    make_file(root, to)?;
    let target = full(root, to)?;
    fs::copy(source, &target).map(drop).inspect_err(|_| {
        // Half a copy is of no use to anyone.
        let _ = fs::remove_file(target);
    })
}

/// Git would lose track of a submodule or worktree that is moved this way.
fn refuse_repository(path: &Path) -> Result<(), Error> {
    match path.join(".git").symlink_metadata() {
        Ok(_) => Err(Error::other(
            "It is a Git repository or worktree of its own. Use Git for this.",
        )),
        Err(_) => Ok(()),
    }
}

/// Renames or moves a file or folder.
pub(crate) fn rename(root: &Path, from: &str, to: &str) -> Result<(), Error> {
    if to
        .strip_prefix(from)
        .is_some_and(|rest| rest.starts_with('/'))
    {
        return Err(Error::other("A folder cannot be moved into itself."));
    }
    let [source, target] = [full(root, from)?, full(root, to)?];
    refuse_repository(&source)?;
    if target.symlink_metadata().is_ok() && !is_other_case(&source, &target) {
        return Err(taken(to));
    }
    fs::rename(source, target)
}

/// Whether both are the same file under names that differ only in upper and
/// lower case. Windows and macOS find it by either.
fn is_other_case(source: &Path, target: &Path) -> bool {
    let names = [source, target].map(|path| path.file_name().unwrap_or_default());
    let [from, to] = names.map(|name| name.to_string_lossy().to_lowercase());
    if from != to || source.parent() != target.parent() {
        return false;
    }
    let entries = target.parent().and_then(|folder| fs::read_dir(folder).ok());
    // If it is listed under its new name too, there are two of them.
    entries.is_some_and(|mut entries| {
        entries.all(|entry| entry.is_ok_and(|entry| entry.file_name() != names[1]))
    })
}

/// Moves a file or folder to the trash of the system.
pub(crate) fn delete(root: &Path, path: &str) -> Result<(), Error> {
    let path = full(root, path)?;
    refuse_repository(&path)?;
    // Tests leave the reader's trash alone.
    #[cfg(test)]
    return match path.is_dir() {
        true => fs::remove_dir_all(path),
        false => fs::remove_file(path),
    };
    // Nobody maintains this crate any more, so it is used nowhere else and can
    // be replaced here.
    #[cfg(not(test))]
    trash::delete(path).map_err(Error::other)
}

/// Where something at `path` is after `from` became `to`.
pub(crate) fn follow(path: &str, from: &str, to: &str) -> Option<String> {
    let rest = path.strip_prefix(from)?;
    (rest.is_empty() || rest.starts_with('/')).then(|| format!("{to}{rest}"))
}

/// Folders without any file, which Git does not know, inside `known` ones. Each
/// ends in a slash, and so do the known ones except the root, which is empty.
pub(crate) fn empty_folders<'a>(
    root: &Path,
    known: impl IntoIterator<Item = &'a str>,
    is_known: impl Fn(&str) -> bool,
) -> Vec<String> {
    let mut found = Vec::new();
    for folder in known {
        let Some(entries) = full(root, folder).ok().and_then(|f| fs::read_dir(f).ok()) else {
            continue;
        };
        for entry in entries.flatten() {
            if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let path = format!("{folder}{name}/");
            if name != ".git" && !is_known(&path) {
                let before = found.len();
                if !add_empty(&entry.path(), path, &mut found, 0) {
                    found.truncate(before);
                }
            }
        }
    }
    found
}

/// Adds the innermost folders. Returns false as soon as there is any file,
/// which is at once for build output and the like.
fn add_empty(folder: &Path, path: String, found: &mut Vec<String>, depth: usize) -> bool {
    const DEEPEST: usize = 32;
    let Some(entries) = (depth < DEEPEST)
        .then(|| fs::read_dir(folder).ok())
        .flatten()
    else {
        return false;
    };
    let mut inside = false;
    for entry in entries {
        let Ok(entry) = entry else {
            return false;
        };
        let name = entry.file_name().into_string();
        let is_folder = entry.file_type().is_ok_and(|kind| kind.is_dir());
        let (Ok(name), true) = (name, is_folder) else {
            return false;
        };
        inside = true;
        if !add_empty(&entry.path(), format!("{path}{name}/"), found, depth + 1) {
            return false;
        }
    }
    if !inside {
        found.push(path);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_checked_for_each_system() {
        for name in ["a.rs", ".gitignore", "a b", "über.txt", "com10", "console"] {
            assert_eq!(check(name, true), Ok(()), "{name}");
        }
        for name in [
            "", ".", "..", ".git", ".GIT", ".git.", "a/b", "a\\b", "a\nb",
        ] {
            assert!(check(name, false).is_err(), "{name}");
        }
        for name in [
            "a:b", "a?", "end.", "end ", "nul", "Con.txt", "com1", "LPT9.log",
        ] {
            assert!(check(name, true).is_err(), "{name}");
            assert!(check(name, false).is_ok(), "{name}");
        }
    }

    #[test]
    fn paths_are_put_together() {
        assert_eq!(new_path("src/", " a/b.rs "), Ok("src/a/b.rs".into()));
        assert_eq!(new_path("", "a/"), Ok("a".into()));
        for name in ["", "/a", "a//b", "../a", "a/.git/b"] {
            assert!(new_path("src/", name).is_err(), "{name}");
        }
        assert_eq!(renamed("src/a.rs", "b.rs"), Ok("src/b.rs".into()));
        assert_eq!(copy_name("a.test.rs"), "a.test copy.rs");
        assert_eq!(copy_name(".env"), ".env copy");
        assert_eq!(follow("a/b/c", "a/b", "x"), Some("x/c".into()));
        assert_eq!(follow("a/b", "a/b", "x"), Some("x".into()));
        assert_eq!(follow("a/bc", "a/b", "x"), None);
    }

    #[test]
    fn nothing_is_ever_replaced() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let read = |path: &str| fs::read_to_string(root.join(path)).unwrap();
        make_file(root, "deep/down/a").unwrap();
        make_folder(root, "other").unwrap();
        fs::write(root.join("deep/down/a"), "a").unwrap();
        fs::write(root.join("b"), "b").unwrap();
        for refused in [
            make_file(root, "b"),
            make_folder(root, "b"),
            make_folder(root, "other"),
            copy_file(root, "deep/down/a", "b"),
            rename(root, "deep/down/a", "b"),
            // An empty folder would otherwise be replaced on Unix.
            rename(root, "deep", "other"),
        ] {
            assert_eq!(refused.unwrap_err().kind(), ErrorKind::AlreadyExists);
        }
        assert!(rename(root, "deep", "deep/down/deep").is_err());
        assert_eq!((read("b"), read("deep/down/a")), ("b".into(), "a".into()));

        rename(root, "b", "B").unwrap();
        assert_eq!(read("B"), "b");
        rename(root, "deep", "other/deep").unwrap();
        copy_file(root, "other/deep/down/a", "c").unwrap();
        assert_eq!(read("c"), "a");
        delete(root, "other").unwrap();
        assert!(!root.join("other").exists());
    }

    #[test]
    fn repositories_inside_are_left_to_git() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        make_file(root, "module/.git").unwrap();
        assert!(rename(root, "module", "other").is_err());
        assert!(delete(root, "module").is_err());
        assert!(root.join("module/.git").exists());
    }

    #[test]
    fn only_folders_without_files_are_empty() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        for folder in ["src/new", "target/debug/deps", "a/b/c", "a/d", ".git/refs"] {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        fs::write(root.join("src/a.rs"), "").unwrap();
        fs::write(root.join("target/debug/deps/x"), "").unwrap();
        let mut found = empty_folders(root, ["", "src/"], |path| path == "src/");
        found.sort();
        assert_eq!(found, ["a/b/c/", "a/d/", "src/new/"]);
    }
}
