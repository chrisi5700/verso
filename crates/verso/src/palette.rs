//! The popup that finds files by name and commands.

use crate::command::Command;
use crate::theme::{self, rgb, ui};
use crate::tree::Folder;
use crate::window::{ellipsis, list_row, muted};
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, KeyBinding, ScrollStrategy, SharedString,
    Stateful, Subscription, Task, UniformListScrollHandle, Window, actions, div, prelude::*,
    uniform_list,
};
use gpui_component::input::{Input, InputEvent, InputState};
use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use std::cmp::Reverse;
use std::ops::Range;
use std::sync::Arc;
use verso_core::RepoPath;

/// Text starting with this searches commands instead of files.
const COMMAND_PREFIX: char = '>';
/// Nobody reads further than this; typing more is quicker.
const MAX_RESULTS: usize = 200;
const ROW_HEIGHT: f32 = 26.;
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

pub struct Palette {
    input: Entity<InputState>,
    commands: Vec<Command>,
    files: Option<Arc<Folder>>,
    results: Vec<Found>,
    selected: usize,
    scroll: UniformListScrollHandle,
    searching: Option<Task<()>>,
    /// Enter was pressed before the results for the text were in.
    confirmed: bool,
    _changes: Subscription,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Found {
    Command(Command),
    File { path: RepoPath, changed: bool },
}

pub enum PaletteEvent {
    Run(Command),
    Open(RepoPath),
    Close,
}

impl EventEmitter<PaletteEvent> for Palette {}

impl Palette {
    /// `commands` are those that can run now. There are no `files` until the
    /// repository has been read.
    pub fn new(
        for_commands: bool,
        commands: Vec<Command>,
        files: Option<Arc<Folder>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Go to file, or type > to search commands")
        });
        let changes = cx.subscribe_in(&input, window, |this, _, event, _, cx| match event {
            InputEvent::Change => this.search(cx),
            InputEvent::PressEnter { .. } => this.confirm(cx),
            InputEvent::Focus | InputEvent::Blur => {}
        });
        let mut this = Self {
            input,
            commands,
            files,
            results: Vec::new(),
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            searching: None,
            confirmed: false,
            _changes: changes,
        };
        this.start(for_commands, window, cx);
        this
    }

    /// Clears the text and searches files or commands.
    pub fn start(&mut self, for_commands: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| {
            let text = if for_commands {
                COMMAND_PREFIX.to_string()
            } else {
                String::new()
            };
            input.set_value(text, window, cx);
            input.focus(window, cx);
        });
        self.search(cx);
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value();
        let commands = self.commands.clone();
        let files = self.files.clone();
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
            None => {}
        }
    }

    fn row(&self, index: usize, window: &Window, cx: &mut Context<Self>) -> Stateful<gpui::Div> {
        let row = list_row(("result", index), index == self.selected)
            .h(ui(ROW_HEIGHT))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected = index;
                this.confirm(cx);
            }));
        match &self.results[index] {
            Found::Command(command) => row
                .child(muted(format!("{:?}", command.group())).w(ui(40.)))
                .child(ellipsis(command.name()))
                .children(command.shortcut(window).map(muted)),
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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.results.len().min(VISIBLE_ROWS);
        let nothing = self.results.is_empty() && self.searching.is_none();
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
                    cx.processor(|this, range: Range<usize>, window, cx| {
                        range.map(|index| this.row(index, window, cx)).collect()
                    }),
                )
                .track_scroll(&self.scroll)
                .h(ui(ROW_HEIGHT * rows as f32)),
            )
            .children(nothing.then(|| muted("Nothing found").px_3().py_1()))
    }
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

fn pattern(query: &str) -> Pattern {
    let (case, accents) = (CaseMatching::Ignore, Normalization::Smart);
    Pattern::new(query, case, accents, AtomKind::Fuzzy)
}

fn score(pattern: &Pattern, text: &str, matcher: &mut Matcher) -> Option<u32> {
    pattern.score(Utf32Str::new(text, &mut Vec::new()), matcher)
}

/// How well the name of a file fits, whatever folder it is in: 2 if it is the
/// name, with or without the extension, and 1 if it starts the name.
fn name_match(path: &str, query: &str) -> u8 {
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
                Found::Command(command) => panic!("{command:?}"),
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
        assert_eq!(found("next ch")[0], Found::Command(Command::NextChange));
        assert_eq!(found("go file")[0], Found::Command(Command::GoToFile));
        assert_eq!(found("").len(), Command::ALL.len());
        assert!(found("zzz").is_empty());
    }
}
