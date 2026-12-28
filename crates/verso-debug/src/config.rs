//! Which debuggers there are, and what each wants to be told.

use crate::Filter;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use verso_core::background_command;

/// The known debuggers, in order of preference.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Debuggers {
    #[serde(rename = "debugger", default)]
    pub all: Vec<Debugger>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Debugger {
    pub name: String,
    /// A program, or several of which the first that exists is used.
    #[serde(default)]
    command: Words,
    #[serde(default)]
    args: Vec<String>,
    /// Variables for the debugger itself, unless they are set already.
    #[serde(default)]
    environment: BTreeMap<String, String>,
    /// Where it listens, if it does not talk through its input and output.
    #[serde(default)]
    pub(crate) connect: Option<String>,
    /// A command that only works if everything it needs is installed.
    #[serde(default)]
    check: Vec<String>,
    pub languages: Vec<String>,
    /// How to get it, for those who do not have it.
    #[serde(default)]
    install: String,
    /// Commands whose output can be filled in below.
    #[serde(default)]
    values: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub(crate) launch: Option<Map<String, Value>>,
    #[serde(default)]
    pub(crate) attach: Option<Map<String, Value>>,
    #[serde(default)]
    pub exceptions: Vec<Exceptions>,
    /// Folders in a project whose code comes from elsewhere.
    #[serde(default)]
    pub(crate) libraries: Vec<String>,
}

/// A kind of exception that is found by the functions that raise it.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exceptions {
    pub name: String,
    pub functions: Vec<String>,
    /// What stands in the output just before the message.
    #[serde(default)]
    pub said: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(untagged)]
enum Words {
    One(String),
    Several(Vec<String>),
}

impl Default for Words {
    fn default() -> Self {
        Self::Several(Vec::new())
    }
}

impl Words {
    fn all(&self) -> &[String] {
        match self {
            Self::One(word) => std::slice::from_ref(word),
            Self::Several(words) => words,
        }
    }
}

/// What is filled into a definition.
pub(crate) type Blanks = BTreeMap<String, Value>;

/// Fills the blanks in a text. `None` if something is unknown.
fn fill_text(text: &str, blanks: &Blanks) -> Option<Value> {
    if let Some(name) = text.strip_prefix("${").and_then(|t| t.strip_suffix('}'))
        && !name.contains('}')
    {
        return blanks.get(name).cloned();
    }
    let mut filled = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once("${") {
        let (name, after) = after.split_once('}')?;
        filled.push_str(before);
        match blanks.get(name)? {
            Value::String(text) => filled.push_str(text),
            other => filled.push_str(&other.to_string()),
        }
        rest = after;
    }
    filled.push_str(rest);
    Some(Value::String(filled))
}

pub(crate) fn fill(value: &Value, blanks: &Blanks) -> Option<Value> {
    Some(match value {
        Value::String(text) => fill_text(text, blanks)?,
        Value::Array(values) => values.iter().filter_map(|v| fill(v, blanks)).collect(),
        Value::Object(map) => Value::Object(fill_map(map, blanks)),
        other => other.clone(),
    })
}

pub(crate) fn fill_map(map: &Map<String, Value>, blanks: &Blanks) -> Map<String, Value> {
    let filled = map.iter();
    let filled = filled.filter_map(|(key, value)| Some((key.clone(), fill(value, blanks)?)));
    filled.collect()
}

fn fill_words(words: &[String], blanks: &Blanks) -> Vec<String> {
    let filled = words.iter().filter_map(|word| fill_text(word, blanks));
    let text = |value| match value {
        Value::String(text) => text,
        other => other.to_string(),
    };
    filled.map(text).collect()
}

/// The full path of a program, which some need to find what belongs to them.
fn find(program: &str) -> Option<PathBuf> {
    let endings: &[&str] = match cfg!(windows) {
        true => &["", ".exe", ".cmd", ".bat"],
        false => &[""],
    };
    let is_there = |folder: &Path| {
        let mut paths = endings
            .iter()
            .map(|ending| folder.join(format!("{program}{ending}")));
        paths.find(|path| is_program(path))
    };
    if Path::new(program).components().count() > 1 {
        return is_there(Path::new(""));
    }
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths).find_map(|folder| is_there(&folder))
}

fn is_program(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let data = path.metadata();
        data.is_ok_and(|data| data.is_file() && data.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    path.is_file()
}

impl Debuggers {
    pub fn builtin() -> Self {
        Self::parse(include_str!("../debuggers.toml")).expect("debuggers.toml is valid")
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        toml::from_str(text).map_err(|error: toml::de::Error| error.message().to_owned())
    }

    /// Adds debuggers, which take precedence over ones with the same name and
    /// over ones for the same language.
    pub fn with(mut self, mut preferred: Self) -> Self {
        let known = |debugger: &Debugger| preferred.named(&debugger.name).is_some();
        self.all.retain(|debugger| !known(debugger));
        preferred.all.append(&mut self.all);
        preferred
    }

    pub fn named(&self, name: &str) -> Option<&Debugger> {
        self.all.iter().find(|debugger| debugger.name == name)
    }

    pub fn for_language(&self, language: &str) -> impl Iterator<Item = &Debugger> {
        let knows = move |debugger: &&Debugger| debugger.languages.iter().any(|l| l == language);
        self.all.iter().filter(knows)
    }

    /// The debugger to use for a language: the chosen one, or else the first
    /// one that is installed. This starts programs and takes a moment.
    pub fn choose(
        &self,
        language: &str,
        chosen: Option<&str>,
        project: &Path,
    ) -> Result<&Debugger, String> {
        if let Some(debugger) = chosen.and_then(|name| self.named(name)) {
            debugger.installed(project)?;
            return Ok(debugger);
        }
        let mut missing = Vec::new();
        for debugger in self.for_language(language) {
            match debugger.installed(project) {
                Ok(()) => return Ok(debugger),
                Err(problem) => missing.push(problem),
            }
        }
        Err(match missing.is_empty() {
            true => format!(
                "No debugger is known for {language}. \
                 One can be added to the settings file as [[debugger]]."
            ),
            false => format!("No debugger is installed.\n\n{}", missing.join("\n")),
        })
    }
}

impl Debugger {
    /// Whether it seems to be there, or else what is missing. Unlike
    /// [`Self::installed`] this never starts what belongs to the project, as
    /// opening one must not run its code.
    pub fn found(&self, project: &Path) -> Result<(), String> {
        match self.program(project)? {
            Some(program) if program.starts_with(project) => Ok(()),
            _ => self.installed(project),
        }
    }

    /// Whether it can be used, or else what is missing.
    pub fn installed(&self, project: &Path) -> Result<(), String> {
        let command = self.program(project)?;
        // Some look for what they need in the current folder first, so it must
        // not be the one of the project.
        let folder = command.as_ref().and_then(|command| command.parent());
        let folder = folder.unwrap_or(Path::new("/")).to_owned();
        let mut blanks = Blanks::new();
        blanks.insert("project".into(), project.display().to_string().into());
        if let Some(command) = command {
            blanks.insert("command".into(), command.display().to_string().into());
        }
        let words = fill_words(&self.check, &blanks);
        let Some((program, args)) = words.split_first() else {
            return Ok(());
        };
        let mut check = background_command(program);
        check.args(args).current_dir(folder).stdin(Stdio::null());
        match check.output() {
            Ok(output) if output.status.success() => Ok(()),
            _ => Err(self.missing(&format!("`{}` does not work", words.join(" ")))),
        }
    }

    fn missing(&self, what: &str) -> String {
        format!("{}: {what}. {}", self.name, self.install)
            .trim()
            .into()
    }

    /// The program to start, unless it is only connected to.
    fn program(&self, project: &Path) -> Result<Option<PathBuf>, String> {
        let mut blanks = Blanks::new();
        blanks.insert("project".into(), project.display().to_string().into());
        let names = fill_words(self.command.all(), &blanks);
        if names.is_empty() {
            return match self.connect.is_some() {
                true => Ok(None),
                false => Err(format!(
                    "{}: its definition has neither `command` nor `connect`.",
                    self.name
                )),
            };
        }
        let found = names.iter().find_map(|name| find(name));
        let name = names.last().map_or("", |name| name);
        let missing = || self.missing(&format!("{name} was not found"));
        found.map(Some).ok_or_else(missing)
    }

    /// The command that starts it. Fills in what can be known by asking.
    pub(crate) fn command(
        &self,
        project: &Path,
        blanks: &mut Blanks,
    ) -> Result<Option<(PathBuf, Vec<String>)>, String> {
        let program = self.program(project)?;
        blanks.insert("project".into(), project.display().to_string().into());
        if let Some(program) = &program {
            blanks.insert("command".into(), program.display().to_string().into());
        }
        for (name, command) in &self.values {
            let Some((program, args)) = command.split_first() else {
                continue;
            };
            let mut command = background_command(program);
            command.args(args).current_dir(project).stdin(Stdio::null());
            // What it is for is left out if it does not work.
            if let Ok(output) = command.output()
                && output.status.success()
            {
                let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
                blanks.insert(name.clone(), text.into());
            }
        }
        Ok(program.map(|program| (program, fill_words(&self.args, blanks))))
    }

    /// The variables to start it with that are not set yet.
    pub(crate) fn own_environment(&self) -> impl Iterator<Item = (&String, &String)> {
        let all = self.environment.iter();
        all.filter(|(name, _)| std::env::var_os(name).is_none())
    }

    /// Whether the program gets a terminal that Verso made for it.
    pub fn wants_terminal(&self) -> bool {
        let asks = |text: &str| text.contains("${terminal}");
        let request = |map: &Option<Map<String, Value>>| {
            let map = map.clone().map(Value::Object);
            map.is_some_and(|map| asks(&map.to_string()))
        };
        self.args.iter().any(|arg| asks(arg)) || request(&self.launch)
    }

    /// The kinds of exceptions that are found by their functions.
    pub(crate) fn own_filters(&self) -> Vec<Filter> {
        let own = self.exceptions.iter().map(|own| Filter {
            id: format!("functions:{}", own.name),
            name: own.name.clone(),
            on: true,
        });
        own.collect()
    }

    pub fn can_attach(&self) -> bool {
        self.attach.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn blanks_are_filled_and_unknown_ones_left_out() {
        let mut blanks = Blanks::new();
        blanks.insert("args".into(), json!(["a", "b c"]));
        blanks.insert("port".into(), json!(12));
        blanks.insert("folder".into(), json!("/x"));
        let given = json!({
            "args": "${args}", "at": "127.0.0.1:${port}", "port": "${port}", "gone": "${pid}",
            "list": ["in ${folder}/y", "with ${pid}", 3], "plain": true
        });
        assert_eq!(
            fill(&given, &blanks).unwrap(),
            json!({
                "args": ["a", "b c"], "at": "127.0.0.1:12", "port": 12,
                "list": ["in /x/y", 3], "plain": true
            })
        );
    }

    #[test]
    fn own_definitions_come_first() {
        let own = "[[debugger]]\nname = \"Mine\"\ncommand = \"no-such-debugger\"\n\
                   languages = [\"rust\"]\ninstall = \"Ask me.\"\n\
                   [[debugger]]\nname = \"GDB\"\ncommand = [\"a\", \"b\"]\nlanguages = [\"x\"]";
        let all = Debuggers::builtin().with(Debuggers::parse(own).unwrap());
        assert_eq!(all.for_language("rust").next().unwrap().name, "Mine");
        assert_eq!(all.named("GDB").unwrap().languages, ["x"]);
        assert_eq!(all.all.iter().filter(|d| d.name == "GDB").count(), 1);
        let project = Path::new("/");
        let missing = all.choose("rust", Some("Mine"), project).unwrap_err();
        assert_eq!(missing, "Mine: no-such-debugger was not found. Ask me.");
        assert!(all.choose("cobol", None, project).is_err());
        // The command is told as it was run.
        let broken = "[[debugger]]\nname = \"Broken\"\ncommand = \"git\"\nlanguages = [\"x\"]\n\
                      check = [\"${command}\", \"no-such-action\"]";
        let broken = Debuggers::parse(broken).unwrap();
        let problem = broken.choose("x", None, project).unwrap_err();
        assert!(
            problem.contains("no-such-action` does not work"),
            "{problem}"
        );
        assert!(!problem.contains("${"), "{problem}");
        assert!(Debuggers::parse("[[debugger]]\nname = 3").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn looking_for_debuggers_runs_nothing_of_the_project() {
        use std::os::unix::fs::PermissionsExt;
        let project = tempfile::tempdir().unwrap();
        let project = project.path();
        let ran = project.join("ran");
        let own = project.join("tool");
        std::fs::write(&own, format!("#!/bin/sh\npwd > '{}'\n", ran.display())).unwrap();
        std::fs::set_permissions(&own, std::fs::Permissions::from_mode(0o755)).unwrap();
        let text = "[[debugger]]\nname = \"Own\"\ncommand = \"${project}/tool\"\n\
                    check = [\"${command}\"]\nlanguages = [\"x\"]\n\
                    [[debugger]]\nname = \"Other\"\ncommand = \"sh\"\n\
                    check = [\"${command}\", \"-c\", \"test ! -e tool\"]\nlanguages = [\"x\"]";
        let all = Debuggers::parse(text).unwrap();
        assert_eq!(all.named("Own").unwrap().found(project), Ok(()));
        assert!(!ran.exists());
        // Others are tried, but not inside the project.
        assert_eq!(all.named("Other").unwrap().found(project), Ok(()));
        // It is asked for once something is debugged.
        assert!(all.choose("x", None, project).is_ok() && ran.exists());
    }
}
