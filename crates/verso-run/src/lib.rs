//! What a project can build, run and test. Each build system is described by
//! one [`System`]; the rest of Verso only knows [`Task`]s.
//!
//! A new one, such as for Go, implements that trait and joins
//! [`SYSTEMS`].

mod cargo;
mod cmake;
mod debug;
mod output;
mod presets;
mod process;
mod python;
mod visual_studio;

pub use debug::Program;
pub use output::{Place, place};
pub use process::run;

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use verso_core::background_command;

/// Every build system that is known.
const SYSTEMS: &[&dyn System] = &[&cargo::Cargo, &cmake::CMake, &python::Python];

/// Folders that hold what was made or fetched instead of projects.
const SKIPPED: &[&str] = &["target", "build", "out", "node_modules", "vendor"];

/// One build system. Its functions may start programs and take seconds.
pub trait System: Sync {
    /// The files that mark the folder of a project. One of them is enough.
    fn markers(&self) -> &'static [&'static str];

    /// Whether it builds or runs files with this extension.
    fn reads(&self, extension: &str) -> bool;

    /// Whether a file can only be run inside a project.
    fn needs_project(&self) -> bool {
        true
    }

    fn name(&self) -> &'static str;

    /// The ways in which the project can be built, such as Debug and Release.
    /// `mode` is the one that was chosen, if any.
    fn modes(&self, folder: &Path, mode: Option<&str>) -> Result<Modes, String>;

    /// Everything there is to run in the project in `folder`.
    fn tasks(&self, folder: &Path, mode: Option<&str>) -> Result<Vec<Task>, String>;

    /// Runs what one place in the code of a project is about.
    fn task_at(&self, folder: &Path, spot: &Spot, mode: Option<&str>) -> Result<Task, String>;

    /// What has to run once before a mode can be used, if anything.
    fn prepare(&self, _folder: &Path, _mode: &str) -> Option<Task> {
        None
    }

    /// Whether projects are configured before they are built.
    fn configures(&self) -> bool {
        false
    }

    /// Configures the project again. `anew` forgets what was found out before,
    /// such as the compiler.
    fn configure(&self, _folder: &Path, _mode: Option<&str>, _anew: bool) -> Result<Task, String> {
        Err(format!("{} has nothing to configure.", self.name()))
    }

    /// The language of the programs, as debuggers call it.
    fn language(&self) -> &'static str;

    /// The steps of a task that only build what it runs.
    fn build_only(&self, task: &Task) -> Vec<Step>;

    /// What a task runs once that is built.
    fn programs(&self, task: &Task) -> Result<Vec<Program>, String>;

    /// Reads the result of one test from a line of output.
    fn outcome(&self, line: &str) -> Option<Outcome>;
}

/// The chosen mode of each project, by [`Choice::project`].
pub type Chosen = BTreeMap<String, String>;

/// One way to build a project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mode {
    /// Stays the same between runs of Verso.
    pub id: String,
    pub name: String,
}

pub struct Modes {
    /// What this build system calls them.
    pub word: &'static str,
    pub all: Vec<Mode>,
    /// The one in use. Without a choice it can be unknown.
    pub current: Option<String>,
}

/// The modes of one project, for the reader to choose from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub project: String,
    /// Such as "Preset".
    pub title: String,
    pub modes: Vec<Mode>,
    pub current: Option<String>,
    /// Whether it is configured before it is built.
    pub configures: bool,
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
    /// Takes one command after the other.
    Shell,
}

/// Something to run, which can take several steps.
#[derive(Clone)]
pub struct Task {
    pub name: String,
    /// Tells it from others with the same name.
    pub detail: String,
    /// The mode it is built in, unless that goes without saying.
    pub mode: String,
    pub kind: Kind,
    pub steps: Vec<Step>,
    /// The place in the code it was made for.
    pub spot: Option<Spot>,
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
    /// The target that Visual Studio's compiler has to be set up for, such as
    /// `x64`. It means nothing outside Windows.
    pub visual_studio: Option<String>,
    /// An empty file to make first, which asks the program to write down what
    /// it finds out.
    pub asks: Option<PathBuf>,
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

    /// What tells it from others, in words.
    pub fn about(&self) -> String {
        let parts = [&self.detail[..], &self.mode];
        let parts = parts.into_iter().filter(|part| !part.is_empty());
        parts.collect::<Vec<_>>().join(", ")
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
            mode: String::new(),
            kind: Kind::Custom,
            steps: vec![Step::new(shell, [flag, command], folder, heavy)],
            spot: None,
            system: None,
        }
    }
}

/// The shell to start if the settings name none.
fn default_shell() -> String {
    if cfg!(windows) {
        return "powershell.exe".into();
    }
    let shell = std::env::var("SHELL").ok();
    let shell = shell.filter(|shell| !shell.is_empty());
    shell.unwrap_or_else(|| "/bin/sh".into())
}

impl Task {
    /// A shell to type commands into. An empty program stands for the one of
    /// this system.
    pub fn shell(program: &str, arguments: &[String], folder: &Path) -> Self {
        let program = match program.is_empty() {
            true => default_shell(),
            false => program.to_owned(),
        };
        let name = Path::new(&program).file_stem();
        Self {
            name: name.map_or("Shell".into(), |name| name.to_string_lossy().into()),
            detail: String::new(),
            mode: String::new(),
            kind: Kind::Shell,
            steps: vec![Step::new(&program, arguments, folder, false)],
            spot: None,
            system: None,
        }
    }
}

impl fmt::Debug for Task {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let steps: Vec<_> = self.steps.iter().map(Step::to_string).collect();
        write!(
            f,
            "{} ({}): {}",
            self.name,
            self.about(),
            steps.join(" && ")
        )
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
            visual_studio: None,
            asks: None,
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
            let mut markers = system.markers().iter();
            markers.any(|marker| folder.join(marker).is_file())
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

/// The languages of the projects, as debuggers call them.
pub fn languages(root: &Path) -> Vec<&'static str> {
    let mut languages = Vec::new();
    for (system, _) in projects(root) {
        if !languages.contains(&system.language()) {
            languages.push(system.language());
        }
    }
    languages
}

/// The name under which the mode of a project is kept.
fn key(root: &Path, system: &dyn System, folder: &Path) -> String {
    let below = folder.strip_prefix(root).unwrap_or(folder);
    match below.as_os_str().is_empty() {
        true => system.name().to_owned(),
        false => format!("{} ({})", below.display(), system.name()),
    }
}

fn mode<'a>(
    root: &Path,
    system: &dyn System,
    folder: &Path,
    chosen: &'a Chosen,
) -> Option<&'a str> {
    chosen.get(&key(root, system, folder)).map(|mode| &mode[..])
}

/// The modes that the projects can be built in.
pub fn choices(root: &Path, chosen: &Chosen) -> Vec<Choice> {
    let projects = projects(root);
    let several = projects.len() > 1;
    let choices = projects.into_iter().filter_map(|(system, folder)| {
        // What is wrong is told where its tasks are listed.
        let modes = system.modes(&folder, mode(root, system, &folder, chosen));
        let Modes { word, all, current } = modes.ok()?;
        let project = key(root, system, &folder);
        Some(Choice {
            title: match several {
                true => format!("{word}: {project}"),
                false => word.to_owned(),
            },
            project,
            modes: all,
            current,
            configures: system.configures(),
        })
    });
    choices.filter(|choice| !choice.modes.is_empty()).collect()
}

/// What has to run once before the chosen mode of a project can be used.
pub fn prepare(root: &Path, project: &str, chosen: &Chosen) -> Option<Task> {
    let mut projects = projects(root).into_iter();
    let (system, folder) =
        projects.find(|(system, folder)| key(root, *system, folder) == project)?;
    system.prepare(&folder, chosen.get(project)?)
}

/// Configures the first project in a mode that was chosen but is not ready.
pub fn unprepared(root: &Path, chosen: &Chosen) -> Option<Task> {
    projects(root)
        .into_iter()
        .find_map(|(system, folder)| system.prepare(&folder, mode(root, system, &folder, chosen)?))
}

/// Configures all projects that need it in the modes chosen now.
pub fn configure(root: &Path, chosen: &Chosen, anew: bool) -> Result<Vec<Task>, String> {
    let projects = projects(root).into_iter();
    projects
        .filter(|(system, _)| system.configures())
        .map(|(system, folder)| {
            system.configure(&folder, mode(root, system, &folder, chosen), anew)
        })
        .collect()
}

/// The same thing to run in the modes that are chosen now.
pub fn again(root: &Path, task: &Task, chosen: &Chosen) -> Result<Task, String> {
    if task.system.is_none() {
        return Ok(task.clone());
    }
    if let Some(spot) = &task.spot {
        return task_at(root, spot, chosen);
    }
    let folder = |task: &Task| task.steps.first().map(|step| step.folder.clone());
    let (tasks, problems) = tasks(root, chosen);
    let same = tasks.into_iter().filter(|other| {
        other.name == task.name && other.kind == task.kind && folder(other) == folder(task)
    });
    // The details can name the mode, such as a preset for tests.
    let same = same.max_by_key(|other| other.detail == task.detail);
    same.ok_or_else(|| match &problems[..] {
        [] => format!(
            "\"{}\" does not exist in this mode, or the mode is not configured yet.",
            task.name
        ),
        problems => problems.join("\n"),
    })
}

/// Everything there is to run, and what kept some of it from being found.
pub fn tasks(root: &Path, chosen: &Chosen) -> (Vec<Task>, Vec<String>) {
    let (mut tasks, mut problems) = (Vec::new(), Vec::new());
    for (system, folder) in projects(root) {
        match system.tasks(&folder, mode(root, system, &folder, chosen)) {
            Ok(found) => tasks.extend(found),
            Err(problem) => problems.push(problem),
        }
    }
    (tasks, problems)
}

/// Finds out how to run a place in the code.
pub fn task_at(root: &Path, spot: &Spot, chosen: &Chosen) -> Result<Task, String> {
    let extension = spot.path.extension().unwrap_or_default();
    let extension = extension.to_string_lossy();
    let reads = |system: &&dyn System| system.reads(&extension);
    let mut projects = projects(root).into_iter();
    let project = projects.find(|(system, folder)| reads(system) && spot.path.starts_with(folder));
    let system = SYSTEMS.iter().copied().find(reads);
    let system = system.ok_or("Verso does not know how to run this file.")?;
    let alone = || (!system.needs_project()).then(|| (system, root.to_owned()));
    let (system, folder) = project.or_else(alone).ok_or_else(|| {
        let marker = system.markers().first().unwrap_or(&"");
        format!("There is no {marker} at the top of this project.")
    })?;
    let mut task = system.task_at(&folder, spot, mode(root, system, &folder, chosen))?;
    task.spot = Some(spot.clone());
    Ok(task)
}

/// Runs a program that answers a question, and returns what it says.
fn ask(program: &str, arguments: &[&str], folder: &Path) -> Result<Vec<u8>, String> {
    ask_step(&Step::new(
        program,
        arguments.iter().copied(),
        folder,
        false,
    ))
}

fn ask_step(step: &Step) -> Result<Vec<u8>, String> {
    let program = &step.program;
    process::ask(step)?;
    let mut command = background_command(program);
    process::set_up(&mut command, step);
    let output = command.output();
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
