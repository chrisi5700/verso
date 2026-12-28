//! What a debugger has to start, as tools such as `cargo test` hide it.

use crate::{Step, Task};
use object::{Object, ObjectSection};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// A program that was built and can be debugged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    /// For people.
    pub name: String,
    /// Empty if there is a module instead.
    pub path: PathBuf,
    /// What an interpreter finds by its name instead of a path.
    pub module: Option<String>,
    pub arguments: Vec<String>,
    pub folder: PathBuf,
    /// What is set besides everything that Verso has itself.
    pub environment: BTreeMap<String, String>,
}

impl Program {
    /// Whether the debugger can tell which code it was made from. `None` if
    /// that is unknown.
    pub fn has_symbols(&self) -> Option<bool> {
        let bytes = std::fs::read(&self.path).ok()?;
        let file = object::File::parse(&*bytes).ok()?;
        let near = file.gnu_debuglink().ok().flatten().is_some()
            || file.pdb_info().ok().flatten().is_some()
            // On macOS it stays in the files that were linked.
            || !file.object_map().objects().is_empty();
        let mut names = [".debug_info", ".zdebug_info", "__debug_info"].iter();
        let inside = names.any(|name| {
            let section = file.section_by_name(name);
            section.is_some_and(|section| section.size() > 0)
        });
        Some(near || inside)
    }
}

impl Task {
    /// The language it is debugged in, if it can be.
    pub fn language(&self) -> Option<&'static str> {
        use crate::Kind;
        let runs = matches!(self.kind, Kind::Program | Kind::Tests);
        self.system.filter(|_| runs).map(|system| system.language())
    }

    /// The steps that have to run before it can be debugged.
    pub fn steps_before_debugging(&self) -> Vec<Step> {
        let system = self.system;
        system.map_or(Vec::new(), |system| system.build_only(self))
    }

    /// What it then runs, one after the other. This asks other programs and
    /// takes a moment.
    pub fn programs(&self) -> Result<Vec<Program>, String> {
        let system = self.system.ok_or("This cannot be debugged.")?;
        let programs = system.programs(self)?;
        match programs.is_empty() {
            true => Err("There is nothing to debug in it.".into()),
            false => Ok(programs),
        }
    }
}

/// Where a system looks for libraries, with some folders before the others.
pub(crate) fn library_paths(folders: &[&Path]) -> Option<(String, String)> {
    let name = if cfg!(windows) {
        "PATH"
    } else if cfg!(target_os = "macos") {
        "DYLD_FALLBACK_LIBRARY_PATH"
    } else {
        "LD_LIBRARY_PATH"
    };
    let earlier = std::env::var_os(name).unwrap_or_default();
    let folders = folders.iter().map(|folder| folder.to_path_buf());
    let earlier = std::env::split_paths(&earlier).filter(|path| !path.as_os_str().is_empty());
    let all = std::env::join_paths(folders.chain(earlier)).ok()?;
    Some((name.to_owned(), all.into_string().ok()?))
}
