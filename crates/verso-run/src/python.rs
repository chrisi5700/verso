//! Python projects.

use crate::{Kind, Modes, Outcome, Program, Spot, Step, System, Task, What, ask};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub struct Python;

/// The Python of a project: its own, or else the one of the system.
fn python(folder: &Path) -> String {
    let inside = match cfg!(windows) {
        true => "Scripts/python.exe",
        false => "bin/python",
    };
    let own = [".venv", "venv"].map(|name| folder.join(name).join(inside));
    if let Some(own) = own.iter().find(|python| python.is_file()) {
        return own.display().to_string();
    }
    if cfg!(windows) { "python" } else { "python3" }.into()
}

/// The module that runs tests: pytest where that is installed.
fn tester(folder: &Path) -> &'static str {
    match ask(&python(folder), &["-c", "import pytest"], folder) {
        Ok(_) => "pytest",
        Err(_) => "unittest",
    }
}

fn task(name: String, detail: String, kind: Kind, folder: &Path, arguments: Vec<String>) -> Task {
    let heavy = kind == Kind::Tests;
    Task {
        name,
        detail,
        mode: String::new(),
        kind,
        steps: vec![Step::new(&python(folder), arguments, folder, heavy)],
        spot: None,
        system: Some(&Python),
    }
}

fn program(folder: &Path, path: &Path) -> Task {
    let below = path.strip_prefix(folder).unwrap_or(path);
    let name = format!("Run {}", below.display());
    let arguments = vec![path.display().to_string()];
    task(name, String::new(), Kind::Program, folder, arguments)
}

/// Files in a folder that start something, and not only define it.
fn programs_in(folder: &Path) -> Vec<PathBuf> {
    let files = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let files = files.map(|file| file.path());
    let mut files: Vec<_> = files
        .filter(|path| path.extension().is_some_and(|extension| extension == "py"))
        .filter(|path| {
            let text = std::fs::read_to_string(path).unwrap_or_default();
            let mut lines = text.lines();
            lines.any(|line| line.starts_with("if __name__") && line.contains("__main__"))
        })
        .collect();
    files.sort();
    files
}

/// The path of a file as it is imported.
fn module(folder: &Path, path: &Path) -> Option<String> {
    let below = path.strip_prefix(folder).ok()?.with_extension("");
    let parts = below.iter().map(|part| part.to_str());
    Some(parts.collect::<Option<Vec<_>>>()?.join("."))
}

impl System for Python {
    fn markers(&self) -> &'static [&'static str] {
        &[
            "pyproject.toml",
            "setup.py",
            "requirements.txt",
            "pytest.ini",
        ]
    }

    fn reads(&self, extension: &str) -> bool {
        extension == "py"
    }

    fn needs_project(&self) -> bool {
        false
    }

    fn name(&self) -> &'static str {
        "Python"
    }

    fn modes(&self, _: &Path, _: Option<&str>) -> Result<Modes, String> {
        Ok(Modes {
            word: "Mode",
            all: Vec::new(),
            current: None,
        })
    }

    fn tasks(&self, folder: &Path, _: Option<&str>) -> Result<Vec<Task>, String> {
        let found = programs_in(folder).into_iter();
        let mut tasks: Vec<_> = found.map(|path| program(folder, &path)).collect();
        let tester = tester(folder);
        let arguments = ["-m", tester, "-v"].map(String::from).to_vec();
        let all = "All tests".into();
        tasks.push(task(all, tester.into(), Kind::Tests, folder, arguments));
        Ok(tasks)
    }

    fn task_at(&self, folder: &Path, spot: &Spot, _: Option<&str>) -> Result<Task, String> {
        let name = match &spot.what {
            What::Main => return Ok(program(folder, &spot.path)),
            What::Test(name) | What::Tests(name) => name,
        };
        let tester = tester(folder);
        let test = match tester {
            "pytest" => format!("{}::{name}", spot.path.display()),
            _ => {
                let module = module(folder, &spot.path);
                let module = module.ok_or("This file is not inside the project.")?;
                format!("{module}.{}", name.replace("::", "."))
            }
        };
        let arguments = vec!["-m".into(), tester.into(), "-v".into(), test];
        let file = spot.path.file_name().unwrap_or_default();
        let detail = file.to_string_lossy().into_owned();
        Ok(task(name.clone(), detail, Kind::Tests, folder, arguments))
    }

    fn language(&self) -> &'static str {
        "python"
    }

    fn build_only(&self, _: &Task) -> Vec<Step> {
        Vec::new()
    }

    fn programs(&self, task: &Task) -> Result<Vec<Program>, String> {
        let step = task.steps.last().ok_or("There is nothing to run.")?;
        let (path, module, arguments) = match &step.arguments[..] {
            // Its file cannot be started instead, as it would not find the
            // other files of its package.
            [option, module, arguments @ ..] if option == "-m" => {
                (PathBuf::new(), Some(module.clone()), arguments)
            }
            [path, arguments @ ..] => (PathBuf::from(path), None, arguments),
            [] => return Err("There is nothing to run.".into()),
        };
        Ok(vec![Program {
            name: task.name.clone(),
            path,
            module,
            arguments: arguments.to_vec(),
            folder: step.folder.clone(),
            environment: BTreeMap::new(),
        }])
    }

    fn outcome(&self, line: &str) -> Option<Outcome> {
        // Of unittest: `test_a (module.Class.test_a) ... ok`.
        if let Some((name, result)) = line.rsplit_once(" ... ") {
            let passed = match result.split(' ').next()? {
                "ok" => true,
                "FAIL" | "ERROR" => false,
                _ => return None,
            };
            let name = name.split_once(" (")?.0.to_owned();
            return Some(Outcome { name, passed });
        }
        // Of pytest: `test_a.py::test_a PASSED  [ 50%]`. It lists those that
        // failed again at the end, the other way around.
        let results = [(" PASSED", true), (" FAILED", false), (" ERROR", false)];
        results.into_iter().find_map(|(result, passed)| {
            let name = line.split_once(result)?.0;
            let known = name.contains(".py::") && !name.starts_with(['F', 'E']);
            known.then(|| Outcome {
                name: name.to_owned(),
                passed,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Chosen, task_at, tasks};
    use std::process::Command;

    const TEXT: &str = "import sys\n\
        def test_good():\n    pass\n\
        class TestMore:\n    def test_bad(self):\n        assert 1 == 2\n\
        if __name__ == '__main__':\n    print('args', sys.argv[1:])\n";

    #[test]
    fn python_runs_tests_and_files() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        if ask(&python(root), &["-c", "pass"], root).is_err() {
            eprintln!("skipped: there is no Python");
            return;
        }
        let path = root.join("test_it.py");
        std::fs::write(&path, TEXT).unwrap();
        // Files are run without a project too.
        let at = |what| {
            let path = path.clone();
            task_at(root, &Spot { path, what }, &Chosen::new()).unwrap()
        };
        assert!(tasks(root, &Chosen::new()).0.is_empty());
        std::fs::write(root.join("pyproject.toml"), "").unwrap();
        let (all, problems) = tasks(root, &Chosen::new());
        let names: Vec<_> = all.iter().map(|task| &task.name[..]).collect();
        assert_eq!(names, ["Run test_it.py", "All tests"]);
        assert!(problems.is_empty());
        assert_eq!(all[0].language(), Some("python"));

        let output = |program: &Program| {
            let mut command = Command::new(python(root));
            match &program.module {
                Some(module) => command.arg("-m").arg(module),
                None => command.arg(&program.path),
            };
            command
                .args(&program.arguments)
                .envs(&program.environment)
                .current_dir(&program.folder);
            let output = command.output().unwrap();
            String::from_utf8(output.stdout).unwrap() + &String::from_utf8(output.stderr).unwrap()
        };
        let main = at(What::Main).programs().unwrap().remove(0);
        assert_eq!(output(&main).trim(), "args []");
        let text =
            "import unittest\nclass T(unittest.TestCase):\n    def test_a(self):\n        pass\n";
        std::fs::write(root.join("test_unit.py"), text).unwrap();
        let arguments = ["-m", "unittest", "-v", "test_unit.T.test_a"].map(String::from);
        let unit = task("".into(), "".into(), Kind::Tests, root, arguments.to_vec());
        let said = output(&unit.programs().unwrap().remove(0));
        // Before Python 3.11 the name in the brackets ends with the class.
        let passed = ["(test_unit.T.test_a) ... ok", "(test_unit.T) ... ok"];
        assert!(passed.iter().any(|line| said.contains(line)), "{said}");
        if tester(root) != "pytest" {
            return;
        }
        let bad = at(What::Test("TestMore::test_bad".into()));
        let said = output(&bad.programs().unwrap().remove(0));
        let results: Vec<_> = said
            .lines()
            .filter_map(|line| Python.outcome(line))
            .collect();
        assert_eq!(results.len(), 1, "{said}");
        assert!(!results[0].passed && results[0].name.ends_with("::test_bad"));
        let said = output(&all[1].programs().unwrap().remove(0));
        let results = said.lines().filter_map(|line| Python.outcome(line));
        assert_eq!(results.filter(|result| result.passed).count(), 2, "{said}");
    }

    #[test]
    fn results_of_unittest_are_read() {
        let of = |line| Python.outcome(line).map(|o| (o.name, o.passed));
        let good = "test_a (tests.test_x.T.test_a) ... ok";
        assert_eq!(of(good), Some(("test_a".into(), true)));
        assert_eq!(
            of("test_b (x.T.test_b) ... FAIL"),
            Some(("test_b".into(), false))
        );
        assert_eq!(of("Loading ... ok"), None);
        assert_eq!(of("FAILED a.py::test_b - assert 1 == 2"), None);
    }
}
