//! Completes paths in the message to the agent.
//!
//! `@` finds files and folders of the project by parts of their names. A path
//! that is typed is completed folder by folder, also outside the project.

use crate::palette::{name_match, pattern, score};
use crate::tree::Folder;
use nucleo_matcher::{Config, Matcher};
use std::cmp::Reverse;
use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};

const MOST: usize = 50;

/// The path in front of the caret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Writing {
    /// What a chosen path replaces.
    pub range: Range<usize>,
    /// Without the `@` or a quote before it.
    text: String,
    /// Whether it was asked for with an `@`.
    pub asked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Found {
    /// As it goes into the message. That of a folder ends in a separator.
    pub path: String,
    pub is_folder: bool,
    /// Whether it was found by its name, so that its folder is worth showing.
    pub by_name: bool,
}

fn is_separator(c: char) -> bool {
    c == '/' || cfg!(windows) && c == '\\'
}

/// Whether it can only be a path, wherever that leads.
fn is_explicit(text: &str) -> bool {
    let after = |start: &str| {
        let rest = text.strip_prefix(start);
        rest.is_some_and(|rest| rest.starts_with(is_separator))
    };
    let mut start = text.chars();
    let drive = cfg!(windows)
        && start.next().is_some_and(|c| c.is_ascii_alphabetic())
        && start.next() == Some(':')
        && start.next().is_some_and(is_separator);
    ["", "~", ".", ".."].into_iter().any(after) || drive
}

/// Finds the path that ends at the caret.
pub(crate) fn being_written(message: &str, caret: usize) -> Option<Writing> {
    let before = message.get(..caret)?;
    if message[caret..].starts_with(|c: char| c.is_alphanumeric()) {
        return None;
    }
    let line = before.rfind('\n').map_or(0, |end| end + 1);
    let quotes = before[line..].matches('"').count();
    if quotes % 2 == 1 {
        // Such a path may have spaces in it.
        let quote = before.rfind('"')?;
        let text = &before[quote + 1..];
        if is_explicit(text) {
            return Some(Writing {
                range: quote..caret,
                text: text.to_owned(),
                asked: false,
            });
        }
    }
    let spaces = before.char_indices().rev().find(|(_, c)| c.is_whitespace());
    let word = spaces.map_or(0, |(at, c)| at + c.len_utf8());
    let text = before[word..].trim_start_matches(['(', '[', '<', '`', '\'', '"']);
    let range = caret - text.len()..caret;
    let (text, asked) = match text.strip_prefix('@') {
        Some(name) => (name, true),
        None => (text, false),
    };
    // A slash alone is more often just that.
    let typed = text.contains(is_separator) && text.len() > 1;
    (asked || typed).then(|| Writing {
        range,
        text: text.to_owned(),
        asked,
    })
}

impl Writing {
    /// What it may become. This reads a folder or goes through all files.
    pub fn complete(&self, root: &Path, files: Option<&Folder>) -> Vec<Found> {
        if self.asked && !is_explicit(&self.text) {
            files.map_or(Vec::new(), |files| by_name(files, &self.text))
        } else {
            self.in_folder(root).unwrap_or_default()
        }
    }

    fn in_folder(&self, root: &Path) -> Option<Vec<Found>> {
        let end = self.text.rfind(is_separator)? + 1;
        let (folder, name) = self.text.split_at(end);
        let separator = &folder[end - 1..];
        let place = match folder.strip_prefix('~') {
            Some(rest) if rest.starts_with(is_separator) => {
                dirs::home_dir()?.join(rest.trim_start_matches(is_separator))
            }
            _ => root.join(folder),
        };
        let name = name.to_lowercase();
        let mut found = Vec::new();
        for entry in std::fs::read_dir(place).ok()?.flatten() {
            let Ok(own) = entry.file_name().into_string() else {
                continue;
            };
            // Hidden files are listed only for a dot, and nothing else is then.
            if own.starts_with('.') != name.starts_with('.') {
                continue;
            }
            let lower = own.to_lowercase();
            if let Some(at) = lower.find(&name) {
                found.push((at > 0, lower, own, entry));
            }
        }
        found.sort_unstable_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
        let found = found.into_iter().map(|(inside, _, own, entry)| {
            let is_folder = match entry.file_type() {
                Ok(kind) if kind.is_symlink() => entry.path().is_dir(),
                kind => kind.is_ok_and(|kind| kind.is_dir()),
            };
            let end = if is_folder { separator } else { "" };
            let path = format!("{folder}{own}{end}");
            let found = Found {
                path,
                is_folder,
                by_name: false,
            };
            (inside, found)
        });
        let mut found: Vec<_> = found.collect();
        found.sort_by_key(|(inside, found)| (*inside, !found.is_folder));
        found.truncate(MOST);
        Some(found.into_iter().map(|(_, found)| found).collect())
    }

    /// The text for the message, which the caret ends up behind.
    pub fn replacement(&self, found: &Found) -> String {
        let path = &found.path;
        let spaces = path.contains(char::is_whitespace);
        match (spaces, found.is_folder) {
            (false, false) => format!("{path} "),
            (true, false) => format!("\"{path}\" "),
            // More of the path may follow.
            (false, true) => path.clone(),
            (true, true) if is_explicit(path) => format!("\"{path}"),
            (true, true) => format!("\"./{path}"),
        }
    }
}

/// Files and folders of the project, the best first.
fn by_name(files: &Folder, query: &str) -> Vec<Found> {
    let mut matcher = Matcher::new(Config::DEFAULT.match_paths());
    let (pattern, query) = (pattern(query), query.to_lowercase());
    let mut found = Vec::new();
    let mut folders = HashSet::new();
    files.for_each(&mut |path, changed| {
        let path = path.to_string();
        for (slash, _) in path.rmatch_indices('/') {
            if !folders.insert(path[..slash].to_owned()) {
                // The ones around it are there as well.
                break;
            }
        }
        if let Some(score) = score(&pattern, &path, &mut matcher) {
            let rank = (name_match(&path, &query), score, changed);
            found.push((Reverse(rank), path.len(), path, false));
        }
    });
    for path in folders {
        if let Some(score) = score(&pattern, &path, &mut matcher) {
            let rank = (name_match(&path, &query), score, false);
            found.push((Reverse(rank), path.len(), path, true));
        }
    }
    found.sort_unstable();
    found.truncate(MOST);
    let found = found.into_iter().map(|(_, _, path, is_folder)| Found {
        path: if is_folder { path + "/" } else { path },
        is_folder,
        by_name: true,
    });
    found.collect()
}

/// A finished search.
#[derive(Default)]
pub(crate) struct Completion {
    pub writing: Option<Writing>,
    pub found: Vec<Found>,
    /// Whether one of them is marked. A path that is typed can be sent as it
    /// is, so there it takes an arrow key.
    pub marked: bool,
}

pub(crate) struct Search {
    pub writing: Writing,
    pub root: PathBuf,
    pub files: Option<std::sync::Arc<Folder>>,
}

impl Search {
    pub fn run(self) -> Completion {
        let mut found = self.writing.complete(&self.root, self.files.as_deref());
        // Nothing is left to complete.
        found.retain(|found| found.path != self.writing.text);
        Completion {
            marked: self.writing.asked,
            writing: Some(self.writing),
            found,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use verso_core::RepoPath;

    fn written(message: &str) -> Option<String> {
        being_written(message, message.len()).map(|writing| writing.text)
    }

    #[test]
    fn paths_are_told_from_other_text() {
        for (message, path) in [
            ("look at ~/Down", "~/Down"),
            ("look at (src/ma", "src/ma"),
            ("@ma", "ma"),
            ("read \"~/My Files/a", "~/My Files/a"),
            ("he said \"see src/a", "src/a"),
            ("two\n../other/", "../other/"),
        ] {
            assert_eq!(written(message).as_deref(), Some(path), "{message}");
        }
        for message in ["", "plain", "me@example.org", "a / b /", "src/a.rs ", "/"] {
            assert_eq!(written(message), None, "{message}");
        }
        // Not in the middle of a word.
        assert_eq!(being_written("src/main", 5), None);
    }

    #[test]
    fn typed_paths_are_completed_from_disk() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("here");
        for folder in ["here/src/Deep er", "here/src/.hidden", "there"] {
            std::fs::create_dir_all(directory.path().join(folder)).unwrap();
        }
        std::fs::write(root.join("src/a_deed.rs"), "").unwrap();
        std::fs::write(root.join("src/default.rs"), "").unwrap();
        let complete = |message: &str| {
            let writing = being_written(message, message.len()).unwrap();
            let found = writing.complete(&root, None).into_iter();
            let texts = found.map(|found| writing.replacement(&found));
            texts.collect::<Vec<_>>()
        };
        assert_eq!(
            complete("src/de"),
            ["\"./src/Deep er/", "src/default.rs ", "src/a_deed.rs "]
        );
        assert_eq!(complete("src/."), ["src/.hidden/"]);
        assert_eq!(complete("@../th"), ["../there/"]);
        assert!(complete("and/or").is_empty());
        let full = format!("{}/th", directory.path().display());
        assert_eq!(complete(&full), [format!("{full}ere/")]);
    }

    #[test]
    fn files_and_folders_are_found_by_name() {
        let paths = ["src/map/git.rs", "src/map.rs", "docs/roadmap.md"];
        let files = Folder::new(paths.map(|path| (RepoPath::new(path), None)));
        let found = by_name(&files, "map").into_iter().map(|found| found.path);
        let found: Vec<_> = found.collect();
        assert_eq!(found[..2], ["src/map/", "src/map.rs"]);
        assert!(found.contains(&"docs/roadmap.md".to_owned()));
    }
}
