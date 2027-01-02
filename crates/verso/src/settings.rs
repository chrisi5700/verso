//! The user's settings: a TOML file that can be edited by hand or through the
//! settings page. Values that make no sense are reported and the last good
//! ones stay in force.

use crate::command::{self, Command};
use crate::theme::{self, COLORS, Look, file::Theme};
use crate::window::{Files, Mode};
use gpui::{App, Global, Keystroke, WindowAppearance};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::SystemTime;
use toml_edit::{DocumentMut, Item, Table, Value};
use verso_agent::Agent;
use verso_debug::Debuggers;
use verso_lang::Servers;
use verso_model::OpenRouter;

pub const FONT_SIZES: std::ops::RangeInclusive<f32> = 8.0..=32.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ThemeChoice {
    Dark,
    Light,
    System,
    /// One that is built in or from a file, by its name.
    Named(String),
}

/// The projects whose code may be sent to models. The agent is not meant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SendCode {
    From(Vec<String>),
    Everywhere,
}

impl SendCode {
    pub fn allows(&self, root: &str) -> bool {
        match self {
            Self::Everywhere => true,
            Self::From(roots) => roots.iter().any(|known| known == root),
        }
    }

    /// Allows one project, and no longer all of them.
    pub fn with(&self, root: &str) -> Self {
        let Self::From(mut roots) = self.without(root) else {
            return self.clone();
        };
        roots.push(root.to_owned());
        Self::From(roots)
    }

    pub fn without(&self, root: &str) -> Self {
        match self {
            Self::Everywhere => Self::From(Vec::new()),
            Self::From(roots) => {
                let others = roots.iter().filter(|known| *known != root);
                Self::From(others.cloned().collect())
            }
        }
    }
}

/// The program that is an agent, and arguments to add.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    pub command: String,
    pub arguments: Vec<String>,
}

impl Program {
    fn called(command: &str) -> Self {
        Self {
            command: command.into(),
            arguments: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub theme: ThemeChoice,
    pub colors: Vec<(usize, u32)>,
    pub ui_font: String,
    pub ui_size: f32,
    pub code_font: String,
    pub code_size: f32,
    pub old_code: Mode,
    pub changes: Files,
    /// Whether files that Git ignores are among all files.
    pub ignored: bool,
    /// Whether the system says when an agent stops out of view.
    pub notify: bool,
    /// How many turns in a row agents may cause without the reader.
    pub agent_turns: u32,
    /// Shortcuts that differ from the default. An empty one means none.
    pub shortcuts: BTreeMap<&'static str, String>,
    /// Language servers added by the user, in the form of `servers.toml`.
    pub servers: String,
    /// Debuggers added by the user, in the form of `debuggers.toml`.
    pub debuggers: String,
    pub claude: Program,
    pub codex: Program,
    /// For new terminals. Without a command it is the one of the system.
    pub shell: Program,
    /// The models for text and for quick choices, as OpenRouter names them.
    pub write_model: String,
    pub decide_model: String,
    pub send_code: SendCode,
    /// Whether heavy commands of agents wait for each other.
    pub queue: bool,
    /// Whether models name those commands, which costs a little.
    pub name_commands: bool,
    /// The world that collects what the user does. Empty if there is none.
    pub vers_file: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::Dark,
            colors: Vec::new(),
            ui_font: theme::DEFAULT_UI_FONT.into(),
            ui_size: theme::DEFAULT_UI_SIZE,
            code_font: theme::DEFAULT_CODE_FONT.into(),
            code_size: theme::DEFAULT_CODE_SIZE,
            old_code: Mode::Below,
            changes: Files::List,
            ignored: false,
            notify: true,
            agent_turns: 20,
            shortcuts: BTreeMap::new(),
            servers: String::new(),
            debuggers: String::new(),
            claude: Program::called("claude"),
            codex: Program::called("codex"),
            shell: Program::called(""),
            write_model: OpenRouter::WRITES.into(),
            decide_model: OpenRouter::DECIDES.into(),
            send_code: SendCode::From(Vec::new()),
            queue: true,
            name_commands: false,
            vers_file: String::new(),
        }
    }
}

pub const THEMES: [(&str, ThemeChoice); 3] = [
    ("dark", ThemeChoice::Dark),
    ("light", ThemeChoice::Light),
    ("system", ThemeChoice::System),
];
pub const OLD_CODE: [(&str, Mode); 3] = [
    ("below", Mode::Below),
    ("in-place", Mode::InPlace),
    ("unfolded", Mode::Unfolded),
];
pub const CHANGES: [(&str, Files); 3] = [
    ("list", Files::List),
    ("tree", Files::Tree),
    ("purpose", Files::Purpose),
];
pub const IGNORED: [(&str, bool); 2] = [("show", true), ("hide", false)];
pub const QUEUE: [(&str, bool); 2] = [("on", true), ("off", false)];
pub const NAME_COMMANDS: [(&str, bool); 2] = [("on", true), ("off", false)];
pub const AGENT_TURNS: [(&str, u32); 4] = [("5", 5), ("10", 10), ("20", 20), ("50", 50)];
pub const NOTIFY: [(&str, bool); 2] = [("on", true), ("off", false)];

impl Settings {
    pub fn program(&self, agent: Agent) -> &Program {
        match agent {
            Agent::Claude => &self.claude,
            Agent::Codex => &self.codex,
        }
    }

    /// Reads the file, keeping what `last` says wherever it cannot be used.
    fn parse(document: &DocumentMut, last: &Self, themes: &[Theme]) -> (Self, Vec<String>) {
        let mut reader = Reader {
            problems: Vec::new(),
        };
        let mut settings = Self::default();
        for (key, item) in document.iter() {
            let last = last.clone();
            match key {
                "theme" => settings.theme = reader.theme(key, item, themes, last.theme),
                "old-code" => {
                    settings.old_code = reader.choice(key, item, &OLD_CODE, last.old_code);
                }
                "changes" => {
                    settings.changes = reader.choice(key, item, &CHANGES, last.changes);
                }
                "ignored-files" => {
                    settings.ignored = reader.choice(key, item, &IGNORED, last.ignored);
                }
                "notifications" => {
                    settings.notify = reader.choice(key, item, &NOTIFY, last.notify);
                }
                "vers-file" => settings.vers_file = reader.text(key, item, last.vers_file),
                "agent-turns" => {
                    settings.agent_turns = reader.choice(key, item, &AGENT_TURNS, last.agent_turns);
                }
                "font" => {
                    for (key, item) in reader.table(key, item) {
                        let name = format!("font.{key}");
                        let last = last.clone();
                        match key {
                            "interface" => {
                                settings.ui_font = reader.text(&name, item, last.ui_font);
                            }
                            "interface-size" => {
                                settings.ui_size = reader.size(&name, item, last.ui_size);
                            }
                            "code" => {
                                settings.code_font = reader.text(&name, item, last.code_font);
                            }
                            "code-size" => {
                                settings.code_size = reader.size(&name, item, last.code_size);
                            }
                            _ => reader.unknown(&name),
                        }
                    }
                }
                "colors" => {
                    for (key, item) in reader.table(key, item) {
                        let name = format!("colors.{key}");
                        let Some(index) = COLORS.iter().position(|color| color.0 == key) else {
                            reader.unknown(&name);
                            continue;
                        };
                        let color = item.as_str().and_then(parse_color);
                        let old = last.colors.iter().find(|(i, _)| *i == index);
                        if color.is_none() {
                            reader.problem(&name, "should look like \"#1a2b3c\"");
                        }
                        let color = color.or(old.map(|(_, color)| *color));
                        settings.colors.extend(color.map(|color| (index, color)));
                    }
                }
                "shortcuts" => {
                    for (key, item) in reader.table(key, item) {
                        let name = format!("shortcuts.{key}");
                        let Some(command) = Command::from_id(key) else {
                            reader.unknown(&name);
                            continue;
                        };
                        match item.as_str().filter(|keys| valid_shortcut(keys)) {
                            Some(keys) => {
                                settings.shortcuts.insert(command.id(), keys.to_owned());
                            }
                            None => {
                                reader.problem(&name, "is not a shortcut, such as \"ctrl-p\"");
                                let old = last.shortcuts.get(command.id());
                                let old = old.map(|keys| (command.id(), keys.clone()));
                                settings.shortcuts.extend(old);
                            }
                        }
                    }
                }
                // The first one there was is Claude Code.
                "agent" | "codex" | "shell" => {
                    let (program, last) = match key {
                        "agent" => (&mut settings.claude, last.claude),
                        "codex" => (&mut settings.codex, last.codex),
                        _ => (&mut settings.shell, last.shell),
                    };
                    let table = key;
                    for (key, item) in reader.table(key, item) {
                        let name = format!("{table}.{key}");
                        let last = last.clone();
                        match key {
                            "command" => {
                                program.command = reader.text(&name, item, last.command);
                            }
                            "arguments" => {
                                program.arguments = reader.texts(&name, item, last.arguments);
                            }
                            _ => reader.unknown(&name),
                        }
                    }
                }
                "models" => {
                    for (key, item) in reader.table(key, item) {
                        let name = format!("models.{key}");
                        let last = last.clone();
                        match key {
                            "write" => {
                                settings.write_model = reader.text(&name, item, last.write_model);
                            }
                            "decide" => {
                                settings.decide_model = reader.text(&name, item, last.decide_model);
                            }
                            "queue" => {
                                settings.queue = reader.choice(&name, item, &QUEUE, last.queue);
                            }
                            "name-commands" => {
                                settings.name_commands =
                                    reader.choice(&name, item, &NAME_COMMANDS, last.name_commands);
                            }
                            "send-code" => {
                                // Anything unclear must not send more than before.
                                settings.send_code = match item.as_bool() {
                                    Some(true) => SendCode::Everywhere,
                                    Some(false) => SendCode::From(Vec::new()),
                                    None => {
                                        let nowhere = Vec::new();
                                        SendCode::From(reader.texts(&name, item, nowhere))
                                    }
                                };
                            }
                            _ => reader.unknown(&name),
                        }
                    }
                }
                "server" => {
                    let mut servers = DocumentMut::new();
                    servers.insert(key, item.clone());
                    let servers = servers.to_string();
                    settings.servers = match Servers::parse(&servers) {
                        Ok(_) => servers,
                        Err(error) => {
                            reader.problem(key, &format!("cannot be used: {error}"));
                            last.servers
                        }
                    };
                }
                "debugger" => {
                    let mut debuggers = DocumentMut::new();
                    debuggers.insert(key, item.clone());
                    let debuggers = debuggers.to_string();
                    settings.debuggers = match Debuggers::parse(&debuggers) {
                        Ok(_) => debuggers,
                        Err(error) => {
                            reader.problem(key, &format!("cannot be used: {error}"));
                            last.debuggers
                        }
                    };
                }
                _ => reader.unknown(key),
            }
        }
        for (first, second, keys) in settings.conflicts() {
            reader.problems.push(format!(
                "{keys} is used for both \"{}\" and \"{}\"",
                first.name(),
                second.name()
            ));
        }
        (settings, reader.problems)
    }

    /// The shortcut for a command, if it has one.
    pub fn shortcut(&self, command: Command) -> Option<String> {
        let keys = match self.shortcuts.get(command.id()) {
            Some(keys) => keys,
            None => command.default_keys()?,
        };
        (!keys.is_empty()).then(|| command::expand(keys))
    }

    /// The language servers to choose from.
    pub fn servers(&self) -> Servers {
        let builtin = Servers::builtin();
        match Servers::parse(&self.servers) {
            Ok(added) => builtin.with(added),
            Err(_) => builtin,
        }
    }

    /// The debuggers to choose from.
    pub fn debuggers(&self) -> Debuggers {
        let builtin = Debuggers::builtin();
        match Debuggers::parse(&self.debuggers) {
            Ok(added) => builtin.with(added),
            Err(_) => builtin,
        }
    }

    /// Pairs of commands with the same shortcut.
    pub fn conflicts(&self) -> Vec<(Command, Command, String)> {
        let mut seen = BTreeMap::new();
        let mut conflicts = Vec::new();
        for &command in Command::ALL {
            let Some(keys) = self.shortcut(command) else {
                continue;
            };
            match seen.get(&keys) {
                Some(&first) => conflicts.push((first, command, keys)),
                None => drop(seen.insert(keys, command)),
            }
        }
        conflicts
    }
}

struct Reader {
    problems: Vec<String>,
}

impl Reader {
    fn problem(&mut self, name: &str, problem: &str) {
        self.problems.push(format!("{name} {problem}"));
    }

    fn unknown(&mut self, name: &str) {
        self.problem(name, "is not a setting");
    }

    fn table<'a>(&mut self, name: &str, item: &'a Item) -> Vec<(&'a str, &'a Item)> {
        match item.as_table_like() {
            Some(table) => table.iter().collect(),
            None => {
                self.problem(name, "should be a section");
                Vec::new()
            }
        }
    }

    fn choice<T: Copy>(&mut self, name: &str, item: &Item, all: &[(&str, T)], last: T) -> T {
        let text = item.as_str();
        match all.iter().find(|(choice, _)| Some(*choice) == text) {
            Some((_, value)) => *value,
            None => {
                let names: Vec<_> = all.iter().map(|(name, _)| *name).collect();
                self.problem(name, &format!("should be one of {}", names.join(", ")));
                last
            }
        }
    }

    fn theme(
        &mut self,
        name: &str,
        item: &Item,
        themes: &[Theme],
        last: ThemeChoice,
    ) -> ThemeChoice {
        let text = item.as_str().unwrap_or_default();
        if let Some((_, theme)) = THEMES.into_iter().find(|(known, _)| *known == text) {
            return theme;
        }
        if theme_named(themes, text).is_some() {
            return ThemeChoice::Named(text.to_owned());
        }
        self.problem(
            name,
            "should be dark, light, system or a theme listed on this page",
        );
        // The file it was in may be gone.
        match last {
            ThemeChoice::Named(last) if theme_named(themes, &last).is_none() => ThemeChoice::Dark,
            last => last,
        }
    }

    fn text(&mut self, name: &str, item: &Item, last: String) -> String {
        match item.as_str() {
            Some(text) if !text.trim().is_empty() => text.to_owned(),
            _ => {
                self.problem(name, "should be text in quotes");
                last
            }
        }
    }

    fn texts(&mut self, name: &str, item: &Item, last: Vec<String>) -> Vec<String> {
        let texts = item.as_array().map(|items| items.iter().map(Value::as_str));
        let texts = texts.and_then(|texts| texts.collect::<Option<Vec<_>>>());
        match texts {
            Some(texts) => texts.into_iter().map(String::from).collect(),
            None => {
                self.problem(name, "should be a list of texts in quotes");
                last
            }
        }
    }

    fn size(&mut self, name: &str, item: &Item, last: f32) -> f32 {
        let number = item.as_float().or(item.as_integer().map(|n| n as f64));
        match number.map(|number| number as f32) {
            Some(size) if FONT_SIZES.contains(&size) => size,
            _ => {
                let (from, to) = FONT_SIZES.into_inner();
                self.problem(name, &format!("should be a number from {from} to {to}"));
                last
            }
        }
    }
}

fn parse_color(text: &str) -> Option<u32> {
    let digits = text.strip_prefix('#').filter(|digits| digits.len() == 6)?;
    u32::from_str_radix(digits, 16).ok()
}

fn valid_shortcut(keys: &str) -> bool {
    let keys = command::expand(keys);
    keys.split_whitespace()
        .all(|key| Keystroke::parse_with_os(key, command::current_os()).is_ok())
}

/// The settings in force and where they came from.
struct Store {
    settings: Settings,
    problems: Vec<String>,
    document: DocumentMut,
    /// `None` keeps everything in memory, for tests.
    path: Option<PathBuf>,
    modified: Option<SystemTime>,
    themes: Themes,
}

/// The themes in the folder beside the settings file.
#[derive(Default)]
struct Themes {
    all: Vec<Theme>,
    problems: Vec<String>,
    /// The files they were read from, and when those were changed.
    files: Vec<(PathBuf, Option<SystemTime>)>,
}

impl Global for Store {}

pub fn default_path() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("verso").join("settings.toml"))
}

/// Puts the settings in force. Must be called before anything else here.
pub fn init(path: Option<PathBuf>, cx: &mut App) {
    cx.set_global(Store {
        settings: Settings::default(),
        problems: Vec::new(),
        document: DocumentMut::new(),
        path,
        modified: None,
        themes: Themes::default(),
    });
    apply(cx);
    reload(cx);
}

pub fn get(cx: &App) -> &Settings {
    &cx.global::<Store>().settings
}

pub fn problems(cx: &App) -> &[String] {
    &cx.global::<Store>().problems
}

pub fn path(cx: &App) -> Option<PathBuf> {
    cx.global::<Store>().path.clone()
}

/// Finds a theme among those `from_files` or, failing that, the built-in ones.
fn theme_named<'a>(from_files: &'a [Theme], name: &str) -> Option<&'a Theme> {
    let mut all = from_files.iter().chain(theme::built_in::all());
    all.find(|theme| theme.name == name)
}

/// The themes that are not built in.
pub fn themes(cx: &App) -> &[Theme] {
    &cx.global::<Store>().themes.all
}

/// Where themes are looked for.
pub fn themes_folder(cx: &App) -> Option<PathBuf> {
    Some(path(cx)?.parent()?.join("themes"))
}

/// Reads the themes again if a file was added, removed or edited. Returns
/// whether that was so.
fn reload_themes(cx: &mut App) -> bool {
    let files = themes_folder(cx).map(|folder| theme::file::files_in(&folder));
    let files = files.into_iter().flatten().map(|path| {
        let modified = path.metadata().and_then(|data| data.modified()).ok();
        (path, modified)
    });
    let files: Vec<_> = files.collect();
    if files == cx.global::<Store>().themes.files {
        return false;
    }
    let mut themes = Themes::default();
    for (path, _) in &files {
        match theme::file::read(path) {
            Ok(theme) => themes.all.push(theme),
            Err(why) => {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                themes.problems.push(format!("The theme {name} {why}"));
            }
        }
    }
    themes.files = files;
    cx.global_mut::<Store>().themes = themes;
    true
}

/// Reads the file and the themes again if they were edited.
pub fn reload(cx: &mut App) {
    let new_themes = reload_themes(cx);
    let store = cx.global::<Store>();
    let Some(path) = &store.path else {
        return;
    };
    let modified = path.metadata().and_then(|data| data.modified()).ok();
    if modified == store.modified {
        if new_themes {
            use_document(cx);
            apply(cx);
        }
        return;
    }
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => {
            let problem = format!("The settings file could not be read: {error}");
            let store = cx.global_mut::<Store>();
            store.modified = modified;
            store.problems = vec![problem];
            return;
        }
    };
    let parsed = text.parse::<DocumentMut>();
    let store = cx.global_mut::<Store>();
    store.modified = modified;
    match parsed {
        Ok(document) => {
            store.document = document;
            use_document(cx);
            if new_themes {
                apply(cx);
            }
        }
        Err(error) => {
            store.problems = vec![format!("The settings file has a mistake: {error}")];
        }
    }
}

/// Changes one setting, or with `None` returns it to the default. The rest of
/// the file, including comments, stays as it is.
pub fn set(section: Option<&str>, key: &str, value: Option<Value>, cx: &mut App) {
    // Edits made outside must not be lost.
    reload(cx);
    let store = cx.global_mut::<Store>();
    let mistake = |problem: &String| problem.starts_with("The settings file");
    if store.problems.iter().any(mistake) {
        // Writing now would destroy what the user is in the middle of typing.
        return;
    }
    let mut document = store.document.clone();
    let table = match section {
        None => Some(document.as_table_mut()),
        Some(name) => document
            .entry(name)
            .or_insert_with(|| Item::Table(Table::new()))
            .as_table_mut(),
    };
    let Some(table) = table else {
        store.problems = vec![format!("{} should be a section", section.unwrap_or(key))];
        return;
    };
    match value {
        Some(value) => drop(table.insert(key, Item::Value(value))),
        None => drop(table.remove(key)),
    }
    if let Some(path) = &store.path {
        if let Err(error) = write(path, &document.to_string()) {
            store.problems = vec![format!("The settings could not be saved: {error}")];
            return;
        }
        store.modified = path.metadata().and_then(|data| data.modified()).ok();
    }
    store.document = document;
    use_document(cx);
}

/// Replaces the file in one step, so that a crash cannot leave half of it.
fn write(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    // Settings are often a link into a folder of dotfiles.
    let path = path.canonicalize().unwrap_or_else(|_| path.to_owned());
    if let Some(directory) = path.parent() {
        std::fs::create_dir_all(directory)?;
    }
    let temporary = path.with_extension("toml.new");
    std::fs::write(&temporary, text)?;
    std::fs::rename(temporary, path)
}

fn use_document(cx: &mut App) {
    let store = cx.global_mut::<Store>();
    let (settings, problems) = Settings::parse(&store.document, &store.settings, &store.themes.all);
    store.problems = problems;
    store.problems.extend(store.themes.problems.iter().cloned());
    if settings != store.settings {
        store.settings = settings;
        apply(cx);
    }
}

/// Also called when the system switches between light and dark.
pub fn apply(cx: &mut App) {
    let settings = get(cx).clone();
    let theme = match &settings.theme {
        ThemeChoice::Named(name) => theme_named(themes(cx), name),
        _ => None,
    };
    let dark = match settings.theme {
        ThemeChoice::Named(_) => theme.is_none_or(|theme| theme.dark),
        ThemeChoice::Dark => true,
        ThemeChoice::Light => false,
        ThemeChoice::System => matches!(
            cx.window_appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        ),
    };
    let look = Look {
        dark,
        theme: theme.map(|theme| theme.colors),
        colors: settings.colors.clone(),
        ui_font: settings.ui_font.clone(),
        code_font: settings.code_font.clone(),
        ui_size: settings.ui_size,
        code_size: settings.code_size,
    };
    theme::apply(&look, cx);
    command::bind(&settings, cx);
    cx.refresh_windows();
}

/// Calls back whenever settings or their problems change.
pub fn observe<T: 'static>(
    cx: &mut gpui::Context<T>,
    window: &gpui::Window,
    changed: impl FnMut(&mut T, &mut gpui::Window, &mut gpui::Context<T>) + 'static,
) {
    cx.observe_global_in::<Store>(window, changed).detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    fn parse(text: &str) -> (Settings, Vec<String>) {
        Settings::parse(&text.parse().unwrap(), &Settings::default(), &[])
    }

    #[test]
    fn bad_values_are_reported_and_the_rest_is_used() {
        let (settings, problems) = parse(
            r##"
            theme = "pink"
            [font]
            code-size = 18
            interface-size = 900
            [colors]
            text = "#ffffff"
            nothing = "#000000"
            [shortcuts]
            go-to-file = "hyper-p"
            next-change = "ctrl-shift-p"
            "##,
        );
        assert_eq!(settings.code_size, 18.);
        assert_eq!(settings.ui_size, theme::DEFAULT_UI_SIZE);
        assert_eq!(settings.colors.len(), 1);
        assert_eq!(settings.theme, ThemeChoice::Dark);
        let about = [
            "theme",
            "font.interface-size",
            "colors.nothing",
            "shortcuts.go-to-file",
        ];
        for (problem, about) in problems.iter().zip(about) {
            assert!(problem.starts_with(about), "{problem}");
        }
        assert!(problems[4].contains("Search commands") && problems[4].contains("Next change"));
        assert_eq!(problems.len(), 5);
    }

    #[gpui::test]
    fn changes_are_saved_beside_what_the_user_wrote(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("new").join("settings.toml");
        cx.update(|cx| {
            gpui_component::init(cx);
            init(Some(path.clone()), cx);
            // Not the code size, which tests running beside this one rely on.
            set(Some("font"), "interface-size", Some(16.into()), cx);
            assert_eq!(get(cx).ui_size, 16.);
        });
        let read = || std::fs::read_to_string(&path).unwrap();
        assert_eq!(read(), "[font]\ninterface-size = 16\n");

        // An edit from outside that was not noticed yet must survive.
        std::fs::write(&path, "# mine\ntheme = \"light\" # bright\n").unwrap();
        let later = SystemTime::now() + std::time::Duration::from_secs(5);
        // Opened each time, as saving puts another file in its place.
        let touch = |time| {
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(time).unwrap();
        };
        touch(later);
        cx.update(|cx| {
            set(None, "old-code", Some("unfolded".into()), cx);
            assert_eq!(get(cx).theme, ThemeChoice::Light);
            assert_eq!(get(cx).ui_size, theme::DEFAULT_UI_SIZE);
            set(None, "old-code", None, cx);
        });
        assert_eq!(read(), "# mine\ntheme = \"light\" # bright\n");

        // A file with a mistake is left alone.
        std::fs::write(&path, "theme = ").unwrap();
        touch(later + std::time::Duration::from_secs(5));
        cx.update(|cx| {
            set(None, "theme", Some("dark".into()), cx);
            assert_eq!(get(cx).theme, ThemeChoice::Light);
            assert_eq!(problems(cx).len(), 1);
        });
        assert_eq!(read(), "theme = ");
    }

    #[gpui::test]
    fn themes_are_found_beside_the_settings(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.toml");
        let folder = directory.path().join("themes");
        std::fs::create_dir(&folder).unwrap();
        let theme = r##"{ "colors": { "editor.background": "#010203" } }"##;
        std::fs::write(folder.join("Night.json"), theme).unwrap();
        std::fs::write(folder.join("broken.json"), "{").unwrap();
        std::fs::write(&path, "theme = \"Night\"\n").unwrap();
        cx.update(|cx| {
            gpui_component::init(cx);
            init(Some(path.clone()), cx);
            assert_eq!(get(cx).theme, ThemeChoice::Named("Night".into()));
            assert_eq!(theme::rgb(theme::EDITOR), gpui::rgb(0x010203));
            assert!(matches!(problems(cx), [one] if one.contains("broken.json")));

            // Built-in ones need no file, and one may take the place of theirs.
            set(None, "theme", Some("Gruvbox Dark".into()), cx);
            assert_eq!(theme::rgb(theme::EDITOR), gpui::rgb(0x282828));
            let own = folder.join("Gruvbox Dark.json");
            std::fs::write(&own, theme).unwrap();
            reload(cx);
            assert_eq!(theme::rgb(theme::EDITOR), gpui::rgb(0x010203));
            std::fs::remove_file(own).unwrap();
            reload(cx);
            assert_eq!(theme::rgb(theme::EDITOR), gpui::rgb(0x282828));
            set(None, "theme", Some("Night".into()), cx);

            // It goes away while it is in use.
            std::fs::remove_file(folder.join("Night.json")).unwrap();
            reload(cx);
            assert_eq!(get(cx).theme, ThemeChoice::Dark);
            assert_eq!(problems(cx).len(), 2);
            init(None, cx);
        });
    }

    #[test]
    fn the_agent_can_be_another_program() {
        let text = "[agent]\ncommand = \"other\"\narguments = [\"--model\", \"x\"]";
        let (settings, problems) = parse(text);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(settings.claude.command, "other");
        assert_eq!(settings.claude.arguments, ["--model", "x"]);
        assert_eq!(settings.codex, Settings::default().codex);
        let codex = parse("[codex]\ncommand = \"mine\"").0;
        assert_eq!(codex.program(Agent::Codex).command, "mine");
        assert_eq!(codex.program(Agent::Claude).command, "claude");
        assert_eq!(parse("[agent]\narguments = [1]").1.len(), 1);
    }

    #[test]
    fn code_is_sent_only_from_allowed_projects() {
        let send = |text: &str| parse(&format!("[models]\nsend-code = {text}")).0.send_code;
        assert!(!Settings::default().send_code.allows("/a"));
        assert!(send("true").allows("/a") && !send("false").allows("/a"));
        assert!(!send("\"yes\"").allows("/a"));
        let some = send("[\"/a\", \"/b\"]");
        assert!(some.allows("/a") && !some.allows("/a/c"));
        assert_eq!(some.without("/a"), SendCode::From(vec!["/b".into()]));
        assert_eq!(some.with("/a").with("/a"), some.with("/a"));
        let one = SendCode::Everywhere.with("/a");
        assert_eq!(one, SendCode::From(vec!["/a".into()]));
        assert_eq!(SendCode::Everywhere.without("/a"), SendCode::From(vec![]));
    }

    #[test]
    fn language_servers_can_be_added_and_replaced() {
        let (settings, problems) = parse(
            r#"
            [[server]]
            name = "clice"
            command = "/opt/clice"
            languages = { cpp = ["cpp"] }
            [[server]]
            name = "other"
            command = "other"
            languages = { zig = ["zig"] }
            "#,
        );
        assert!(problems.is_empty(), "{problems:?}");
        let servers = settings.servers();
        assert_eq!(servers.named("clice").unwrap().command, "/opt/clice");
        assert!(servers.named("other").is_some() && servers.named("rust-analyzer").is_some());
        assert_eq!(parse("server = 3").1.len(), 1);
    }

    #[test]
    fn debuggers_can_be_added_and_replaced() {
        let text = r#"
            [[debugger]]
            name = "GDB"
            command = "/opt/gdb"
            languages = ["cpp"]

            [debugger.launch]
            program = "${program}"

            [[debugger]]
            name = "Mine"
            connect = "127.0.0.1:4711"
            languages = ["other"]
        "#;
        let (settings, problems) = parse(text);
        assert!(problems.is_empty(), "{problems:?}");
        let debuggers = settings.debuggers();
        let named = |name: &str| debuggers.all.iter().filter(|d| d.name == name).count();
        assert_eq!((named("GDB"), named("Mine"), named("LLDB")), (1, 1, 1));
        assert_eq!(debuggers.for_language("cpp").next().unwrap().name, "GDB");
        assert_eq!(parse("debugger = 3").1.len(), 1);
    }
}
