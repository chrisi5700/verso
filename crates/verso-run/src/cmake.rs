//! C and C++ projects that use CMake. What there is to build comes from its
//! file API, and the tests from CTest, whatever framework they are written
//! with.

use crate::{Kind, Outcome, Spot, Step, System, Task, What, ask, read_json};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub struct CMake;

/// A folder that CMake builds in.
struct Build {
    folder: PathBuf,
    /// Debug or Release, for example. Some generators have several at once.
    configurations: Vec<Configuration>,
}

struct Configuration {
    name: String,
    targets: Vec<Target>,
}

struct Target {
    name: String,
    /// Where the program will be, if it is one.
    program: Option<PathBuf>,
    /// The full paths of its files.
    sources: Vec<PathBuf>,
}

/// Finds the folder that was used last among the usual places.
fn build_folder(project: &Path) -> Option<PathBuf> {
    let below = |folder: &Path| {
        let entries = fs::read_dir(folder).into_iter().flatten().flatten();
        let folders = entries.map(|entry| entry.path());
        folders.filter(|path| path.is_dir()).collect::<Vec<_>>()
    };
    let near = below(project);
    let is_build = |folder: &&PathBuf| {
        let name = folder.file_name().unwrap_or_default().to_string_lossy();
        name.contains("build") || name == "out"
    };
    let deeper: Vec<_> = near
        .iter()
        .filter(is_build)
        .flat_map(|f| below(f))
        .collect();
    // Visual Studio puts them into `out/build/<name>`.
    let deepest: Vec<_> = deeper
        .iter()
        .filter(is_build)
        .flat_map(|f| below(f))
        .collect();
    let source = project.canonicalize().ok()?;
    let used = |folder: &PathBuf| -> Option<SystemTime> {
        let cache = folder.join("CMakeCache.txt");
        let text = fs::read_to_string(&cache).ok()?;
        let mut lines = text.lines();
        let home = lines.find_map(|line| line.strip_prefix("CMAKE_HOME_DIRECTORY:INTERNAL="))?;
        // Not one of a library that is built along.
        let same = Path::new(home)
            .canonicalize()
            .is_ok_and(|home| home == source);
        let changed = fs::metadata(cache).and_then(|data| data.modified()).ok()?;
        same.then_some(changed)
    };
    let all = near.into_iter().chain(deeper).chain(deepest);
    let used = all.filter_map(|folder| Some((used(&folder)?, folder)));
    used.max().map(|(_, folder)| folder)
}

/// The latest answer of the file API.
fn index(folder: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(folder.join(".cmake/api/v1/reply")).ok()?;
    let paths = entries.flatten().map(|entry| entry.path());
    let is_index = |path: &PathBuf| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        name.starts_with("index-")
    };
    paths.filter(is_index).max()
}

fn read(path: &Path) -> Result<Value, String> {
    let bytes = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    read_json(&bytes, "what CMake says")
}

impl Build {
    fn read(project: &Path) -> Result<Option<Self>, String> {
        let Some(folder) = build_folder(project) else {
            return Ok(None);
        };
        const CLIENT: &str = "client-verso";
        let query = folder.join(".cmake/api/v1/query").join(CLIENT);
        let kind = "codemodel-v2";
        let answered = |index: &Value| {
            let file = &index["reply"][CLIENT][kind]["jsonFile"];
            file.as_str().map(str::to_owned)
        };
        let known = index(&folder).and_then(|index| answered(&read(&index).ok()?));
        let model = match known {
            Some(model) => model,
            None => {
                // It answers when it configures the next time.
                let asked = fs::create_dir_all(&query);
                asked
                    .and_then(|()| fs::write(query.join(kind), ""))
                    .map_err(|error| format!("{}: {error}", query.display()))?;
                ask("cmake", &["."], &folder)?;
                let index = index(&folder).ok_or("CMake did not say what it builds.")?;
                answered(&read(&index)?).ok_or("CMake did not say what it builds.")?
            }
        };
        let replies = folder.join(".cmake/api/v1/reply");
        let model = read(&replies.join(model))?;
        let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        let source = PathBuf::from(text(&model["paths"]["source"]));
        let mut configurations = Vec::new();
        for configuration in list(&model["configurations"]) {
            let mut targets = Vec::new();
            for target in list(&configuration["targets"]) {
                let target = read(&replies.join(text(&target["jsonFile"])))?;
                let program = text(&target["type"]) == "EXECUTABLE";
                let program = program.then(|| folder.join(text(&target["artifacts"][0]["path"])));
                let sources = list(&target["sources"]);
                let sources = sources.iter().map(|s| source.join(text(&s["path"])));
                targets.push(Target {
                    name: text(&target["name"]),
                    program,
                    sources: sources.collect(),
                });
            }
            configurations.push(Configuration {
                name: text(&configuration["name"]),
                targets,
            });
        }
        Ok(Some(Self {
            folder,
            configurations,
        }))
    }

    /// Builds one target, or everything.
    fn build(&self, configuration: &str, target: Option<&str>, project: &Path) -> Step {
        let mut arguments = vec!["--build".into(), self.shown(project)];
        if !configuration.is_empty() {
            arguments.extend(["--config".into(), configuration.to_owned()]);
        }
        if let Some(target) = target {
            arguments.extend(["--target".into(), target.to_owned()]);
        }
        // Without a number, Make would start everything at once.
        let jobs = std::thread::available_parallelism().map_or(4, |jobs| jobs.get());
        arguments.extend(["--parallel".into(), jobs.to_string()]);
        Step::new("cmake", arguments, project, true)
    }

    fn test(&self, configuration: &str, only: Option<String>, project: &Path) -> Step {
        let mut arguments = vec!["--test-dir".into(), self.shown(project)];
        if !configuration.is_empty() {
            arguments.extend(["-C".into(), configuration.to_owned()]);
        }
        arguments.push("--output-on-failure".into());
        if let Some(only) = only {
            arguments.extend(["-R".into(), only, "--no-tests=error".into()]);
        }
        Step::new("ctest", arguments, project, true)
    }

    fn shown(&self, project: &Path) -> String {
        let short = self.folder.strip_prefix(project).unwrap_or(&self.folder);
        short.display().to_string()
    }

    fn program(&self, configuration: &str, target: &Target, project: &Path) -> Option<Task> {
        let program = target.program.as_ref()?.display().to_string();
        let none: [&str; 0] = [];
        Some(Task {
            name: format!("Run {}", target.name),
            detail: configuration.to_owned(),
            kind: Kind::Program,
            steps: vec![
                self.build(configuration, Some(&target.name), project),
                Step::new(&program, none, project, false),
            ],
            system: Some(&CMake),
        })
    }
}

/// CTest takes a pattern, in which these mean something.
fn escape(name: &str) -> String {
    let mut escaped = String::new();
    for c in name.chars() {
        if r"\^$.[]|()*+?".contains(c) {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

const NOT_CONFIGURED: &str =
    "This project has no build folder yet. Choose \"Configure\" in the list of what to run.";

impl System for CMake {
    fn marker(&self) -> &'static str {
        "CMakeLists.txt"
    }

    fn tasks(&self, folder: &Path) -> Result<Vec<Task>, String> {
        let task = |name: &str, detail: &str, kind, steps| Task {
            name: name.to_owned(),
            detail: detail.to_owned(),
            kind,
            steps,
            system: Some(&CMake),
        };
        let configure = |name: &str, new: bool| {
            let mut arguments = vec!["-S", ".", "-B", name];
            if new {
                // Most generators would leave out what a debugger needs.
                arguments.push("-DCMAKE_BUILD_TYPE=Debug");
            }
            let step = Step::new("cmake", arguments, folder, true);
            task("Configure", "cmake", Kind::Build, vec![step])
        };
        let Some(build) = Build::read(folder)? else {
            return Ok(vec![configure("build", true)]);
        };
        let mut tasks = Vec::new();
        for Configuration { name, targets } in &build.configurations {
            let programs = targets.iter();
            tasks.extend(programs.filter_map(|target| build.program(name, target, folder)));
            let everything = build.build(name, None, folder);
            let steps = vec![everything.clone(), build.test(name, None, folder)];
            tasks.push(task("All tests", name, Kind::Tests, steps));
            tasks.push(task(
                "Build everything",
                name,
                Kind::Build,
                vec![everything],
            ));
        }
        tasks.push(configure(&build.shown(folder), false));
        Ok(tasks)
    }

    fn task_at(&self, folder: &Path, spot: &Spot) -> Result<Task, String> {
        let build = Build::read(folder)?.ok_or(NOT_CONFIGURED)?;
        let configuration = build.configurations.first().ok_or(NOT_CONFIGURED)?;
        let path = spot.path.canonicalize().unwrap_or(spot.path.clone());
        let same = |source: &PathBuf| {
            *source == path || source.canonicalize().is_ok_and(|source| source == path)
        };
        let mut targets = configuration.targets.iter();
        let target = targets.find(|target| target.sources.iter().any(same));
        let name = match &spot.what {
            What::Main => {
                let target = target.ok_or("No target of CMake contains this file.")?;
                let program = build.program(&configuration.name, target, folder);
                return program.ok_or("CMake does not build a program from this file.".into());
            }
            What::Test(name) | What::Tests(name) => name,
        };
        // Tests with parameters have something before and after the name.
        let only = format!("(^|/){}($|/)", escape(name));
        let target = target.map(|target| &target.name[..]);
        Ok(Task {
            name: name.clone(),
            detail: target.unwrap_or_default().to_owned(),
            kind: Kind::Tests,
            steps: vec![
                build.build(&configuration.name, target, folder),
                build.test(&configuration.name, Some(only), folder),
            ],
            system: Some(&CMake),
        })
    }

    fn outcome(&self, line: &str) -> Option<Outcome> {
        // Such as " 1/12 Test  #3: name .......   Passed    0.01 sec".
        let (before, rest) = line.split_once(" Test ")?;
        before.trim().split_once('/')?.0.parse::<u32>().ok()?;
        let (_, rest) = rest.trim_start().strip_prefix('#')?.split_once(": ")?;
        let (name, result) = rest.split_once(" ..").or_else(|| rest.split_once("..."))?;
        let result = result.trim_start_matches(['.', ' ']);
        if result.contains("Skipped") || result.contains("Disabled") {
            return None;
        }
        Some(Outcome {
            name: name.trim().to_owned(),
            passed: result.starts_with("Passed"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_are_read() {
        let read = |line| CMake.outcome(line).map(|o| (o.name, o.passed));
        let passed = " 1/12 Test  #3: Shape.Area .......   Passed    0.01 sec";
        assert_eq!(read(passed), Some(("Shape.Area".into(), true)));
        let failed = "1/1 Test #2: broken ...........***Failed   0.00 sec";
        assert_eq!(read(failed), Some(("broken".into(), false)));
        let skipped = "1/1 Test #2: later ...........***Skipped   0.00 sec";
        assert_eq!(read(skipped), None);
        assert_eq!(read("    Start 2: broken"), None);
        assert_eq!(escape("A.B"), r"A\.B");
    }

    /// Skipped where CMake or a compiler is missing.
    #[test]
    fn a_project_is_configured_built_and_tested() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let project = "cmake_minimum_required(VERSION 3.20)\nproject(small CXX)\n\
                       enable_testing()\nadd_executable(app app.cpp)\n\
                       add_executable(checks checks.cpp)\n\
                       add_test(NAME Good.One COMMAND checks)\n\
                       add_test(NAME Bad.One COMMAND checks bad)\n";
        fs::write(root.join("CMakeLists.txt"), project).unwrap();
        fs::write(root.join("app.cpp"), "int main() { return 0; }").unwrap();
        let checks = "int main(int count, char**) { return count - 1; }";
        fs::write(root.join("checks.cpp"), checks).unwrap();
        let names = |tasks: &[Task]| tasks.iter().map(|t| t.name.clone()).collect::<Vec<_>>();
        let tasks = CMake.tasks(&root).unwrap();
        assert_eq!(names(&tasks), ["Configure"]);
        let mut output = Vec::new();
        let mut run = |task: &Task| {
            let mut steps = task.steps.iter();
            steps.all(|step| {
                let control = crate::Control::default();
                let ran = crate::run(step, &control, &mut |line| output.push(line));
                ran.unwrap_or(false)
            })
        };
        if !run(&tasks[0]) {
            eprintln!("CMake does not work here");
            return;
        }
        let tasks = CMake.tasks(&root).unwrap();
        let found = names(&tasks);
        for name in ["Run app", "Run checks", "All tests", "Build everything"] {
            assert!(found.iter().any(|found| found == name), "{found:?}");
        }
        let app = tasks.iter().find(|task| task.name == "Run app").unwrap();
        assert!(run(app));
        let at = |path: &str, what| {
            let path = root.join(path);
            crate::task_at(&root, &Spot { path, what }).unwrap()
        };
        assert!(run(&at("app.cpp", What::Main)));
        assert!(run(&at("checks.cpp", What::Test("Good.One".into()))));
        assert!(!run(&at("checks.cpp", What::Test("Bad.One".into()))));
        assert!(!run(&at("checks.cpp", What::Test("Missing".into()))));
        let read = output.iter().filter_map(|line| CMake.outcome(line));
        let read: Vec<_> = read.map(|outcome| (outcome.name, outcome.passed)).collect();
        assert_eq!(read, [("Good.One".into(), true), ("Bad.One".into(), false)]);
    }
}
