//! The popup that finds files by name and commands.

use crate::branches::ago;
use crate::chats::agent_mark;
use crate::command::Command;
use crate::language::Languages;
use crate::project::short;
use crate::runs::Way;
use crate::search::{Hit, on_thread};
use crate::settings;
use crate::theme::{self, rgb, ui};
use crate::tree::Folder;
use crate::window::{count, ellipsis, list_row, muted};
use futures::channel::oneshot::Canceled;
use futures::future::Either;
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, KeyBinding, ScrollStrategy, SharedString,
    Stateful, Subscription, Task as Job, UniformListScrollHandle, Window, actions, div, prelude::*,
    svg, uniform_list,
};
use gpui_component::input::{Input, InputEvent, InputState};
use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use std::cmp::Reverse;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use verso_agent::{Agent, Chat, Load, workload};
use verso_core::RepoPath;
use verso_debug::Process;
use verso_git::{Commit, Repository};
use verso_lang::{Cancel, Symbol, SymbolKind};
use verso_run::{Chosen, Kind as TaskKind, Task};

/// Text starting with this searches commands instead of files.
const COMMAND_PREFIX: char = '>';
/// Text starting with this searches symbols by name.
const SYMBOL_PREFIX: char = '@';
/// Text starting with this searches earlier chats with the agent.
const CHAT_PREFIX: char = '#';
/// Text starting with this searches commits.
const COMMIT_PREFIX: char = '!';
/// Text starting with this searches what can be run, or is run itself.
const TASK_PREFIX: char = '$';
/// Text starting with this searches what can be debugged.
const DEBUG_PREFIX: char = '%';
/// Text starting with this searches what already runs, to debug it.
const PROCESS_PREFIX: char = '&';
/// Nobody reads further than this; typing more is quicker.
const MAX_RESULTS: usize = 200;
const ROW_HEIGHT: f32 = 26.;
/// How many commits before the current one are searched by title.
const MOST_COMMITS: usize = 5000;
/// Asking a language server for half a word is a waste.
const PAUSE: Duration = Duration::from_millis(150);
const VISIBLE_ROWS: usize = 14;

actions!(palette, [SelectNext, SelectPrevious, Close]);

pub fn bind_keys(cx: &mut App) {
    // The text field is inside the popup, and would otherwise take these.
    let context = Some("Palette > Input");
    cx.bind_keys([
        KeyBinding::new("down", SelectNext, context),
        KeyBinding::new("up", SelectPrevious, context),
        KeyBinding::new("escape", Close, context),
    ]);
}

/// What there is to search.
pub struct Sources {
    /// Those that can run now.
    pub commands: Vec<Command>,
    /// `None` until the repository has been read.
    pub files: Option<Arc<Folder>>,
    pub languages: Arc<Languages>,
    pub root: PathBuf,
    pub repository: Arc<Repository>,
    /// What was run last.
    pub last_task: Option<Task>,
    /// The debuggers that can attach to what runs.
    pub attachers: Vec<String>,
    /// The mode of each project.
    pub modes: Chosen,
    /// The chat that is shown already.
    pub chat: Option<String>,
    /// The chats that have a tab.
    pub open_chats: Vec<String>,
}

pub struct Palette {
    input: Entity<InputState>,
    sources: Sources,
    /// Read when they are first searched.
    chats: Option<Arc<Vec<Chat>>>,
    commits: Option<Arc<Vec<Commit>>>,
    tasks: Option<Arc<(Vec<Task>, Vec<String>)>>,
    processes: Option<Arc<Vec<Process>>>,
    /// Why there are no results.
    note: SharedString,
    cancel: Cancel,
    results: Vec<Found>,
    selected: usize,
    scroll: UniformListScrollHandle,
    searching: Option<Job<()>>,
    /// Enter was pressed before the results for the text were in.
    confirmed: bool,
    _changes: Subscription,
}

#[derive(Clone, Debug)]
enum Found {
    Command(Command),
    File {
        path: RepoPath,
        changed: bool,
    },
    Symbol {
        name: SharedString,
        hit: Hit,
    },
    Chat(Chat),
    Commit(Commit),
    /// Whether it is to be debugged.
    Task(Task, bool),
    /// With the debugger for it.
    Process(Process, String),
}

/// What the popup searches when it opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Files,
    Commands,
    Symbols,
    Chats,
    Commits,
    Tasks,
    Debug,
    Processes,
}

pub enum PaletteEvent {
    Run(Command),
    Open(RepoPath),
    Go(Hit),
    Chat(Chat),
    Commit(Commit),
    /// Run or debug something.
    Task(Task, Way),
    /// Debug what already runs, with this debugger.
    Attach(Process, String),
    Close,
}

impl EventEmitter<PaletteEvent> for Palette {}

impl Palette {
    pub fn new(kind: Kind, sources: Sources, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(
                "Go to file, or > for commands, @ symbols, # chats, ! commits and $ to run something",
            )
        });
        let changes = cx.subscribe_in(&input, window, |this, _, event, _, cx| match event {
            InputEvent::Change => this.search(cx),
            InputEvent::PressEnter { .. } => this.confirm(cx),
            InputEvent::Focus | InputEvent::Blur => {}
        });
        let mut this = Self {
            input,
            sources,
            chats: None,
            commits: None,
            tasks: None,
            processes: None,
            note: "".into(),
            cancel: Cancel::new(),
            results: Vec::new(),
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            searching: None,
            confirmed: false,
            _changes: changes,
        };
        this.start(kind, window, cx);
        this
    }

    #[cfg(test)]
    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        gpui::Focusable::focus_handle(self.input.read(cx), cx).is_focused(window)
    }

    /// Clears the text and searches files or commands.
    pub fn start(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| {
            let text = match kind {
                Kind::Commands => COMMAND_PREFIX.to_string(),
                Kind::Symbols => SYMBOL_PREFIX.to_string(),
                Kind::Chats => CHAT_PREFIX.to_string(),
                Kind::Commits => COMMIT_PREFIX.to_string(),
                Kind::Tasks => TASK_PREFIX.to_string(),
                Kind::Debug => DEBUG_PREFIX.to_string(),
                Kind::Processes => PROCESS_PREFIX.to_string(),
                Kind::Files => String::new(),
            };
            input.set_value(text, window, cx);
            input.focus(window, cx);
        });
        self.search(cx);
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value();
        self.cancel.cancel();
        self.note = "Nothing found".into();
        if let Some(name) = text.strip_prefix(SYMBOL_PREFIX) {
            self.search_symbols(name.trim().to_owned(), cx);
            return;
        }
        if let Some(title) = text.strip_prefix(CHAT_PREFIX) {
            self.search_chats(title.trim().to_owned(), cx);
            return;
        }
        if let Some(query) = text.strip_prefix(COMMIT_PREFIX) {
            self.search_commits(query.trim().to_owned(), cx);
            return;
        }
        if let Some(query) = text.strip_prefix(TASK_PREFIX) {
            self.search_tasks(query.trim().to_owned(), false, cx);
            return;
        }
        if let Some(query) = text.strip_prefix(DEBUG_PREFIX) {
            self.search_tasks(query.trim().to_owned(), true, cx);
            return;
        }
        if let Some(query) = text.strip_prefix(PROCESS_PREFIX) {
            self.search_processes(query.trim().to_owned(), cx);
            return;
        }
        let commands = self.sources.commands.clone();
        let files = self.sources.files.clone();
        let search = cx.background_executor().spawn(async move {
            match (text.strip_prefix(COMMAND_PREFIX), files) {
                (Some(query), _) => find_commands(&commands, query),
                (None, Some(files)) => find_files(&files, &text),
                (None, None) => Vec::new(),
            }
        });
        self.searching = Some(cx.spawn(async move |this, cx| {
            let results = search.await;
            // Fails only if the popup has closed.
            let _ = this.update(cx, |this, cx| {
                this.results = results;
                this.searching = None;
                this.select(0, cx);
                if std::mem::take(&mut this.confirmed) {
                    this.confirm(cx);
                }
            });
        }));
    }

    fn search_symbols(&mut self, name: String, cx: &mut Context<Self>) {
        self.results.clear();
        cx.notify();
        if name.is_empty() {
            self.note = "Type the name of a symbol".into();
            self.searching = None;
            return;
        }
        self.cancel = Languages::limit();
        let (cancel, languages) = (self.cancel.clone(), self.sources.languages.clone());
        let root = self.sources.root.clone();
        self.searching = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            let asked = languages.clone();
            let mut found = on_thread(move || {
                let symbols = asked.symbols(&name, &cancel)?;
                Ok::<_, String>(find_symbols(symbols, &name, &root))
            });
            let found = loop {
                let pause = cx.background_executor().timer(PAUSE * 2);
                match futures::future::select(&mut found, pause).await {
                    Either::Left((found, _)) => break found,
                    Either::Right(_) => {}
                }
                let note = languages.waiting().unwrap_or_default();
                let shown = this.update(cx, |this, cx| {
                    this.note = note.into();
                    cx.notify();
                });
                if shown.is_err() {
                    return;
                }
            };
            let found = found.unwrap_or_else(|_: Canceled| Ok(Vec::new()));
            // Fails only if the popup has closed.
            let _ = this.update(cx, |this, cx| {
                this.searching = None;
                this.note = "Nothing found".into();
                match found {
                    Ok(found) => this.results = found,
                    Err(problem) => this.note = SharedString::from(problem),
                }
                this.select(0, cx);
                if std::mem::take(&mut this.confirmed) {
                    this.confirm(cx);
                }
            });
        }));
    }

    fn search_chats(&mut self, title: String, cx: &mut Context<Self>) {
        self.note = "No earlier chat was found for this folder".into();
        let (root, shown) = (self.sources.root.clone(), self.sources.chat.clone());
        let chats = self.chats.clone();
        let settings = settings::get(cx);
        let commands = Agent::ALL.map(|agent| (agent, settings.program(agent).command.clone()));
        let search = cx.background_executor().spawn(async move {
            let chats = chats.unwrap_or_else(|| {
                // They are asked at the same time, as some take a while.
                let mut chats: Vec<Chat> = std::thread::scope(|scope| {
                    let asked = commands.map(|(agent, command)| {
                        let root = &root;
                        scope.spawn(move || verso_agent::chats(agent, &command, root))
                    });
                    let found = asked.into_iter().filter_map(|asked| asked.join().ok());
                    found.flatten().collect()
                });
                chats.sort_by_key(|chat| Reverse(chat.changed));
                chats.retain(|chat| Some(&chat.id) != shown.as_ref());
                Arc::new(chats)
            });
            (find_chats(&chats, &title), chats)
        });
        self.searching = Some(cx.spawn(async move |this, cx| {
            let (results, chats) = search.await;
            // Fails only if the popup has closed.
            let _ = this.update(cx, |this, cx| {
                this.chats = Some(chats);
                this.results = results;
                this.searching = None;
                this.select(0, cx);
                if std::mem::take(&mut this.confirmed) {
                    this.confirm(cx);
                }
            });
        }));
    }

    fn search_commits(&mut self, query: String, cx: &mut Context<Self>) {
        self.note = "No commit was found".into();
        // What the changes can show instead comes first.
        let others = [
            Command::ShowUncommitted,
            Command::ShowBranch,
            Command::ShowCommits,
        ];
        let others = others
            .into_iter()
            .filter(|command| query.is_empty() && self.sources.commands.contains(command));
        let mut results: Vec<_> = others.map(Found::Command).collect();
        let first = results.len();
        let repository = self.sources.repository.clone();
        let commits = self.commits.clone();
        let search = cx.background_executor().spawn(async move {
            let commits = match commits {
                Some(commits) => commits,
                None => {
                    let head = repository.head()?;
                    Arc::new(repository.commits(&[&head], &[], MOST_COMMITS)?)
                }
            };
            let mut found = find_commits(&commits, &query);
            // Any other one, such as from another branch, by its name.
            let hash = query.len() >= 7 && query.chars().all(|c| c.is_ascii_hexdigit());
            if found.is_empty()
                && hash
                && let Ok(oid) = repository.resolve(&query)
            {
                found = repository.commits(&[&oid], &[], 1)?;
            }
            Ok::<_, verso_git::Error>((found, commits))
        });
        self.searching = Some(cx.spawn(async move |this, cx| {
            let found = search.await;
            // Fails only if the popup has closed.
            let _ = this.update(cx, |this, cx| {
                match found {
                    Ok((found, commits)) => {
                        this.commits = Some(commits);
                        results.extend(found.into_iter().map(Found::Commit));
                    }
                    Err(error) => this.note = error.to_string().into(),
                }
                this.results = results;
                this.searching = None;
                this.select(if first < this.results.len() { first } else { 0 }, cx);
                if std::mem::take(&mut this.confirmed) {
                    this.confirm(cx);
                }
            });
        }));
    }

    fn search_processes(&mut self, query: String, cx: &mut Context<Self>) {
        let debuggers = self.sources.attachers.clone();
        self.note = match debuggers.is_empty() {
            true => "No debugger is installed that can attach to a program".into(),
            false => "No program was found".into(),
        };
        let known = self.processes.clone();
        let search = cx.background_executor().spawn(async move {
            let known = known.unwrap_or_else(|| Arc::new(verso_debug::processes()));
            (find_processes(&known, &debuggers, &query), known)
        });
        self.searching = Some(cx.spawn(async move |this, cx| {
            let (results, known) = search.await;
            // Fails only if the popup has closed.
            let _ = this.update(cx, |this, cx| {
                this.processes = Some(known);
                this.results = results;
                this.searching = None;
                this.select(0, cx);
                if std::mem::take(&mut this.confirmed) {
                    this.confirm(cx);
                }
            });
        }));
    }

    fn search_tasks(&mut self, query: String, debug: bool, cx: &mut Context<Self>) {
        if self.tasks.is_none() {
            self.results.clear();
            self.note = "Looking for what can be run".into();
            cx.notify();
        }
        let (root, last) = (self.sources.root.clone(), self.sources.last_task.clone());
        let (tasks, modes) = (self.tasks.clone(), self.sources.modes.clone());
        let search = cx.background_executor().spawn(async move {
            let tasks = tasks.unwrap_or_else(|| Arc::new(verso_run::tasks(&root, &modes)));
            let mut found = find_tasks(&tasks.0, last.as_ref(), &query);
            if debug {
                found.retain(|task| task.language().is_some());
            } else if !query.is_empty() {
                let heavy = workload(&query).load == Load::Heavy;
                found.push(Task::custom(&query, &root, heavy));
            }
            (found, tasks)
        });
        self.searching = Some(cx.spawn(async move |this, cx| {
            let (found, tasks) = search.await;
            // Fails only if the popup has closed.
            let _ = this.update(cx, |this, cx| {
                this.note = match &tasks.1[..] {
                    [] if debug => "Nothing was found that can be debugged".into(),
                    [] => "Nothing was found. Type a command to run it.".into(),
                    problems => problems.join("\n").into(),
                };
                this.tasks = Some(tasks);
                this.results = found
                    .into_iter()
                    .map(|task| Found::Task(task, debug))
                    .collect();
                this.searching = None;
                this.select(0, cx);
                if std::mem::take(&mut this.confirmed) {
                    this.confirm(cx);
                }
            });
        }));
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected = index;
        self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let count = self.results.len();
        if count > 0 {
            let step = if forward { 1 } else { count - 1 };
            self.select((self.selected + step) % count, cx);
        }
    }

    fn confirm(&mut self, cx: &mut Context<Self>) {
        if self.searching.is_some() {
            self.confirmed = true;
            return;
        }
        match self.results.get(self.selected) {
            Some(Found::Command(command)) => cx.emit(PaletteEvent::Run(*command)),
            Some(Found::File { path, .. }) => cx.emit(PaletteEvent::Open(path.clone())),
            Some(Found::Chat(chat)) => cx.emit(PaletteEvent::Chat(chat.clone())),
            Some(Found::Commit(commit)) => cx.emit(PaletteEvent::Commit(commit.clone())),
            Some(Found::Task(task, debug)) => {
                let way = if *debug { Way::Debug } else { Way::Run };
                cx.emit(PaletteEvent::Task(task.clone(), way));
            }
            Some(Found::Process(process, debugger)) => {
                cx.emit(PaletteEvent::Attach(process.clone(), debugger.clone()));
            }
            Some(Found::Symbol { hit, .. }) => cx.emit(PaletteEvent::Go(hit.clone())),
            None => {}
        }
    }

    fn row(&self, index: usize, cx: &mut Context<Self>) -> Stateful<gpui::Div> {
        let row = list_row(("result", index), index == self.selected)
            .debug_selector(|| format!("result-{index}"))
            .h(ui(ROW_HEIGHT))
            // The mouse and the arrow keys move the same mark. Rows that move
            // under a resting mouse do not count.
            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                if this.selected != index {
                    this.selected = index;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected = index;
                this.confirm(cx);
            }));
        match &self.results[index] {
            Found::Command(command) => row
                .child(muted(format!("{:?}", command.group())).w(ui(40.)))
                .child(ellipsis(command.name()))
                .children(command.shortcut(cx).map(muted)),
            Found::Chat(chat) => row
                .child(agent_mark(chat.agent, 14.))
                .child(ellipsis(chat.title.clone()))
                .children(chat.fork.then(|| muted("fork")))
                .children(if self.sources.open_chats.contains(&chat.id) {
                    Some(muted("open in a tab"))
                } else {
                    chat.open.then(|| muted("open elsewhere"))
                })
                .child(muted(chat.branch.clone()))
                .child(
                    muted(time_since(chat.changed, SystemTime::now()))
                        .w(ui(96.))
                        .text_right(),
                ),
            Found::Commit(commit) => row
                .child(muted(short(&commit.oid).to_owned()).font_family(theme::code_font()))
                .child(ellipsis(commit.title.clone()))
                .child(muted(commit.author.clone()))
                .child(muted(ago(commit.time)).w(ui(96.)).text_right()),
            Found::Process(process, debugger) => row
                .child(muted(process.id.to_string()).w(ui(56.)))
                .child(div().flex_none().child(process.name.clone()))
                .child(ellipsis(process.command.clone()).text_color(rgb(theme::MUTED)))
                .children((self.sources.attachers.len() > 1).then(|| muted(debugger.clone()))),
            Found::Task(task, debug) => {
                let (task, debug) = (task.clone(), *debug);
                let icon = match task.kind {
                    _ if debug => "bug",
                    TaskKind::Program => "play",
                    TaskKind::Tests => "flask-conical",
                    TaskKind::Build => "hammer",
                    TaskKind::Custom | TaskKind::Shell => "square-terminal",
                };
                let detail = match task.kind {
                    TaskKind::Custom => "run this command".into(),
                    _ => task.about(),
                };
                row.child(
                    svg()
                        .path(format!("icons/{icon}.svg"))
                        .flex_none()
                        .size(ui(14.))
                        .text_color(rgb(theme::LINE_NUMBER)),
                )
                .child(ellipsis(task.name.clone()))
                .child(muted(detail))
                .children((!debug && task.language().is_some()).then(|| {
                    div()
                        .id(("debug-result", index))
                        .flex_none()
                        .p(ui(3.))
                        .rounded(ui(3.))
                        .hover(|button| button.bg(rgb(theme::PRESSED)))
                        .child(crate::window::icon("bug", 13., theme::MUTED))
                        .tooltip(|window, cx| {
                            gpui_component::tooltip::Tooltip::new("Debug it").build(window, cx)
                        })
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.stop_propagation();
                            cx.emit(PaletteEvent::Task(task.clone(), Way::Debug));
                        }))
                }))
            }
            Found::Symbol { name, hit } => row
                .child(div().flex_none().child(name.clone()))
                .child(ellipsis(hit.path.to_string()).text_color(rgb(theme::MUTED))),
            Found::File { path, changed } => {
                let path = path.to_string();
                let (directory, name) = path.rsplit_once('/').unwrap_or(("", &path));
                row.child(div().flex_none().child(SharedString::from(name.to_owned())))
                    .child(ellipsis(directory.to_owned()).text_color(rgb(theme::MUTED)))
                    .children(changed.then(|| muted("changed").text_color(rgb(theme::ADDED))))
            }
        }
    }
}

impl Render for Palette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // As high as the rows are drawn, which on a scaled display differs.
        let height = window.pixel_snap(ui(ROW_HEIGHT));
        let rows = self.results.len().min(VISIBLE_ROWS);
        let slow = [SYMBOL_PREFIX, TASK_PREFIX, DEBUG_PREFIX];
        let slow = self.input.read(cx).value().starts_with(slow);
        let nothing = self.results.is_empty() && (slow || self.searching.is_none());
        div()
            .key_context("Palette")
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.step(true, cx)))
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| this.step(false, cx)))
            .on_action(cx.listener(|_, _: &Close, _, cx| cx.emit(PaletteEvent::Close)))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(PaletteEvent::Close)))
            .occlude()
            .w(ui(640.))
            .py_1()
            .bg(rgb(theme::HOVERED))
            .border_1()
            .border_color(rgb(theme::CONTROL_LINE))
            .rounded(ui(6.))
            .shadow_lg()
            .child(Input::new(&self.input).appearance(false))
            .child(
                uniform_list(
                    "results",
                    self.results.len(),
                    cx.processor(|this, range: Range<usize>, _, cx| {
                        range.map(|index| this.row(index, cx)).collect()
                    }),
                )
                .track_scroll(&self.scroll)
                .h(height * rows as f32),
            )
            .children(nothing.then(|| muted(self.note.clone()).px_3().py_1()))
    }
}

/// The latest come first, as they are most likely to be wanted.
fn find_chats(chats: &[Chat], title: &str) -> Vec<Found> {
    let mut matcher = Matcher::new(Config::DEFAULT);
    let pattern = pattern(title);
    let found = chats
        .iter()
        .filter(|chat| score(&pattern, &chat.title, &mut matcher).is_some());
    found.take(MAX_RESULTS).cloned().map(Found::Chat).collect()
}

/// Finds commits by title and author, or by the start of their name.
fn find_commits(commits: &[Commit], query: &str) -> Vec<Commit> {
    let mut matcher = Matcher::new(Config::DEFAULT);
    let pattern = pattern(query);
    let name = query.to_ascii_lowercase();
    let found = commits.iter().filter(|commit| {
        let text = format!("{} {}", commit.title, commit.author);
        name.len() >= 4 && commit.oid.as_str().starts_with(&name)
            || score(&pattern, &text, &mut matcher).is_some()
    });
    found.take(MAX_RESULTS).cloned().collect()
}

fn time_since(then: SystemTime, now: SystemTime) -> String {
    let minutes = now.duration_since(then).unwrap_or_default().as_secs() / 60;
    match minutes {
        0 => "just now".into(),
        1..60 => format!("{minutes} min ago"),
        60..1440 => format!("{} ago", count(minutes as usize / 60, "hour")),
        _ => format!("{} ago", count(minutes as usize / 1440, "day")),
    }
}

/// Finds what to run. The last one comes first, to be run again.
fn find_tasks(tasks: &[Task], last: Option<&Task>, query: &str) -> Vec<Task> {
    let mut matcher = Matcher::new(Config::DEFAULT);
    let pattern = pattern(query);
    let others = tasks
        .iter()
        .filter(|task| !last.is_some_and(|last| last.is(task)));
    let mut found: Vec<_> = last
        .into_iter()
        .chain(others)
        .filter_map(|task| {
            let text = format!("{} {}", task.name, task.about());
            Some((Reverse(score(&pattern, &text, &mut matcher)?), task))
        })
        .collect();
    found.sort_by_key(|(score, _)| *score);
    let found = found.into_iter().take(MAX_RESULTS);
    found.map(|(_, task)| task.clone()).collect()
}

/// Finds programs that run by their name, number and command.
fn find_processes(processes: &[Process], debuggers: &[String], query: &str) -> Vec<Found> {
    let mut matcher = Matcher::new(Config::DEFAULT);
    let pattern = pattern(query);
    let mut found: Vec<_> = processes
        .iter()
        .filter_map(|process| {
            let text = format!("{} {} {}", process.name, process.id, process.command);
            Some((Reverse(score(&pattern, &text, &mut matcher)?), process))
        })
        .collect();
    found.sort_by_key(|(score, _)| *score);
    let found = found
        .into_iter()
        .take(MAX_RESULTS)
        .flat_map(|(_, process)| {
            let with = |debugger: &String| Found::Process(process.clone(), debugger.clone());
            debuggers.iter().map(with)
        });
    found.collect()
}

fn find_commands(commands: &[Command], query: &str) -> Vec<Found> {
    let mut matcher = Matcher::new(Config::DEFAULT);
    let pattern = pattern(query);
    let mut found: Vec<_> = commands
        .iter()
        .filter_map(|&command| {
            let text = format!("{:?} {}", command.group(), command.name());
            Some((Reverse(score(&pattern, &text, &mut matcher)?), command))
        })
        .collect();
    // Commands that match equally well stay in menu order.
    found.sort_by_key(|(score, _)| *score);
    found.into_iter().map(|(_, c)| Found::Command(c)).collect()
}

/// Exact names come first, then types before everything else.
fn find_symbols(mut symbols: Vec<Symbol>, name: &str, root: &Path) -> Vec<Found> {
    symbols.sort_by_key(|symbol| {
        let found = symbol.name.to_lowercase();
        let name = name.to_lowercase();
        let rank = if found == name {
            0
        } else if found.starts_with(&name) {
            1
        } else {
            2
        };
        let outside = !symbol.location.path.starts_with(root);
        (
            outside,
            rank,
            symbol.kind != SymbolKind::Type,
            symbol.name.len(),
        )
    });
    symbols.truncate(MAX_RESULTS);
    let found = symbols.into_iter().map(|symbol| {
        let name = match &symbol.container {
            Some(container) if !container.is_empty() => format!("{container}::{}", symbol.name),
            _ => symbol.name,
        };
        Found::Symbol {
            name: name.into(),
            hit: Hit::of(root, symbol.location),
        }
    });
    found.collect()
}

fn find_files(files: &Folder, query: &str) -> Vec<Found> {
    let mut matcher = Matcher::new(Config::DEFAULT.match_paths());
    let pattern = pattern(query);
    let query = query.trim().to_lowercase();
    let mut found = Vec::new();
    files.for_each(&mut |path, changed| {
        let text = path.to_string();
        if let Some(score) = score(&pattern, &text, &mut matcher) {
            let rank = (name_match(&text, &query), score, changed);
            found.push((Reverse(rank), text.len(), path, changed));
        }
    });
    if query.is_empty() {
        found.sort_by_key(|(_, _, _, changed)| !changed);
    } else {
        found.sort_by_key(|(rank, length, ..)| (*rank, *length));
    }
    found.truncate(MAX_RESULTS);
    let file = |(_, _, path, changed): (_, _, &RepoPath, bool)| Found::File {
        path: path.clone(),
        changed,
    };
    found.into_iter().map(file).collect()
}

pub(crate) fn pattern(query: &str) -> Pattern {
    let (case, accents) = (CaseMatching::Ignore, Normalization::Smart);
    Pattern::new(query, case, accents, AtomKind::Fuzzy)
}

pub(crate) fn score(pattern: &Pattern, text: &str, matcher: &mut Matcher) -> Option<u32> {
    pattern.score(Utf32Str::new(text, &mut Vec::new()), matcher)
}

/// How well the name of a file fits, whatever folder it is in: 2 if it is the
/// name, with or without the extension, and 1 if it starts the name.
pub(crate) fn name_match(path: &str, query: &str) -> u8 {
    let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    let stem = name.rsplit_once('.').map_or(&*name, |(stem, _)| stem);
    if name == query || stem == query {
        2
    } else {
        u8::from(name.starts_with(query))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(query: &str) -> Vec<String> {
        let paths = [
            "docs/how-selections-work.md",
            "src/select/ion.h",
            "src/Selection.cpp",
            "src/SelectionModel.cpp",
            "tests/main.cpp",
        ];
        let files = paths.map(|path| (RepoPath::new(path), path.contains("Model").then_some(0)));
        let found = find_files(&Folder::new(files), query).into_iter();
        found
            .map(|found| match found {
                Found::File { path, .. } => path.to_string(),
                found => panic!("{found:?}"),
            })
            .collect()
    }

    #[test]
    fn the_file_with_the_name_comes_first() {
        let found = files("selection");
        assert_eq!(&found[..2], ["src/Selection.cpp", "src/SelectionModel.cpp"]);
        assert_eq!(found.len(), 4);
        assert_eq!(files("selmod"), ["src/SelectionModel.cpp"]);
        assert_eq!(files("tests main"), ["tests/main.cpp"]);
    }

    #[test]
    fn changed_files_come_first_before_typing() {
        let found = files("");
        assert_eq!(found.len(), 5);
        assert_eq!(found[0], "src/SelectionModel.cpp");
    }

    #[test]
    fn commands_match_by_name_and_menu() {
        let found = |query| find_commands(Command::ALL, query);
        assert!(matches!(
            found("next ch")[0],
            Found::Command(Command::NextChange)
        ));
        assert!(matches!(
            found("go file")[0],
            Found::Command(Command::GoToFile)
        ));
        assert_eq!(found("").len(), Command::ALL.len());
        assert!(found("zzz").is_empty());
    }

    #[test]
    fn times_are_told_roughly() {
        let now = SystemTime::now();
        let since = |seconds| time_since(now - Duration::from_secs(seconds), now);
        assert_eq!(since(30), "just now");
        assert_eq!(since(60 * 59), "59 min ago");
        assert_eq!(since(60 * 60), "1 hour ago");
        assert_eq!(since(60 * 60 * 50), "2 days ago");
        assert_eq!(time_since(now + Duration::from_secs(90), now), "just now");
    }
}
