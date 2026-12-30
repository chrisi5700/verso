//! Breakpoints: beside the code, in a list, and kept for each worktree.

use crate::comments::locate;
use crate::reviewed::Fingerprint;
use crate::search::repo_path;
use crate::settings;
use crate::tabs::full_path;
use crate::theme::{self, rgb, ui};
use crate::window::{
    Files, Tab, VersoWindow, ellipsis, icon, list_row, muted, segment, segments, warn,
};
use gpui::{
    AnyElement, App, Context, Entity, FontWeight, SharedString, Subscription, Task as Job, Window,
    div, prelude::*, px,
};
use gpui_component::input::{Escape, Input, InputEvent, InputState};
use gpui_component::scroll::ScrollableElement;
use gpui_component::tooltip::Tooltip;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use verso_debug::{Accepted, At, Breakpoint, Debuggers, Marks};
use verso_edit::Edited;
use verso_review::Side;

/// The debuggers for one language of the project.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Offer {
    pub language: String,
    /// With what is missing for those that cannot be used.
    pub all: Vec<(String, Option<String>)>,
    pub current: Option<String>,
}

/// What stays between runs of Verso.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    marks: Marks,
    /// The text of each line with a breakpoint, which finds it again.
    quotes: BTreeMap<u64, String>,
    /// The debugger for each language, if the reader chose one.
    chosen: BTreeMap<String, String>,
    watches: Vec<String>,
}

#[derive(Default)]
pub(crate) struct Breakpoints {
    path: Option<PathBuf>,
    /// Also read when a program starts, which can be a while after it was
    /// asked for.
    marks: Arc<Mutex<Marks>>,
    quotes: BTreeMap<u64, String>,
    pub chosen: BTreeMap<String, String>,
    pub watches: Vec<String>,
    pub offers: Vec<Offer>,
    /// The debuggers that can attach to a program that runs.
    pub attachers: Vec<String>,
    looking: Option<Job<()>>,
    /// The text whose lines the breakpoints were found in, and its tab.
    synced: Option<(Option<usize>, Arc<String>)>,
    editor: Option<Editor>,
}

struct Editor {
    /// `None` for a new one.
    id: Option<u64>,
    at: At,
    /// The name of the function, where it is not about a line.
    name: Option<Entity<InputState>>,
    condition: Entity<InputState>,
    hits: Entity<InputState>,
    log: Entity<InputState>,
    _events: Vec<Subscription>,
}

/// What is drawn beside one line.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Mark {
    pub look: Look,
    /// Whether it only stops sometimes.
    pub picky: bool,
    /// Whether it writes something instead of stopping.
    pub logs: bool,
    pub hint: SharedString,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Look {
    On,
    /// The debugger did not accept it, or not yet.
    Refused,
    Off,
}

/// Everything about debugging that is drawn beside the lines of a file.
#[derive(Clone, Debug, Default)]
pub(crate) struct Gutter {
    /// Whether breakpoints can be set here.
    pub on: bool,
    pub marks: HashMap<usize, Mark>,
    /// Where the program is, and whether that is the innermost call.
    pub stopped: Option<(usize, bool)>,
    /// Why it stopped, at that line.
    pub reason: Option<SharedString>,
    /// Values of the variables, by line.
    pub values: HashMap<usize, SharedString>,
    /// How what was started from a line is doing.
    pub runs: HashMap<usize, (&'static str, theme::Color)>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where a line is after an edit.
fn shift(line: usize, edited: Edited) -> usize {
    let Edited { start, old, new } = edited;
    if line < start {
        line
    } else if line >= start + old {
        line + new - old
    } else {
        line.min(start + new - 1)
    }
}

impl Breakpoints {
    pub fn open(directory: Option<&Path>, root: &Path) -> Self {
        let name = Fingerprint::new([root.as_os_str().as_encoded_bytes()]);
        let path = directory.map(|directory| directory.join(format!("{name}.json")));
        let kept = path.as_ref().and_then(|path| std::fs::read(path).ok());
        let kept = kept.and_then(|kept| serde_json::from_slice(&kept).ok());
        let Kept {
            marks,
            quotes,
            chosen,
            watches,
        } = kept.unwrap_or_default();
        Self {
            path,
            marks: Arc::new(Mutex::new(marks)),
            quotes,
            chosen,
            watches,
            ..Self::default()
        }
    }

    pub fn marks(&self) -> MutexGuard<'_, Marks> {
        lock(&self.marks)
    }

    pub fn shared(&self) -> Arc<Mutex<Marks>> {
        self.marks.clone()
    }

    fn write(&self) -> std::io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let mut kept = Kept {
            marks: self.marks().clone(),
            quotes: self.quotes.clone(),
            chosen: self.chosen.clone(),
            watches: self.watches.clone(),
        };
        // These mean nothing to the next session.
        let data = |b: &Breakpoint| matches!(b.at, At::Data { .. });
        kept.marks.breakpoints.retain(|b| !data(b));
        if let Some(directory) = path.parent() {
            std::fs::create_dir_all(directory)?;
        }
        let temporary = path.with_extension("new");
        std::fs::write(&temporary, serde_json::to_vec(&kept)?)?;
        std::fs::rename(temporary, path)
    }

    /// Keeps those in a file or folder that was renamed or moved.
    pub fn follow_move(&mut self, from: &Path, to: &Path) -> bool {
        let mut any = false;
        for breakpoint in &mut lock(&self.marks).breakpoints {
            if let At::Line { path, .. } = &mut breakpoint.at
                && let Ok(rest) = path.strip_prefix(from)
            {
                *path = match rest.as_os_str().is_empty() {
                    true => to.to_owned(),
                    false => to.join(rest),
                };
                any = true;
            }
        }
        any
    }

    /// Finds the lines of a file again after it changed. Returns whether any
    /// breakpoint moved.
    fn follow(&mut self, path: &Path, text: &str, edits: &[Edited]) -> bool {
        let mut marks = lock(&self.marks);
        let mut lines: Option<Vec<&str>> = None;
        let mut moved = false;
        for breakpoint in &mut marks.breakpoints {
            let At::Line { path: own, line } = &mut breakpoint.at else {
                continue;
            };
            if own != path {
                continue;
            }
            let lines = lines.get_or_insert_with(|| {
                let lines = text.split('\n');
                lines.map(|line| line.trim_end_matches('\r')).collect()
            });
            let before = *line;
            // Typed into the line itself, so another one with the text it had
            // is not the one that was meant.
            let mut typed = false;
            *line = edits.iter().fold(*line, |line, edit| {
                typed |= (edit.start, edit.old, edit.new) == (line, 1, 1);
                shift(line, *edit)
            });
            *line = (*line).min(lines.len() - 1);
            let quote = self.quotes.entry(breakpoint.id).or_default();
            if lines[*line] != quote.as_str() {
                // Another text on the same line means that it was edited.
                let found = locate(lines, quote, *line);
                let found = found.filter(|_| !typed && !quote.trim().is_empty());
                *line = found.unwrap_or(*line);
                *quote = lines[*line].to_owned();
            }
            moved |= *line != before;
        }
        // Two that end up on one line are one.
        let mut seen = Vec::new();
        marks.breakpoints.retain(|breakpoint| {
            let line = matches!(breakpoint.at, At::Line { .. });
            let new = !line || !seen.contains(&breakpoint.at);
            if line {
                seen.push(breakpoint.at.clone());
            }
            new
        });
        moved
    }
}

impl VersoWindow {
    /// The full path of the file on screen, if breakpoints can be set in it.
    /// Those are for the code as it is now.
    pub(crate) fn path_for_breakpoints(&self) -> Option<PathBuf> {
        let file = self.file().filter(|file| file.commit.is_none())?;
        let document = self.code().document();
        document.filter(|document| document.after.exists)?;
        full_path(self.repository.root(), &file.path)
    }

    /// The line with the caret in the current code.
    pub(crate) fn line_for_breakpoint(&self) -> Option<(PathBuf, usize)> {
        let code = self.code();
        let path = self.path_for_breakpoints()?;
        let on = self.reads_code() && code.active == Side::After;
        on.then(|| (path, code.caret_line(Side::After)))
    }

    /// Finds the breakpoints again in files that are not open, before something
    /// uses them.
    pub(crate) fn find_breakpoints_again(&mut self) {
        let mut paths = BTreeSet::new();
        for breakpoint in &self.breakpoints.marks().breakpoints {
            if let At::Line { path, .. } = &breakpoint.at {
                paths.insert(path.clone());
            }
        }
        let current = self.path_for_breakpoints();
        for path in paths {
            if Some(&path) != current.as_ref()
                && let Ok(text) = std::fs::read_to_string(&path)
            {
                self.breakpoints.follow(&path, &text, &[]);
                self.see_source(&path, &Arc::new(text));
            }
        }
    }

    /// Keeps the breakpoints and tells everything that is being debugged.
    pub(crate) fn breakpoints_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(error) = self.breakpoints.write() {
            let error = error.to_string();
            warn("The breakpoints could not be saved", &error, window, cx);
        }
        self.send_breakpoints(cx);
        cx.notify();
    }

    pub(crate) fn toggle_breakpoint(
        &mut self,
        path: PathBuf,
        line: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let known = {
            let marks = self.breakpoints.marks();
            let mut all = marks.in_file(&path);
            all.find(|(at, _)| *at == line).map(|(_, b)| b.id)
        };
        match known {
            Some(id) => self.remove_breakpoint(id, window, cx),
            None => {
                self.add_breakpoint(path, line);
                self.breakpoints_changed(window, cx);
            }
        }
    }

    fn add_breakpoint(&mut self, path: PathBuf, line: usize) -> u64 {
        let document = self.code().document();
        let quote = document.map(|document| {
            let buffer = &document.after.buffer;
            let text = &buffer.text()[buffer.line(line)];
            text.trim_end_matches('\r').to_owned()
        });
        let id = self.breakpoints.marks().add(At::Line { path, line });
        self.breakpoints
            .quotes
            .insert(id, quote.unwrap_or_default());
        id
    }

    pub(crate) fn remove_breakpoint(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.breakpoints.marks().remove(id);
        self.breakpoints.quotes.remove(&id);
        if self
            .breakpoints
            .editor
            .as_ref()
            .is_some_and(|e| e.id == Some(id))
        {
            self.breakpoints.editor = None;
        }
        self.breakpoints_changed(window, cx);
    }

    pub(crate) fn mute_breakpoints(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        {
            let mut marks = self.breakpoints.marks();
            marks.muted = !marks.muted;
        }
        self.breakpoints_changed(window, cx);
    }

    /// Brings the lines of breakpoints and what is drawn beside the code up to
    /// date.
    pub(crate) fn sync_gutter(&mut self, cx: &App) {
        let path = self.path_for_breakpoints();
        let tab = self.current_id();
        if let Some(path) = &path
            && let Some(document) = self.code_mut().document_mut()
        {
            let edits = std::mem::take(&mut document.moved);
            let text = document.after.buffer.text().clone();
            let synced = self.breakpoints.synced.as_ref();
            let same = synced.is_some_and(|(id, known)| *id == tab && Arc::ptr_eq(known, &text));
            if !same {
                if self.breakpoints.follow(path, &text, &edits) {
                    // It is written again with the next change at the latest.
                    let _ = self.breakpoints.write();
                }
                self.breakpoints.synced = Some((tab, text.clone()));
            }
            self.see_source(path, &text);
        }
        let gutter = path.map(|path| self.gutter(&path, cx)).unwrap_or_default();
        self.code_mut().gutter = gutter;
    }

    fn gutter(&self, path: &Path, cx: &App) -> Gutter {
        let accepted = self.accepted(cx);
        let marks = self.breakpoints.marks().clone();
        let shown = marks.in_file(path);
        let shown = shown.map(|(line, b)| (line, mark(b, marks.muted, accepted.as_ref())));
        let mut gutter = Gutter {
            on: true,
            marks: shown.collect(),
            ..Gutter::default()
        };
        self.add_debugging(path, &mut gutter, cx);
        gutter
    }

    /// Looks for the debuggers that are installed. This also happens when a
    /// project is opened, so it must not start anything that belongs to it.
    pub(crate) fn look_for_debuggers(&mut self, cx: &mut Context<Self>) {
        let root = self.repository.root().to_owned();
        let debuggers = settings::get(cx).debuggers();
        let chosen = self.breakpoints.chosen.clone();
        let read = cx.background_executor().spawn(async move {
            let languages = verso_run::languages(&root).into_iter();
            let offers = languages.map(|language| {
                let all = debuggers.for_language(language).map(|debugger| {
                    let missing = debugger.found(&root).err();
                    (debugger.name.clone(), missing)
                });
                let all: Vec<_> = all.collect();
                let works = |name: &String| all.iter().any(|(n, m)| n == name && m.is_none());
                let current = chosen.get(language).filter(|name| works(name)).cloned();
                let first = all.iter().find(|(_, missing)| missing.is_none());
                Offer {
                    language: language.to_owned(),
                    current: current.or(first.map(|(name, _)| name.clone())),
                    all,
                }
            });
            let offers: Vec<_> = offers.collect();
            // Any will do where the languages are unknown.
            let mut names: Vec<_> = offers.iter().filter_map(|o| o.current.clone()).collect();
            if offers.is_empty() {
                let all = debuggers.all.iter();
                let all = all.filter(|debugger| debugger.found(&root).is_ok());
                names.extend(all.map(|debugger| debugger.name.clone()));
            }
            names.retain(|name| debuggers.named(name).is_some_and(|d| d.can_attach()));
            (offers, names, debuggers)
        });
        self.breakpoints.looking = Some(cx.spawn(async move |this, cx| {
            let (offers, attachers, debuggers) = read.await;
            // Fails only if the window has closed.
            let _ = this.update(cx, |this, cx| {
                this.breakpoints.attachers = attachers;
                if this.breakpoints.offers != offers {
                    this.expect_exceptions(&offers, &debuggers);
                    this.breakpoints.offers = offers;
                    cx.notify();
                }
            });
        }));
    }

    /// Lists what is known of the exceptions before a debugger has run.
    fn expect_exceptions(&self, offers: &[Offer], debuggers: &Debuggers) {
        let mut marks = self.breakpoints.marks();
        let current = offers.iter().filter_map(|offer| offer.current.as_ref());
        for debugger in current.filter_map(|name| debuggers.named(name)) {
            marks.expect(debugger);
        }
    }

    pub(crate) fn choose_debugger(
        &mut self,
        language: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.breakpoints.chosen.insert(language, name);
        self.breakpoints_changed(window, cx);
        self.look_for_debuggers(cx);
    }

    /// Opens the options of a breakpoint at the caret, which is made if there
    /// is none.
    pub(crate) fn edit_breakpoint_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, line)) = self.line_for_breakpoint() else {
            return;
        };
        let known = {
            let marks = self.breakpoints.marks();
            let mut all = marks.in_file(&path);
            all.find(|(at, _)| *at == line).map(|(_, b)| b.id)
        };
        let id = known.unwrap_or_else(|| {
            let id = self.add_breakpoint(path, line);
            self.breakpoints_changed(window, cx);
            id
        });
        self.edit_breakpoint(id, window, cx);
    }

    pub(crate) fn edit_breakpoint(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let breakpoint = self.breakpoints.marks().get(id).cloned();
        if let Some(breakpoint) = breakpoint {
            self.open_breakpoint_editor(Some(id), breakpoint, window, cx);
        }
    }

    pub(crate) fn add_function_breakpoint(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_breakpoint_editor(None, Breakpoint::default(), window, cx);
    }

    fn open_breakpoint_editor(
        &mut self,
        id: Option<u64>,
        breakpoint: Breakpoint,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut events = Vec::new();
        let mut field = |hint: &'static str, text: &str, window: &mut Window| {
            let text = text.to_owned();
            let field = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(hint)
                    .default_value(text)
            });
            let event = cx.subscribe_in(&field, window, |this, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.close_breakpoint_editor(true, window, cx);
                }
            });
            events.push(event);
            field
        };
        let name = match &breakpoint.at {
            At::Function(name) => Some(field("Name of the function", name, window)),
            _ => None,
        };
        let condition = field("Always, or such as x > 3", &breakpoint.condition, window);
        let hits = field("Every time", &breakpoint.hits, window);
        let log = field("Such as x is {x}", &breakpoint.log, window);
        let first = name.as_ref().unwrap_or(&condition).clone();
        self.breakpoints.editor = Some(Editor {
            id,
            at: breakpoint.at,
            name,
            condition,
            hits,
            log,
            _events: events,
        });
        self.wants_focus = false;
        first.update(cx, |field, cx| field.focus(window, cx));
        cx.notify();
    }

    fn close_breakpoint_editor(&mut self, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.breakpoints.editor.take() else {
            return;
        };
        self.focus_code();
        cx.notify();
        if !keep {
            return;
        }
        let text = |field: &Entity<InputState>| field.read(cx).value().trim().to_owned();
        let at = match &editor.name {
            Some(name) => At::Function(text(name)),
            None => editor.at,
        };
        let (condition, hits, log) = (
            text(&editor.condition),
            text(&editor.hits),
            text(&editor.log),
        );
        if at == At::Function(String::new()) {
            return;
        }
        {
            let mut marks = self.breakpoints.marks();
            let id = editor.id.unwrap_or_else(|| marks.add(at.clone()));
            if let Some(breakpoint) = marks.get_mut(id) {
                if !matches!(breakpoint.at, At::Line { .. }) {
                    breakpoint.at = at;
                }
                breakpoint.condition = condition;
                breakpoint.hits = hits;
                breakpoint.log = log;
            }
        }
        self.breakpoints_changed(window, cx);
    }

    /// The options of a breakpoint, below the code.
    pub(crate) fn breakpoint_editor(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let editor = self.breakpoints.editor.as_ref()?;
        let id = editor.id;
        let field = |label: &'static str, input: &Entity<InputState>| {
            div()
                .flex()
                .flex_1()
                .min_w(ui(150.))
                .items_center()
                .gap_2()
                .child(muted(label))
                .child(div().flex_1().min_w_0().child(Input::new(input)))
        };
        let title = match &editor.at {
            At::Line { path, line } => {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                format!("{name}:{}", line + 1)
            }
            At::Data { name, .. } => name.clone(),
            At::Function(_) => String::new(),
        };
        let button = |label: &'static str, keep: bool, cx: &mut Context<Self>| {
            segment(label, false).on_click(cx.listener(move |this, _, window, cx| {
                this.close_breakpoint_editor(keep, window, cx);
            }))
        };
        let remove = id.map(|id| {
            segment("Remove", false).on_click(cx.listener(move |this, _, window, cx| {
                this.focus_code();
                this.remove_breakpoint(id, window, cx);
            }))
        });
        let bar = div()
            .flex_none()
            .px(ui(10.))
            .py_1()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_3()
            .bg(rgb(theme::PANEL))
            .border_t_1()
            .border_color(rgb(theme::BORDER))
            .on_action(cx.listener(|this, _: &Escape, window, cx| {
                this.close_breakpoint_editor(false, window, cx);
            }))
            .children((!title.is_empty()).then(|| {
                div()
                    .flex_none()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title)
            }))
            .children(editor.name.as_ref().map(|name| field("Function", name)))
            .child(field("Condition", &editor.condition))
            .child(field("Hits", &editor.hits))
            .children(
                matches!(editor.at, At::Line { .. })
                    .then(|| field("Write instead of stopping", &editor.log)),
            )
            .child(
                segments()
                    .child(button("Save", true, cx))
                    .children(remove)
                    .child(button("Cancel", false, cx)),
            );
        Some(bar.into_any_element())
    }

    fn go_to_breakpoint(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.breakpoints.marks().get(id).map(|b| b.at.clone());
        match at {
            Some(At::Line { path, line }) => {
                self.remember_place();
                self.show_line(path, line, cx);
            }
            Some(_) => self.edit_breakpoint(id, window, cx),
            None => {}
        }
    }

    /// The list of breakpoints beside the code.
    pub(crate) fn breakpoint_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let accepted = self.accepted(cx);
        let (breakpoints, muted_all, exceptions) = {
            let marks = self.breakpoints.marks();
            let current: Vec<_> = self
                .breakpoints
                .offers
                .iter()
                .filter_map(|offer| offer.current.clone())
                .collect();
            let known = marks.exceptions.iter();
            let known = known.filter(|(name, _)| current.is_empty() || current.contains(name));
            let known: Vec<_> = known.map(|(n, all)| (n.clone(), all.clone())).collect();
            (marks.breakpoints.clone(), marks.muted, known)
        };
        let heading = |text: String| {
            div()
                .px_3()
                .pt_2()
                .pb_1()
                .text_color(rgb(theme::MUTED))
                .child(text)
        };
        let root = self.repository.root();
        let rows = breakpoints.iter().map(|breakpoint| {
            let id = breakpoint.id;
            let mark = mark(breakpoint, muted_all, accepted.as_ref());
            let name = match &breakpoint.at {
                At::Line { path, line } => {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    format!("{name}:{}", line + 1)
                }
                At::Function(name) => format!("{name}()"),
                At::Data { name, .. } => format!("{name} changes"),
            };
            let detail = match &breakpoint.at {
                _ if !breakpoint.log.is_empty() => breakpoint.log.clone(),
                _ if !breakpoint.condition.is_empty() => breakpoint.condition.clone(),
                At::Line { path, .. } => {
                    let quote = self.breakpoints.quotes.get(&id);
                    let quote = quote.map(|quote| quote.trim().to_owned());
                    quote.unwrap_or_else(|| repo_path(root, path).0.to_string())
                }
                _ => String::new(),
            };
            let switch = div()
                .id(("switch-breakpoint", id as usize))
                .flex_none()
                .p(ui(2.))
                .child(dot(&mark))
                .tooltip(|window, cx| Tooltip::new("Turn on or off").build(window, cx))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    if let Some(breakpoint) = this.breakpoints.marks().get_mut(id) {
                        breakpoint.on = !breakpoint.on;
                    }
                    this.breakpoints_changed(window, cx);
                }));
            let button = |name: &'static str, hint: &'static str| {
                div()
                    .id((name, id as usize))
                    .flex_none()
                    .p(ui(2.))
                    .rounded(ui(3.))
                    .hover(|button| button.bg(rgb(theme::PRESSED)))
                    .child(icon(name, 13., theme::MUTED))
                    .tooltip(move |window, cx| Tooltip::new(hint).build(window, cx))
            };
            let edit =
                button("pencil", "Change").on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.edit_breakpoint(id, window, cx);
                }));
            let remove = button("x", "Remove").on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.remove_breakpoint(id, window, cx);
            }));
            let hint = mark.hint.clone();
            list_row(("breakpoint", id as usize), false)
                .child(switch)
                .child(
                    div()
                        .flex_none()
                        .when(mark.look == Look::Off, |name| {
                            name.text_color(rgb(theme::MUTED))
                        })
                        .child(name),
                )
                .child(
                    ellipsis(detail)
                        .text_color(rgb(theme::MUTED))
                        .font_family(theme::code_font())
                        .text_size(ui(12.)),
                )
                .child(edit)
                .child(remove)
                .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.go_to_breakpoint(id, window, cx);
                }))
        });
        let rows: Vec<_> = rows.collect();
        let mut kinds = Vec::new();
        let several = exceptions.len() > 1;
        for (debugger, filters) in exceptions {
            kinds.push(match several {
                true => heading(format!("Exceptions with {debugger}")).into_any_element(),
                false => heading("Exceptions".into()).into_any_element(),
            });
            for (index, filter) in filters.into_iter().enumerate() {
                let debugger = debugger.clone();
                let id = SharedString::from(format!("{debugger}-{index}"));
                let name = if filter.on { "square-check" } else { "square" };
                kinds.push(
                    list_row(id, false)
                        .child(icon(name, 15., theme::MUTED))
                        .child(ellipsis(filter.name))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            {
                                let mut marks = this.breakpoints.marks();
                                let all = marks.exceptions.get_mut(&debugger);
                                if let Some(filter) = all.and_then(|all| all.get_mut(index)) {
                                    filter.on = !filter.on;
                                }
                            }
                            this.breakpoints_changed(window, cx);
                        }))
                        .into_any_element(),
                );
            }
        }
        let missing = self.breakpoints.offers.iter();
        let missing = missing.filter(|offer| offer.current.is_none());
        let missing = missing.map(|offer| {
            let all = offer.all.iter().filter_map(|(_, missing)| missing.clone());
            let all: Vec<_> = all.collect();
            div()
                .px_3()
                .py_2()
                .text_color(rgb(theme::MUTED))
                .child(format!("No debugger is installed for {}.", offer.language))
                .children(all.into_iter().map(|line| div().pt_1().child(line)))
        });
        let missing: Vec<_> = missing.collect();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_y_scrollbar()
            .when(rows.is_empty(), |list| {
                list.child(
                    div()
                        .px_3()
                        .py_2()
                        .text_color(rgb(theme::MUTED))
                        .child("Click beside a line of code to stop there."),
                )
            })
            .children(rows)
            .children(kinds)
            .children(missing)
            .into_any_element()
    }

    /// Opens the list, or leaves it.
    pub(crate) fn show_breakpoints(&mut self, cx: &mut Context<Self>) {
        self.look_for_debuggers(cx);
        self.show_files(Files::Breakpoints, cx);
    }

    /// Moves to a line without scrolling if it can be seen already.
    pub(crate) fn show_line(&mut self, path: PathBuf, line: usize, cx: &mut Context<Self>) {
        let (short, outside) = repo_path(self.repository.root(), &path);
        let shown = |this: &Self| {
            let file = this.file().filter(|file| file.commit.is_none());
            let same = file.is_some_and(|file| file.path == short && file.outside == outside);
            same && this.tab == Tab::Code && this.code().document().is_some()
        };
        if shown(self) {
            self.show_code();
            self.code_mut().show_line(line);
            cx.notify();
            return;
        }
        let read = path.clone();
        let text = cx
            .background_executor()
            .spawn(async move { std::fs::read_to_string(read).unwrap_or_default() });
        cx.spawn(async move |this, cx| {
            let text = text.await;
            let at = text.split_inclusive('\n').take(line).map(str::len).sum();
            // Fails only if the window has closed.
            let _ = this.update(cx, |this, cx| {
                let focus = this.wants_focus;
                this.open_at(short, outside, at..at, cx);
                // Whoever steps with the keyboard goes on doing that.
                this.wants_focus = focus;
            });
        })
        .detach();
    }
}

/// How a breakpoint looks, and what there is to say about it.
fn mark(breakpoint: &Breakpoint, muted: bool, accepted: Option<&HashMap<u64, Accepted>>) -> Mark {
    let state = accepted.map(|accepted| accepted.get(&breakpoint.id));
    let (look, hint) = match state {
        _ if muted => (Look::Off, "All breakpoints are muted".into()),
        _ if !breakpoint.on => (Look::Off, "This breakpoint is off".into()),
        None => (Look::On, String::new()),
        Some(Some(accepted)) if accepted.good => {
            let moved = match (&breakpoint.at, accepted.line) {
                (At::Line { line, .. }, Some(at)) if at != *line => {
                    format!("The program stops at line {} instead", at + 1)
                }
                _ => String::new(),
            };
            (Look::On, moved)
        }
        Some(refused) => {
            let why = refused.and_then(|refused| refused.message.clone());
            let why = why.unwrap_or_else(|| "The debugger found no code here yet".into());
            (Look::Refused, why)
        }
    };
    let options = [
        ("If ", &breakpoint.condition),
        ("Hits: ", &breakpoint.hits),
        ("Writes: ", &breakpoint.log),
    ];
    let mut lines: Vec<_> = Some(hint)
        .filter(|hint| !hint.is_empty())
        .into_iter()
        .collect();
    let options = options.iter().filter(|(_, text)| !text.is_empty());
    lines.extend(options.map(|(name, text)| format!("{name}{text}")));
    if lines.is_empty() {
        lines.push("Breakpoint. Right click for its options.".into());
    }
    Mark {
        look,
        picky: !breakpoint.condition.is_empty() || !breakpoint.hits.is_empty(),
        logs: !breakpoint.log.is_empty(),
        hint: lines.join("\n").into(),
    }
}

/// The dot that is a breakpoint.
pub(crate) fn dot(mark: &Mark) -> gpui::Div {
    let color = match (mark.look, mark.logs) {
        (Look::Off, _) => theme::LINE_NUMBER,
        (_, true) => theme::PARTIAL,
        _ => theme::CONFLICT,
    };
    let size = ui(12.);
    div()
        .size(size)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(if mark.logs { px(3.) } else { size / 2. })
        .border_2()
        .border_color(rgb(color))
        .when(mark.look == Look::On, |dot| dot.bg(rgb(color)))
        // One that is not always used has a hole.
        .children(mark.picky.then(|| {
            let hole = match mark.look {
                Look::On => theme::EDITOR,
                _ => color,
            };
            div().size(ui(4.)).rounded(ui(2.)).bg(rgb(hole))
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::tests::{open, settle};
    use crate::command::Command;
    use crate::window::REFRESH;
    use gpui::{Modifiers, TestAppContext};

    #[test]
    fn lines_move_with_edits() {
        let edited = |start, old, new| Edited { start, old, new };
        assert_eq!(shift(3, edited(4, 1, 2)), 3);
        assert_eq!(shift(5, edited(4, 1, 2)), 6);
        assert_eq!(shift(4, edited(4, 1, 2)), 4);
        assert_eq!(shift(6, edited(4, 3, 1)), 4);
        assert_eq!(shift(9, edited(4, 3, 1)), 7);
    }

    fn lines(view: &VersoWindow) -> Vec<usize> {
        let marks = view.breakpoints.marks();
        let lines = marks.breakpoints.iter().filter_map(|b| match b.at {
            At::Line { line, .. } => Some(line),
            _ => None,
        });
        lines.collect()
    }

    #[gpui::test]
    fn breakpoints_are_set_beside_the_code_and_follow_it(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let text = "one\n}\nthree\n}\nfive\n";
        let (view, cx) = open(root, ["one\n", text], cx);
        let click = |line: usize, cx: &mut gpui::VisualTestContext| {
            let number = cx.debug_bounds(format!("number-{line}").leak()).unwrap();
            cx.simulate_click(number.center(), Modifiers::default());
            settle(cx);
        };
        for line in [1, 3, 4] {
            click(line, cx);
        }
        click(4, cx);
        view.read_with(cx, |view, _| {
            assert_eq!(lines(view), [1, 3]);
            assert_eq!(view.code().gutter.marks.len(), 2);
        });
        // Typed above, where only the edit tells equal lines apart.
        view.update(cx, |view, _| view.code_mut().go_to(0..0));
        cx.simulate_input("x");
        cx.simulate_keystrokes("enter enter");
        settle(cx);
        view.read_with(cx, |view, _| assert_eq!(lines(view), [3, 5]));
        cx.simulate_keystrokes("ctrl-s");
        settle(cx);
        // Something else edits the file.
        view.update_in(cx, |view, window, cx| {
            let path = view.path_for_breakpoints().unwrap();
            view.toggle_breakpoint(path, 4, window, cx);
        });
        // Typing in one of two equal lines does not move it to the other.
        view.update(cx, |view, _| view.code_mut().go_to(0..0));
        cx.simulate_keystrokes("down down down");
        cx.simulate_input("y");
        settle(cx);
        view.read_with(cx, |view, _| assert_eq!(lines(view), [3, 5, 4]));
        cx.simulate_keystrokes("ctrl-s");
        settle(cx);
        std::fs::write(root.join("a.txt"), "new\nnewer\nthree\nlast\n").unwrap();
        cx.executor().advance_clock(REFRESH);
        settle(cx);
        view.read_with(cx, |view, _| assert!(lines(view).contains(&2)));
    }

    #[gpui::test]
    fn options_are_typed_below_the_code(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (view, cx) = open(directory.path(), ["one\n", "one\ntwo\n"], cx);
        let run = |command, cx: &mut gpui::VisualTestContext| {
            view.update_in(cx, |view, window, cx| view.run(command, window, cx));
            settle(cx);
        };
        run(Command::EditBreakpoint, cx);
        cx.simulate_input("x > 3");
        cx.simulate_keystrokes("enter");
        run(Command::AddFunctionBreakpoint, cx);
        cx.simulate_input("main");
        cx.simulate_keystrokes("enter");
        run(Command::AddFunctionBreakpoint, cx);
        cx.simulate_keystrokes("escape");
        settle(cx);
        view.read_with(cx, |view, _| {
            let marks = view.breakpoints.marks();
            assert_eq!(marks.breakpoints.len(), 2);
            assert_eq!(marks.breakpoints[0].condition, "x > 3");
            assert_eq!(marks.breakpoints[1].at, At::Function("main".into()));
        });
        run(Command::ShowBreakpoints, cx);
        run(Command::MuteBreakpoints, cx);
        view.read_with(cx, |view, _| {
            assert!(view.breakpoints.marks().muted);
            let marks = &view.code().gutter.marks;
            assert!(marks.values().all(|mark| mark.look == Look::Off));
        });
        run(Command::ToggleBreakpoint, cx);
        view.read_with(cx, |view, _| assert!(lines(view).is_empty()));
    }

    #[test]
    fn they_are_there_next_time() {
        let directory = tempfile::tempdir().unwrap();
        let (directory, root) = (Some(directory.path()), Path::new("/project"));
        let mut first = Breakpoints::open(directory, root);
        first.marks().add(At::Function("f".into()));
        first.marks().add(At::Data {
            name: "x".into(),
            id: "1".into(),
            session: 1,
        });
        first.chosen.insert("rust".into(), "Mine".into());
        first.write().unwrap();
        let again = Breakpoints::open(directory, root);
        assert_eq!(again.marks().breakpoints.len(), 1);
        assert_eq!(again.chosen, first.chosen);
        let other = Breakpoints::open(directory, Path::new("/other"));
        assert!(other.marks().breakpoints.is_empty());
    }
}
