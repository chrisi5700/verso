//! Definitions and references found by name alone.
//!
//! A language server may take minutes to load a project. Until it has, names
//! answer most questions at once.

use crate::search::{Hit, each_file, hits_in};
use crate::tree::Folder;
use regex::Regex;
use std::path::Path;
use std::sync::Arc;
use verso_core::RepoPath;
use verso_lang::Cancel;
use verso_syntax::{Language, Token};

/// A name where it is used.
pub(crate) struct Use {
    /// The project's root.
    pub root: std::path::PathBuf,
    /// The file, below the root.
    pub path: RepoPath,
    pub text: Arc<String>,
    /// The bytes of the word.
    pub word: std::ops::Range<usize>,
}

/// What a name may mean.
#[derive(Debug, Default)]
pub(crate) struct Meant {
    pub hits: Vec<Hit>,
    /// Whether there is only one, and nothing suggests that it is about
    /// something else, for example in a library.
    pub sure: bool,
}

struct Candidate {
    hit: Hit,
    owner: Option<String>,
}

impl Use {
    fn language(&self) -> Option<Language> {
        Language::for_path(&self.path.to_path()?)
    }

    fn name(&self) -> &str {
        &self.text[self.word.clone()]
    }

    /// The files in the same language, with this one first.
    fn files(&self, all: &Folder) -> Vec<RepoPath> {
        let language = self.language();
        let mut paths = Vec::new();
        all.for_each(&mut |path, _| {
            let of = path.to_path().and_then(|path| Language::for_path(&path));
            if of.is_some() && of == language {
                paths.push(path.clone());
            }
        });
        paths.sort_by_key(|path| *path != self.path);
        paths
    }

    fn whole_word(&self) -> Option<Regex> {
        let is_name = self.name().chars().all(|c| c.is_alphanumeric() || c == '_');
        let name = (is_name && !self.name().is_empty()).then(|| regex::escape(self.name()))?;
        Regex::new(&format!(r"\b{name}\b")).ok()
    }

    /// The text of a file, which is newer in the editor than on disk.
    fn text_of<'a>(&'a self, path: &RepoPath, on_disk: &'a str) -> &'a str {
        match *path == self.path {
            true => &self.text,
            false => on_disk,
        }
    }

    /// Every place with this name, except in comments.
    pub fn references(&self, all: &Folder, cancel: &Cancel) -> Vec<Hit> {
        let (Some(language), Some(word)) = (self.language(), self.whole_word()) else {
            return Vec::new();
        };
        each_file(&self.root, &self.files(all), cancel, |path, text| {
            let text = self.text_of(path, text);
            if !word.is_match(text) {
                return Vec::new();
            }
            let tokens = language.parse(text).tokens;
            let is_comment = |at: usize| {
                let next = tokens.partition_point(|(bytes, _)| bytes.end <= at);
                let token = tokens.get(next).filter(|(bytes, _)| bytes.start <= at);
                token.is_some_and(|(_, token)| *token == Token::Comment)
            };
            let found = word.find_iter(text).map(|found| found.range());
            let found = found.filter(|found| !is_comment(found.start));
            hits_in(path, false, text, found)
        })
    }

    pub fn definition(&self, all: &Folder, cancel: &Cancel) -> Meant {
        let (Some(language), Some(_)) = (self.language(), self.whole_word()) else {
            return Meant::default();
        };
        let before = self.text[..self.word.start].trim_end();
        let after = self.text[self.word.end..].trim_start();
        let member = before.ends_with('.') || before.ends_with("->");
        let qualifier = before.strip_suffix("::").map(|before| {
            let part = |c: char| !c.is_alphanumeric() && c != '_';
            before.rsplit(part).next().unwrap_or_default()
        });
        let is_type = self.name().starts_with(|c: char| c.is_uppercase());
        let is_called = after.starts_with(['(', '!']) || after.starts_with("::");
        if !(member || qualifier.is_some() || is_type || is_called) {
            // Most likely a local variable.
            return Meant::default();
        }
        let find = |path: &RepoPath, text: &str| {
            let text = self.text_of(path, text);
            if !text.contains(self.name()) {
                return Vec::new();
            }
            let found = language.definitions(text, self.name());
            let ranges = found.iter().map(|definition| definition.name.clone());
            let hits = hits_in(path, false, text, ranges);
            let owners = found.iter().map(|definition| definition.owner.clone());
            let found = hits.into_iter().zip(owners);
            found.map(|(hit, owner)| Candidate { hit, owner }).collect()
        };
        let mut found = each_file(&self.root, &self.files(all), cancel, find);
        let mut sure = !member;
        if let Some(qualifier) = qualifier {
            let fits = |candidate: &Candidate| match qualifier {
                "Self" | "self" => candidate.hit.path == self.path,
                "crate" | "super" => candidate.owner.is_none(),
                _ => {
                    candidate.owner.as_deref() == Some(qualifier)
                        || is_module(&candidate.hit.path, qualifier)
                }
            };
            // If none is left, it is most likely from a library.
            found.retain(fits);
        } else if !member {
            if language == Language::Rust {
                // The others cannot be named without their type.
                found.retain(|candidate| candidate.owner.is_none());
            }
            let here = |candidate: &Candidate| candidate.hit.path == self.path;
            if found.iter().filter(|candidate| here(candidate)).count() == 1 {
                found.retain(here);
            } else if language == Language::Rust {
                sure = found.first().is_some_and(|first| self.is_imported(first));
            }
            sure &= !self.is_variable();
        }
        Meant {
            sure: sure && found.len() == 1,
            hits: found.into_iter().map(|candidate| candidate.hit).collect(),
        }
    }

    /// Whether a variable in this file has the name too.
    fn is_variable(&self) -> bool {
        let name = regex::escape(self.name());
        let pattern = Regex::new(&format!(r"\b(let|let mut|auto)\s+{name}\b"));
        pattern.is_ok_and(|pattern| pattern.is_match(&self.text))
    }

    /// Whether a Rust file imports the name from where it was found, and not
    /// from a library that has the same name.
    fn is_imported(&self, candidate: &Candidate) -> bool {
        let name = regex::escape(self.name());
        let import = Regex::new(&format!(r"\buse\s+(\w+)::[^;]*\b{name}\b"));
        let Some(root) = import.ok().and_then(|import| {
            let found = import.captures(&self.text)?;
            Some(found[1].to_owned())
        }) else {
            return false;
        };
        let path = candidate.hit.path.to_string().replace('-', "_");
        let mut folders = path.split(['/', '\\']);
        matches!(root.as_str(), "crate" | "super" | "self") || folders.any(|part| part == root)
    }
}

/// Whether a file is what a path in the code calls `name`.
fn is_module(path: &RepoPath, name: &str) -> bool {
    let Some(path) = path.to_path() else {
        return false;
    };
    let is = |part: Option<&std::ffi::OsStr>| {
        part.is_some_and(|part| part.to_string_lossy().replace('-', "_") == name)
    };
    let folder = path.parent().and_then(Path::file_name);
    is(path.file_stem()) || is(folder) || path.components().any(|c| is(Some(c.as_os_str())))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Looks for the word at `|` in the first file. Returns where it is
    /// defined, and whether that is sure.
    fn define(files: &[(&str, &str)]) -> (Vec<String>, bool) {
        let directory = tempfile::tempdir().unwrap();
        let mut texts = files
            .iter()
            .map(|(path, text)| (*path, text.replace('|', "")));
        for (path, text) in texts.clone() {
            let path = directory.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let start = files[0].1.find('|').unwrap();
        let (path, text) = texts.next().unwrap();
        let part = |c: char| !c.is_alphanumeric() && c != '_';
        let length = text[start..].find(part).unwrap_or(text.len() - start);
        let name = Use {
            root: directory.path().to_owned(),
            path: RepoPath::new(path),
            text: Arc::new(text),
            word: start..start + length,
        };
        let paths = files.iter().map(|(path, _)| (RepoPath::new(*path), None));
        let meant = name.definition(&Folder::new(paths), &Cancel::new());
        let places = meant
            .hits
            .iter()
            .map(|hit| format!("{}:{}", hit.path, hit.line + 1));
        (places.collect(), meant.sure)
    }

    fn sure(place: &str) -> (Vec<String>, bool) {
        (vec![place.to_owned()], true)
    }

    fn maybe(places: &[&str]) -> (Vec<String>, bool) {
        (
            places.iter().map(|place| place.to_string()).collect(),
            false,
        )
    }

    #[test]
    fn one_definition_is_gone_to() {
        let b = (
            "src/b.rs",
            "pub struct Tree;\nimpl Tree {\n pub fn new() {}\n}\npub fn go() {}",
        );
        // In the same file.
        let own = ("a.rs", "fn f() { |find(1) }\nfn find(x: u8) {}");
        assert_eq!(define(&[own, b]), sure("a.rs:2"));
        // Imported, by its type or by its module.
        let used = ("src/a.rs", "use crate::b::{self, Tree};\nfn f(t: |Tree) {}");
        assert_eq!(define(&[used, b]), sure("src/b.rs:1"));
        let used = ("src/a.rs", "fn f() { Tree::|new() }");
        let other = ("src/c.rs", "struct C;\nimpl C { fn new() {} }");
        assert_eq!(define(&[used, b, other]), sure("src/b.rs:3"));
        assert_eq!(
            define(&[("src/a.rs", "fn f() { b::|go() }"), b]),
            sure("src/b.rs:5")
        );
        // Another package of the project.
        let used = ("app/src/a.rs", "use my_lib::Tree;\nfn f(t: |Tree) {}");
        let lib = ("my-lib/src/lib.rs", "pub struct Tree;");
        assert_eq!(define(&[used, lib]), sure("my-lib/src/lib.rs:1"));
        let cpp = ("a.cpp", "class Mesh;\nvoid f(|Mesh& m) {}");
        let mesh = ("mesh.h", "class Mesh { };");
        assert_eq!(define(&[cpp, mesh, b]), sure("mesh.h:1"));
    }

    #[test]
    fn what_may_be_something_else_is_only_offered() {
        let command = (
            "src/b.rs",
            "pub enum Command { A }\nimpl X { fn push(&self) {} }",
        );
        let library = "use std::process::Command;\nfn f() { |Command::new(\"x\") }";
        assert_eq!(
            define(&[("src/a.rs", library), command]),
            maybe(&["src/b.rs:1"])
        );
        // It may be a vector.
        let method = ("src/a.rs", "fn f() { list.|push(1) }");
        assert_eq!(define(&[method, command]), maybe(&["src/b.rs:2"]));
        // Not every `new` there is.
        let vector = ("src/a.rs", "fn f() { Vec::|new() }");
        let own = ("src/c.rs", "struct C;\nimpl C { fn new() {} }");
        assert_eq!(define(&[vector, own]), maybe(&[]));
        // A closure hides the function.
        let closure = ("src/a.rs", "fn f() { let go = make(); |go() }\nfn go() {}");
        assert_eq!(define(&[closure]), maybe(&["src/a.rs:2"]));
        // Nothing is said about variables.
        let variable = ("src/a.rs", "fn f(go: u8) { let x = |go; }\nfn go() {}");
        assert_eq!(define(&[variable]), maybe(&[]));
    }

    #[test]
    fn comments_of_any_language_are_passed_over() {
        let directory = tempfile::tempdir().unwrap();
        let text = "def find(): # find\n  pass\nfind()\n";
        std::fs::write(directory.path().join("a.py"), text).unwrap();
        let name = Use {
            root: directory.path().to_owned(),
            path: RepoPath::new("a.py"),
            text: Arc::new(text.to_owned()),
            word: 4..8,
        };
        let all = Folder::new([(RepoPath::new("a.py"), None)]);
        let hits = name.references(&all, &Cancel::new());
        let lines: Vec<_> = hits.iter().map(|hit| hit.line).collect();
        assert_eq!(lines, [0, 2]);
    }
}
