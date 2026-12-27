//! Rust projects.

use crate::{Kind, Mode, Modes, Outcome, Spot, Step, System, Task, What, ask, read_json};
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

/// Cargo has nothing like it, so it is made on the command line.
const WITH_DEBUG: &str = "release-with-debug";

fn modes(folder: &Path) -> Vec<Mode> {
    let manifest = std::fs::read_to_string(folder.join("Cargo.toml")).unwrap_or_default();
    // Cargo itself says what is wrong with it.
    let manifest: toml::Table = toml::from_str(&manifest).unwrap_or_default();
    let profiles = manifest.get("profile").and_then(|p| p.as_table());
    let profile = |name: &str| profiles?.get(name);
    let mode = |id: &str, name: &str| Mode {
        id: id.to_owned(),
        name: name.to_owned(),
    };
    let mut modes = vec![mode("dev", "Debug"), mode("release", "Release")];
    let has_debug = profile("release").is_some_and(|p| p.get("debug").is_some());
    if !has_debug && profile(WITH_DEBUG).is_none() {
        modes.push(mode(WITH_DEBUG, "Release with debug info"));
    }
    let own = profiles.into_iter().flat_map(|profiles| profiles.keys());
    let own = own.filter(|name| !["dev", "release", "test", "bench"].contains(&&name[..]));
    modes.extend(own.map(|name| mode(name, name)));
    modes
}

/// How a mode is asked for, and what to call it unless it is the usual one.
struct Profile {
    options: Vec<String>,
    name: String,
}

impl Profile {
    fn new(folder: &Path, mode: Option<&str>) -> Self {
        let modes = modes(folder).into_iter();
        let mode = modes.skip(1).find(|known| Some(&known.id[..]) == mode);
        let Some(Mode { id, name }) = mode else {
            return Self {
                options: Vec::new(),
                name: String::new(),
            };
        };
        let options = match &id[..] {
            "release" => words(&["--release"]),
            // Its own name differs from the shown one only if it is ours.
            WITH_DEBUG if name != id => vec![
                "--config".into(),
                format!("profile.{id}.inherits='release'"),
                "--config".into(),
                format!("profile.{id}.debug=true"),
                "--profile".into(),
                id,
            ],
            _ => vec!["--profile".into(), id],
        };
        Self { options, name }
    }
}

fn program(folder: &Path, package: &Package, target: &Target, profile: &Profile) -> Task {
    let step = |action: &str, heavy| {
        let mut arguments = vec![action.to_owned()];
        arguments.extend(target.select(&package.name));
        arguments.extend(profile.options.iter().cloned());
        cargo(folder, heavy, arguments)
    };
    let mut detail = Vec::new();
    if target.option == "--example" {
        detail.push(format!("example of {}", package.name));
    } else if target.name != package.name {
        detail.push(package.name.clone());
    }
    Task {
        name: format!("Run {}", target.name),
        detail: detail.join(", "),
        mode: profile.name.clone(),
        kind: Kind::Program,
        // Built first, so that others need not wait until the program ends.
        steps: vec![step("build", true), step("run", false)],
        spot: None,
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

    fn name(&self) -> &'static str {
        "Cargo"
    }

    fn modes(&self, folder: &Path, mode: Option<&str>) -> Result<Modes, String> {
        let all = modes(folder);
        let current = all.iter().find(|known| Some(&known.id[..]) == mode);
        Ok(Modes {
            word: "Mode",
            current: current.or(all.first()).map(|mode| mode.id.clone()),
            all,
        })
    }

    fn tasks(&self, folder: &Path, mode: Option<&str>) -> Result<Vec<Task>, String> {
        let packages = packages(folder)?;
        let profile = Profile::new(folder, mode);
        let task = |name: String, kind, arguments: &[&str]| {
            let mut arguments = words(arguments);
            arguments.extend(profile.options.iter().cloned());
            Task {
                name,
                detail: "cargo".into(),
                mode: profile.name.clone(),
                kind,
                steps: vec![cargo(folder, true, arguments)],
                spot: None,
                system: Some(&Cargo),
            }
        };
        let mut tasks = Vec::new();
        for option in ["--bin", "--example"] {
            for package in &packages {
                let targets = package.targets.iter();
                let targets = targets.filter(|target| target.option == option);
                tasks.extend(targets.map(|target| program(folder, package, target, &profile)));
            }
        }
        let all = ["test", "--workspace"];
        tasks.push(task("All tests".into(), Kind::Tests, &all));
        if packages.len() > 1 {
            for Package { name, .. } in &packages {
                let arguments = ["test", "-p", name];
                tasks.push(task(format!("Tests of {name}"), Kind::Tests, &arguments));
            }
        }
        let all = ["build", "--workspace"];
        tasks.push(task("Build everything".into(), Kind::Build, &all));
        Ok(tasks)
    }

    fn task_at(&self, folder: &Path, spot: &Spot, mode: Option<&str>) -> Result<Task, String> {
        let profile = Profile::new(folder, mode);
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
                return Ok(program(folder, package, target, &profile));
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
        arguments.extend(profile.options);
        arguments.extend(["--".into(), full]);
        if exact {
            arguments.push("--exact".into());
        }
        Ok(Task {
            name: name.clone(),
            detail: package.name.clone(),
            mode: profile.name,
            kind: Kind::Tests,
            steps: vec![cargo(folder, true, arguments)],
            spot: None,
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
    use crate::Chosen;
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
        let tasks = Cargo.tasks(&root, None).unwrap();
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
        // Others need not wait for a program that runs.
        assert_eq!(tasks[0].steps.iter().filter(|step| step.heavy).count(), 1);

        let at = |path: &str, what: What| {
            let path = root.join(path);
            let task = crate::task_at(&root, &Spot { path, what }, &Chosen::new());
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
    fn everything_follows_the_chosen_mode() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let manifest = "[package]\nname = \"one\"\n[profile.small]\ninherits = \"release\"\n";
        fs::write(root.join("Cargo.toml"), manifest).unwrap();
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("src/main.rs"), "fn main() {}").unwrap();
        let choices = crate::choices(&root, &Chosen::new());
        assert_eq!(choices.len(), 1);
        assert_eq!(choices[0].title, "Mode");
        assert_eq!(choices[0].current.as_deref(), Some("dev"));
        let ids: Vec<_> = choices[0].modes.iter().map(|mode| &mode.id[..]).collect();
        assert_eq!(ids, ["dev", "release", WITH_DEBUG, "small"]);

        let last = |mode: &str| {
            let chosen = Chosen::from([(choices[0].project.clone(), mode.to_owned())]);
            let run = crate::tasks(&root, &Chosen::new()).0.remove(0);
            let run = crate::again(&root, &run, &chosen).unwrap();
            let spot = Spot {
                path: root.join("src/main.rs"),
                what: What::Test("a".into()),
            };
            let test = crate::task_at(&root, &spot, &chosen).unwrap();
            assert_eq!(run.mode, test.mode);
            (
                run.mode,
                run.steps[1].to_string(),
                test.steps[0].to_string(),
            )
        };
        let own = "--profile small";
        assert_eq!(
            last("small"),
            (
                "small".into(),
                format!("cargo run -p one --bin one {own}"),
                format!("cargo test -p one --bin one {own} -- a --exact"),
            )
        );
        assert!(last("release").1.ends_with(" --release"));
        assert!(last("dev").1.ends_with("--bin one"));
        // One that is gone means the usual one.
        assert!(last("gone").1.ends_with("--bin one"));
        // Cargo accepts the one that is made on the command line.
        let Profile { options, .. } = Profile::new(&root, Some(WITH_DEBUG));
        let mut arguments = words(&["build", "--offline"]);
        arguments.extend(options);
        crate::ask_step(&cargo(&root, true, arguments)).unwrap();
        assert!(root.join("target").join(WITH_DEBUG).is_dir());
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
