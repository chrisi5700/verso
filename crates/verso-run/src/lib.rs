//! What a project can build, run and test. Each build system is described by
//! one [`System`]; the rest of Verso only knows [`Task`]s.
//!
//! A new one, such as for Python, implements that trait and joins
//! [`SYSTEMS`].

mod cargo;
mod cmake;
mod output;
mod process;

pub use output::{Place, place};
pub use process::{Control, run};

use std::fmt;
use std::path::{Path, PathBuf};
use verso_core::background_command;

/// Every build system that is known.
const SYSTEMS: &[&dyn System] = &[&cargo::Cargo, &cmake::CMake];

/// Folders that hold what was made or fetched instead of projects.
const SKIPPED: &[&str] = &["target", "build", "out", "node_modules", "vendor"];

/// One build system. Its functions may start programs and take seconds.
pub trait System: Sync {
    /// The file that marks the folder of a project.
    fn marker(&self) -> &'static str;

    /// Everything there is to run in the project in `folder`.
    fn tasks(&self, folder: &Path) -> Result<Vec<Task>, String>;

    /// Runs what one place in the code of a project is about.
    fn task_at(&self, folder: &Path, spot: &Spot) -> Result<Task, String>;

    /// Reads the result of one test from a line of output.
    fn outcome(&self, line: &str) -> Option<Outcome>;
}

/// A place in the code that can be run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spot {
    /// The full path of the file.
    pub path: PathBuf,
    pub what: What,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum What {
    /// The start of a program.
    Main,
    /// One test, by its name within the file.
    Test(String),
    /// All tests below this name within the file.
    Tests(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Program,
    Tests,
    Build,
    /// Typed by the reader.
    Custom,
}

/// Something to run, which can take several steps.
#[derive(Clone)]
pub struct Task {
    pub name: String,
    /// Tells it from others with the same name.
    pub detail: String,
    pub kind: Kind,
    pub steps: Vec<Step>,
    /// Reads the output.
    pub system: Option<&'static dyn System>,
}

/// One program to start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub program: String,
    pub arguments: Vec<String>,
    pub folder: PathBuf,
    /// Whether it keeps the whole computer busy, as builds and tests do. A
    /// program that was built may run for hours and does not.
    pub heavy: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub name: String,
    pub passed: bool,
}

impl Task {
    /// Whether both are the same thing to run.
    pub fn is(&self, other: &Self) -> bool {
        self.steps == other.steps
    }

    /// A command for the shell of this system.
    pub fn custom(command: &str, folder: &Path, heavy: bool) -> Self {
        let (shell, flag) = match cfg!(windows) {
            true => ("cmd", "/C"),
            false => ("sh", "-c"),
        };
        Self {
            name: command.to_owned(),
            detail: String::new(),
            kind: Kind::Custom,
            steps: vec![Step::new(shell, [flag, command], folder, heavy)],
            system: None,
        }
    }
}

impl fmt::Debug for Task {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let steps: Vec<_> = self.steps.iter().map(Step::to_string).collect();
        write!(f, "{} ({}): {}", self.name, self.detail, steps.join(" && "))
    }
}

impl Step {
    fn new<A: Into<String>>(
        program: &str,
        arguments: impl IntoIterator<Item = A>,
        folder: &Path,
        heavy: bool,
    ) -> Self {
        Self {
            program: program.to_owned(),
            arguments: arguments.into_iter().map(Into::into).collect(),
            folder: folder.to_owned(),
            heavy,
        }
    }
}

/// As it would be typed, to be read and not to be run.
impl fmt::Display for Step {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let ("sh" | "cmd", [_, command]) = (&self.program[..], &self.arguments[..]) {
            return f.write_str(command);
        }
        f.write_str(&self.program)?;
        for argument in &self.arguments {
            match argument.is_empty() || argument.contains(|c: char| c.is_whitespace()) {
                true => write!(f, " \"{argument}\"")?,
                false => write!(f, " {argument}")?,
            }
        }
        Ok(())
    }
}

/// The projects at `root` or directly below it.
fn projects(root: &Path) -> Vec<(&'static dyn System, PathBuf)> {
    let used = |folder: &Path| {
        let folder = folder.to_owned();
        let used = SYSTEMS.iter().filter(move |system| {
            // A file, and not a folder with this name.
            folder.join(system.marker()).is_file()
        });
        used.copied()
    };
    let mut found: Vec<_> = used(root).map(|system| (system, root.to_owned())).collect();
    if found.is_empty() {
        let folders = std::fs::read_dir(root).into_iter().flatten().flatten();
        let mut folders: Vec<_> = folders
            .filter(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                !name.starts_with('.') && !SKIPPED.contains(&&*name)
            })
            .map(|entry| entry.path())
            .collect();
        folders.sort();
        for folder in folders {
            found.extend(used(&folder).map(|system| (system, folder.clone())));
        }
    }
    found
}

/// Everything there is to run, and what kept some of it from being found.
pub fn tasks(root: &Path) -> (Vec<Task>, Vec<String>) {
    let (mut tasks, mut problems) = (Vec::new(), Vec::new());
    for (system, folder) in projects(root) {
        match system.tasks(&folder) {
            Ok(found) => tasks.extend(found),
            Err(problem) => problems.push(problem),
        }
    }
    (tasks, problems)
}

/// Finds out how to run a place in the code.
pub fn task_at(root: &Path, spot: &Spot) -> Result<Task, String> {
    let rust = spot.path.extension().is_some_and(|e| e == "rs");
    let marker = if rust { "Cargo.toml" } else { "CMakeLists.txt" };
    let mut projects = projects(root).into_iter();
    let project = projects
        .find(|(system, folder)| system.marker() == marker && spot.path.starts_with(folder));
    let (system, folder) =
        project.ok_or_else(|| format!("There is no {marker} at the top of this project."))?;
    system.task_at(&folder, spot)
}

/// Runs a program that answers a question, and returns what it says.
fn ask(program: &str, arguments: &[&str], folder: &Path) -> Result<Vec<u8>, String> {
    let mut command = background_command(program);
    process::clean(&mut command);
    let output = command.args(arguments).current_dir(folder).output();
    let output = output.map_err(|error| format!("Could not start {program}: {error}"))?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    let words = String::from_utf8_lossy(&output.stderr);
    Err(match words.trim() {
        "" => format!("{program} failed without saying why."),
        words => words.to_owned(),
    })
}

fn read_json(bytes: &[u8], program: &str) -> Result<serde_json::Value, String> {
    serde_json::from_slice(bytes).map_err(|error| format!("Could not read {program}: {error}"))
}
