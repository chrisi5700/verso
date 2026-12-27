//! The presets of a CMake project. CMake says which of them can be used here,
//! and their files say how they belong together.

use crate::{ask_step, cmake, read_json};
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

const FILES: [&str; 2] = ["CMakePresets.json", "CMakeUserPresets.json"];

/// Where the folder of its file is kept in a preset.
const FOLDER: &str = "verso folder";

/// One that configures a build folder.
#[derive(Debug, PartialEq, Eq)]
pub struct Configure {
    pub name: String,
    pub title: String,
    pub folder: PathBuf,
    pub generator: Option<String>,
    pub compiler: Option<String>,
    pub architecture: Option<String>,
}

/// One that builds, or tests, in such a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Use {
    pub name: String,
    pub title: String,
    /// The one that configures it.
    pub configure: String,
    pub configuration: Option<String>,
    /// Whether it says how many jobs to run at once.
    pub jobs: bool,
    /// Whether it leaves some tests out.
    pub filter: bool,
}

#[derive(Debug, Default)]
pub struct Presets {
    pub configure: Vec<Configure>,
    pub build: Vec<Use>,
    pub test: Vec<Use>,
}

/// The presets of one kind, as they are written.
struct Kind {
    key: &'static str,
    /// What CMake calls them where it lists them.
    listed: &'static str,
    all: Vec<Map<String, Value>>,
}

pub fn exist(project: &Path) -> bool {
    FILES.iter().any(|name| project.join(name).is_file())
}

pub fn read(project: &Path) -> Result<Presets, String> {
    let list = ask_step(&cmake::step(
        "cmake",
        vec!["--list-presets=all".into()],
        project,
        None,
    ))?;
    let list = String::from_utf8_lossy(&list);
    let kind = |key, listed| Kind {
        key,
        listed,
        all: Vec::new(),
    };
    let mut kinds = [
        kind("configurePresets", "configure"),
        kind("buildPresets", "build"),
        kind("testPresets", "test"),
    ];
    let mut waiting: Vec<_> = FILES.map(|name| project.join(name)).into();
    waiting.retain(|path| path.is_file());
    let mut seen = HashSet::new();
    while let Some(path) = waiting.pop() {
        if !seen.insert(path.canonicalize().unwrap_or(path.clone())) {
            continue;
        }
        let shown = path.display();
        let text = fs::read(&path).map_err(|error| format!("{shown}: {error}"))?;
        let text = text.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&text);
        let file = read_json(text, &shown.to_string())?;
        let folder = path.parent().unwrap_or(project);
        for include in file["include"].as_array().into_iter().flatten() {
            let include = include.as_str().unwrap_or_default();
            waiting.push(folder.join(expand(include, "", &Map::new(), project)));
        }
        for kind in &mut kinds {
            let presets = file[kind.key].as_array().into_iter().flatten();
            kind.all.extend(presets.filter_map(|preset| {
                let mut preset = preset.as_object()?.clone();
                preset.insert(FOLDER.into(), folder.to_string_lossy().into());
                Some(preset)
            }));
        }
    }
    let [configure, build, test] = kinds.map(|kind| {
        let names = names(&list, kind.listed);
        let presets = names.into_iter().filter_map(|name| {
            let mut preset = resolve(&kind.all, &name, 0)?;
            // The file of this one counts, also in what it inherits.
            let folder = text(&preset, FOLDER).unwrap_or_default();
            for value in preset.values_mut() {
                replace(value, "${fileDir}", &folder);
            }
            Some((name, preset))
        });
        presets.collect::<Vec<_>>()
    });
    let configure = configure.into_iter().filter_map(|(name, preset)| {
        let none = Map::new();
        let environment = preset.get("environment").and_then(Value::as_object);
        let environment = environment.unwrap_or(&none);
        let folder = text(&preset, "binaryDir")?;
        let folder = expand(&folder, &name, environment, project);
        let variables = preset.get("cacheVariables").and_then(Value::as_object);
        let compiler = variables.and_then(|variables| text(variables, "CMAKE_CXX_COMPILER"));
        let compiler = compiler.or_else(|| text(environment, "CXX"));
        Some(Configure {
            title: text(&preset, "displayName").unwrap_or_else(|| name.clone()),
            folder: project.join(folder),
            generator: text(&preset, "generator"),
            compiler: compiler.map(|path| expand(&path, &name, environment, project)),
            architecture: text(&preset, "architecture"),
            name,
        })
    });
    let configure: Vec<_> = configure.collect();
    let uses = |presets: Vec<(String, Map<String, Value>)>| {
        let uses = presets.into_iter().filter_map(|(name, preset)| {
            let used = text(&preset, "configurePreset")?;
            // Without it, CMake cannot use this one either.
            configure.iter().find(|known| known.name == used)?;
            Some(Use {
                title: text(&preset, "displayName").unwrap_or_else(|| name.clone()),
                name,
                configure: used,
                configuration: text(&preset, "configuration"),
                jobs: preset.contains_key("jobs"),
                filter: preset.contains_key("filter"),
            })
        });
        uses.collect::<Vec<_>>()
    };
    let (build, test) = (uses(build), uses(test));
    Ok(Presets {
        configure,
        build,
        test,
    })
}

/// The names that CMake lists under one heading.
fn names(list: &str, listed: &str) -> Vec<String> {
    let heading = format!("Available {listed} presets:");
    let lines = list.lines().skip_while(|line| line.trim() != heading);
    let lines = lines
        .skip(1)
        .take_while(|line| !line.starts_with("Available"));
    let names = lines.filter_map(|line| line.trim().strip_prefix('"')?.split_once('"'));
    names.map(|(name, _)| name.to_owned()).collect()
}

/// A value that is written as text or, with more about it, as an object.
fn text(preset: &Map<String, Value>, key: &str) -> Option<String> {
    let value = preset.get(key)?;
    let value = value.as_str().or_else(|| value["value"].as_str())?;
    Some(value.to_owned())
}

/// Adds what a preset inherits. Of several, earlier ones win.
fn resolve(all: &[Map<String, Value>], name: &str, depth: usize) -> Option<Map<String, Value>> {
    let named = |preset: &&Map<String, Value>| preset.get("name").is_some_and(|n| n == name);
    let mut preset = all.iter().find(named)?.clone();
    let parents = match preset.remove("inherits") {
        Some(Value::String(parent)) => vec![Value::String(parent)],
        Some(Value::Array(parents)) => parents,
        _ => Vec::new(),
    };
    // CMake refuses those that inherit from themselves.
    let parents = parents.iter().filter(|_| depth < 100);
    for parent in parents.filter_map(|parent| resolve(all, parent.as_str()?, depth + 1)) {
        for (key, value) in parent {
            if ["name", "hidden", "displayName", "description", "condition"].contains(&&key[..]) {
                continue;
            }
            match (preset.get_mut(&key), value) {
                (Some(Value::Object(own)), Value::Object(more))
                    if ["cacheVariables", "environment"].contains(&&key[..]) =>
                {
                    for (key, value) in more {
                        own.entry(key).or_insert(value);
                    }
                }
                (Some(_), _) => {}
                (None, value) => drop(preset.insert(key, value)),
            }
        }
    }
    Some(preset)
}

/// Replaces something in every text within a value.
fn replace(value: &mut Value, from: &str, to: &str) {
    match value {
        Value::String(text) => *text = text.replace(from, to),
        Value::Array(values) => values.iter_mut().for_each(|v| replace(v, from, to)),
        Value::Object(values) => values.values_mut().for_each(|v| replace(v, from, to)),
        _ => {}
    }
}

/// Puts in what CMake's macros stand for.
fn expand(text: &str, preset: &str, environment: &Map<String, Value>, project: &Path) -> String {
    expand_within(text, preset, environment, project, 0)
}

fn expand_within(
    text: &str,
    preset: &str,
    environment: &Map<String, Value>,
    project: &Path,
    depth: usize,
) -> String {
    let mut expanded = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('$') {
        expanded.push_str(&rest[..at]);
        rest = &rest[at..];
        let parts = rest[1..].split_once('{');
        let parts = parts.and_then(|(kind, rest)| Some((kind, rest.split_once('}')?)));
        let parent = std::env::var;
        let value = parts.and_then(|(kind, (name, _))| match (kind, name) {
            ("", "sourceDir") => Some(project.to_string_lossy().into_owned()),
            ("", "sourceParentDir") => Some(project.parent()?.to_string_lossy().into_owned()),
            ("", "sourceDirName") => Some(project.file_name()?.to_string_lossy().into_owned()),
            ("", "presetName") => Some(preset.to_owned()),
            ("", "hostSystemName") => Some(system().to_owned()),
            ("", "dollar") => Some("$".into()),
            ("", "pathListSep") => Some(if cfg!(windows) { ";" } else { ":" }.into()),
            ("env", name) if depth < 20 => Some(match environment.get(name) {
                Some(value) => {
                    let value = value.as_str().unwrap_or_default();
                    expand_within(value, preset, environment, project, depth + 1)
                }
                None => parent(name).unwrap_or_default(),
            }),
            ("penv", name) => Some(parent(name).unwrap_or_default()),
            _ => None,
        });
        match (value, parts) {
            (Some(value), Some((_, (_, after)))) => {
                expanded.push_str(&value);
                rest = after;
            }
            _ => {
                expanded.push('$');
                rest = &rest[1..];
            }
        }
    }
    expanded + rest
}

/// What CMake calls this system.
fn system() -> &'static str {
    match std::env::consts::OS {
        "windows" => "Windows",
        "macos" => "Darwin",
        _ => "Linux",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn presets_inherit_and_name_their_folder() {
        let all = json!([
            { "name": "base", "hidden": true, "displayName": "Base", "generator": "Ninja",
              "binaryDir": "${sourceDir}/out/$env{KIND}/${presetName}",
              "environment": { "KIND": "$env{A}-b", "A": "x" } },
            { "name": "x86", "hidden": true, "architecture": { "value": "x86", "strategy": "external" } },
            { "name": "small", "inherits": ["x86", "base"], "environment": { "A": "a" } },
        ]);
        let all = all.as_array().unwrap().iter();
        let all: Vec<_> = all.map(|p| p.as_object().unwrap().clone()).collect();
        let small = resolve(&all, "small", 0).unwrap();
        assert_eq!(text(&small, "architecture").unwrap(), "x86");
        assert_eq!(text(&small, "displayName"), None);
        let environment = small["environment"].as_object().unwrap();
        let folder = text(&small, "binaryDir").unwrap();
        let folder = expand(&folder, "small", environment, Path::new("/p"));
        assert_eq!(folder, "/p/out/a-b/small");
        let odd = expand("$x ${other} ${dollar}{", "", environment, Path::new(""));
        assert_eq!(odd, "$x ${other} ${");
    }

    #[test]
    fn the_list_of_cmake_is_read() {
        let list = "Available configure presets:\n\n  \"a\" - \"A\" one\n  \"b\"\n\n\
                    Available test presets:\n\n  \"c\"\n";
        assert_eq!(names(list, "configure"), ["a", "b"]);
        assert_eq!(names(list, "test"), ["c"]);
        assert!(names(list, "build").is_empty());
    }
}
