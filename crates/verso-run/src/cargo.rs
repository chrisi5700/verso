//! Rust projects.

use crate::{Kind, Outcome, Spot, Step, System, Task, What, ask, read_json};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub struct Cargo;

/// A package, and what is built from it.
struct Package {
    name: String,
    folder: PathBuf,
    targets: Vec<Target>,
}

struct Target {
    name: String,
    /// The option that selects it, such as `--bin`.
    option: &'static str,
    /// The file it starts with.
    path: PathBuf,
    features: Vec<String>,
}

impl Target {
    fn is_program(&self) -> bool {
        matches!(self.option, "--bin" | "--example")
    }

    fn select(&self, package: &str) -> Vec<String> {
        let mut arguments = vec!["-p".to_owned(), package.to_owned(), self.option.to_owned()];
        if self.option != "--lib" {
            arguments.push(self.name.clone());
        }
        if !self.features.is_empty() {
            arguments.extend(["--features".into(), self.features.join(",")]);
        }
        arguments
    }
}

fn packages(folder: &Path) -> Result<Vec<Package>, String> {
    let arguments = ["metadata", "--no-deps", "--format-version", "1"];
    let metadata = read_json(&ask("cargo", &arguments, folder)?, "cargo metadata")?;
    let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let packages = list(&metadata["packages"]);
    let packages = packages.iter().map(|package| {
        let targets = list(&package["targets"]);
        let targets = targets.iter().filter_map(|target| {
            let option = match target["kind"][0].as_str()? {
                "bin" => "--bin",
                "example" => "--example",
                "test" => "--test",
                "bench" => "--bench",
                "custom-build" => return None,
                _ => "--lib",
            };
            Some(Target {
                name: text(&target["name"]),
                option,
                path: text(&target["src_path"]).into(),
                features: list(&target["required-features"])
                    .iter()
                    .map(text)
                    .collect(),
            })
        });
        let manifest = PathBuf::from(text(&package["manifest_path"]));
        Package {
            name: text(&package["name"]),
            folder: manifest.parent().unwrap_or(folder).to_owned(),
            targets: targets.collect(),
        }
    });
    Ok(packages.collect())
}

fn cargo(folder: &Path, heavy: bool, arguments: Vec<String>) -> Step {
    Step::new("cargo", arguments, folder, heavy)
}

fn words(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

fn program(folder: &Path, package: &Package, target: &Target, release: bool) -> Task {
    let step = |action: &str, heavy| {
        let mut arguments = vec![action.to_owned()];
        arguments.extend(target.select(&package.name));
        if release {
            arguments.push("--release".into());
        }
        cargo(folder, heavy, arguments)
    };
    let mut detail = Vec::new();
    if target.option == "--example" {
        detail.push(format!("example of {}", package.name));
    } else if target.name != package.name {
        detail.push(package.name.clone());
    }
    if release {
        detail.push("release".into());
    }
    Task {
        name: format!("Run {}", target.name),
        detail: detail.join(", "),
        kind: Kind::Program,
        // Built first, so that others need not wait until the program ends.
        steps: vec![step("build", true), step("run", false)],
        system: Some(&Cargo),
    }
}

/// The path of the module in a file, seen from the file its target starts
/// with.
fn module(start: &Path, path: &Path) -> Option<Vec<String>> {
    if start == path {
        return Some(Vec::new());
    }
    let below = path.strip_prefix(start.parent()?).ok()?.with_extension("");
    let parts = below.components();
    let mut parts: Vec<_> = parts
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect();
    if parts.last().is_some_and(|last| last == "mod") {
        parts.pop();
    }
    Some(parts)
}

impl System for Cargo {
    fn marker(&self) -> &'static str {
        "Cargo.toml"
    }

    fn tasks(&self, folder: &Path) -> Result<Vec<Task>, String> {
        let packages = packages(folder)?;
        let task = |name: String, kind, arguments: Vec<String>| Task {
            name,
            detail: "cargo".into(),
            kind,
            steps: vec![cargo(folder, true, arguments)],
            system: Some(&Cargo),
        };
        let mut tasks = Vec::new();
        for release in [false, true] {
            for option in ["--bin", "--example"] {
                for package in &packages {
                    let targets = package.targets.iter();
                    let targets = targets.filter(|target| target.option == option);
                    tasks.extend(targets.map(|target| program(folder, package, target, release)));
                }
            }
            if release {
                break;
            }
            let all = ["test", "--workspace"];
            tasks.push(task("All tests".into(), Kind::Tests, words(&all)));
            if packages.len() > 1 {
                for Package { name, .. } in &packages {
                    let arguments = words(&["test", "-p", name]);
                    tasks.push(task(format!("Tests of {name}"), Kind::Tests, arguments));
                }
            }
            let all = ["build", "--workspace"];
            tasks.push(task("Build everything".into(), Kind::Build, words(&all)));
        }
        Ok(tasks)
    }

    fn task_at(&self, folder: &Path, spot: &Spot) -> Result<Task, String> {
        // Cargo names files without links in their path.
        let path = spot.path.canonicalize().unwrap_or(spot.path.clone());
        let packages = packages(folder)?;
        let near = packages.iter().filter(|p| path.starts_with(&p.folder));
        let package = near.max_by_key(|package| package.folder.components().count());
        let package = package.ok_or("No package contains this file.")?;
        let targets = || package.targets.iter();
        let own = targets().find(|target| target.path == path);
        let around = || {
            let around = targets().filter(|t| module(&t.path, &path).is_some());
            // The deepest one, and of several in a folder the library.
            around.max_by_key(|t| (t.path.components().count(), t.option == "--lib"))
        };
        let target = own.or_else(around);
        let target = target.ok_or("Nothing that Cargo builds contains this file.")?;
        let (name, exact) = match &spot.what {
            What::Main if target.is_program() => {
                return Ok(program(folder, package, target, false));
            }
            What::Main => return Err("Cargo does not build a program from this file.".into()),
            What::Test(name) => (name, true),
            What::Tests(name) => (name, false),
        };
        let mut full = module(&target.path, &path).unwrap_or_default();
        full.push(name.clone());
        let mut full = full.join("::");
        if !exact {
            full.push_str("::");
        }
        let mut arguments = vec!["test".to_owned()];
        arguments.extend(target.select(&package.name));
        arguments.extend(["--".into(), full]);
        if exact {
            arguments.push("--exact".into());
        }
        Ok(Task {
            name: name.clone(),
            detail: package.name.clone(),
            kind: Kind::Tests,
            steps: vec![cargo(folder, true, arguments)],
            system: Some(&Cargo),
        })
    }

    fn outcome(&self, line: &str) -> Option<Outcome> {
        let (name, result) = line.strip_prefix("test ")?.rsplit_once(" ... ")?;
        let passed = match result.split([' ', ',', '<']).next()? {
            "ok" => true,
            "FAILED" => false,
            _ => return None,
        };
        let name = name.trim().to_owned();
        Some(Outcome { name, passed })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn programs_and_tests_are_found() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        for (path, text) in [
            ("Cargo.toml", "[workspace]\nmembers = [\"one\", \"two\"]"),
            (
                "one/Cargo.toml",
                "[package]\nname = \"one\"\nedition = \"2024\"",
            ),
            ("one/src/main.rs", "fn main() {}"),
            ("one/src/deep/mod.rs", ""),
            ("one/src/deep/er.rs", ""),
            ("one/examples/show.rs", "fn main() {}"),
            ("two/Cargo.toml", "[package]\nname = \"two\""),
            ("two/src/lib.rs", ""),
            ("two/src/main.rs", "fn main() {}"),
            ("two/src/part.rs", ""),
            ("two/tests/all.rs", ""),
        ] {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let tasks = Cargo.tasks(&root).unwrap();
        let shown: Vec<_> = tasks.iter().map(|task| format!("{task:?}")).collect();
        assert_eq!(
            shown[..3],
            [
                "Run one (): cargo build -p one --bin one && cargo run -p one --bin one",
                "Run two (): cargo build -p two --bin two && cargo run -p two --bin two",
                "Run show (example of one): cargo build -p one --example show && \
                 cargo run -p one --example show",
            ]
        );
        assert!(shown.contains(&"All tests (cargo): cargo test --workspace".into()));
        assert!(shown.contains(&"Tests of two (cargo): cargo test -p two".into()));
        assert!(shown.last().unwrap().ends_with("--example show --release"));
        // Others need not wait for a program that runs.
        assert_eq!(tasks[0].steps.iter().filter(|step| step.heavy).count(), 1);

        let at = |path: &str, what: What| {
            let path = root.join(path);
            let task = crate::task_at(&root, &Spot { path, what });
            task.map(|task| task.steps.last().unwrap().to_string())
        };
        let test = |path| at(path, What::Test("tests::works".into())).unwrap();
        assert_eq!(
            test("one/src/deep/er.rs"),
            "cargo test -p one --bin one -- deep::er::tests::works --exact"
        );
        assert_eq!(
            test("one/src/deep/mod.rs"),
            "cargo test -p one --bin one -- deep::tests::works --exact"
        );
        assert_eq!(
            test("two/src/part.rs"),
            "cargo test -p two --lib -- part::tests::works --exact"
        );
        assert_eq!(
            test("two/tests/all.rs"),
            "cargo test -p two --test all -- tests::works --exact"
        );
        let all = at("two/src/lib.rs", What::Tests("tests".into()));
        assert_eq!(all.unwrap(), "cargo test -p two --lib -- tests::");
        let main = at("one/examples/show.rs", What::Main);
        assert_eq!(main.unwrap(), "cargo run -p one --example show");
        assert!(at("two/src/part.rs", What::Main).is_err());
    }

    #[test]
    fn results_are_read() {
        let read = |line| Cargo.outcome(line).map(|o| (o.name, o.passed));
        assert_eq!(read("test a::b ... ok"), Some(("a::b".into(), true)));
        assert_eq!(read("test a::b ... FAILED"), Some(("a::b".into(), false)));
        assert_eq!(read("test a::b ... ignored, slow"), None);
        assert_eq!(read("test result: ok. 3 passed"), None);
    }
}
