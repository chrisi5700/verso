//! The search panel: text in every file, and places found by a language server.

use crate::by_name::{Meant, Use};
use crate::command::Command;
use crate::language::{Languages, Question};
use crate::project::ChangedFile;
use crate::theme::{self, rgb, ui};
use crate::tree::Folder;
use crate::window::{
    Files, Layout, Place, Tab, VersoWindow, WindowEvent, close_button, count, ellipsis, file_icon,
    list_row, muted, segment, segments,
};
use futures::channel::oneshot;
use gpui::{
    AnyElement, Context, Entity, SharedString, StyledText, Subscription, Task, Window, div,
    prelude::*, uniform_list,
};
use gpui_component::input::{Input, InputEvent, InputState};
use regex::{Regex, RegexBuilder};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use verso_core::RepoPath;
use verso_lang::Cancel;

/// Nobody reads further than this.
const MAX_HITS: usize = 5_000;
/// Larger files are generated data.
const MAX_BYTES: u64 = 16 << 20;
/// Waiting this long after a key press avoids searching for half a word.
const PAUSE: Duration = Duration::from_millis(120);
/// How much of a line is shown before and after a match.
const BEFORE: usize = 12;
const AFTER: usize = 200;

/// A place in a file, with the line it is on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Hit {
    pub path: RepoPath,
    pub outside: bool,
    pub bytes: Range<usize>,
    pub line: usize,
    text: SharedString,
    mark: Range<usize>,
}

impl Hit {
    /// A place without the line it is on.
    pub fn of(root: &Path, location: verso_lang::Location) -> Self {
        let (path, outside) = repo_path(root, &location.path);
        Self {
            path,
            outside,
            bytes: location.bytes,
            line: location.line,
            text: "".into(),
            mark: 0..0,
        }
    }
}

enum ResultRow {
    File { path: RepoPath, hits: usize },
    Hit(Hit),
}

pub(crate) struct Search {
    query: Entity<InputState>,
    match_case: bool,
    /// Where to look, ending in a slash. Empty means everywhere.
    folder: String,
    /// What the results are, if they are not about the text above.
    title: Option<SharedString>,
    rows: Rc<Vec<ResultRow>>,
    hits: usize,
    note: SharedString,
    /// Whether a language server is still being asked.
    waiting: bool,
    cancel: Cancel,
    task: Task<()>,
    _events: Subscription,
}

/// Runs something that may block for long on a thread of its own.
pub(crate) fn on_thread<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> oneshot::Receiver<T> {
    let (sender, receiver) = oneshot::channel();
    std::thread::spawn(move || {
        // Nobody may be waiting any more.
        let _ = sender.send(work());
    });
    receiver
}

/// The files in a folder that ends in a slash, or all if it is empty.
fn files_in(files: &Folder, folder: &str) -> Vec<RepoPath> {
    let mut paths = Vec::new();
    files.for_each(&mut |path, _| {
        if path.as_bytes().starts_with(folder.as_bytes()) {
            paths.push(path.clone());
        }
    });
    paths
}

/// Finds a pattern in files below `root`, in the order of `paths`.
fn search(root: &Path, paths: &[RepoPath], pattern: &Regex, cancel: &Cancel) -> Vec<Hit> {
    each_file(root, paths, cancel, |path, text| {
        let found = pattern.find_iter(text).map(|found| found.range());
        hits_in(path, false, text, found)
    })
}

/// Finds something in the text of every file, up to [`MAX_HITS`] times.
pub(crate) fn each_file<T: Send>(
    root: &Path,
    paths: &[RepoPath],
    cancel: &Cancel,
    find: impl Fn(&RepoPath, &str) -> Vec<T> + Sync,
) -> Vec<T> {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get().min(8));
    let next = AtomicUsize::new(0);
    let total = AtomicUsize::new(0);
    let worker = || {
        let mut found = Vec::new();
        loop {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let full = total.load(Ordering::Relaxed) >= MAX_HITS;
            let Some(path) = paths.get(index).filter(|_| !full && !cancel.is_cancelled()) else {
                return found;
            };
            let Some(file) = path.to_path().map(|path| root.join(path)) else {
                continue;
            };
            let small = file
                .symlink_metadata()
                .is_ok_and(|data| data.is_file() && data.len() <= MAX_BYTES);
            let bytes = small.then(|| std::fs::read(file).ok()).flatten();
            let bytes = bytes.filter(|bytes| !bytes.iter().take(8000).any(|&b| b == 0));
            // The same replacement as when the file is opened.
            let text = bytes.map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
            let hits = text.map(|text| find(path, &text));
            let hits = hits.unwrap_or_default();
            if !hits.is_empty() {
                total.fetch_add(hits.len(), Ordering::Relaxed);
                found.push((index, hits));
            }
        }
    };
    let mut found: Vec<_> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..threads).map(|_| scope.spawn(worker)).collect();
        let found = threads.into_iter().flat_map(|thread| thread.join());
        found.flatten().collect()
    });
    found.sort_by_key(|(index, _)| *index);
    let hits = found.into_iter().flat_map(|(_, hits)| hits);
    hits.take(MAX_HITS).collect()
}

pub(crate) fn hits_in(
    path: &RepoPath,
    outside: bool,
    text: &str,
    matches: impl Iterator<Item = Range<usize>>,
) -> Vec<Hit> {
    let mut hits = Vec::new();
    let (mut line, mut counted) = (0, 0);
    for found in matches.take(MAX_HITS) {
        line += text[counted..found.start].matches('\n').count();
        counted = found.start;
        hits.push(hit(path, outside, text, found, line));
    }
    hits
}

fn hit(path: &RepoPath, outside: bool, text: &str, bytes: Range<usize>, line: usize) -> Hit {
    let start = text[..bytes.start].rfind('\n').map_or(0, |at| at + 1);
    let end = text[bytes.start..].find('\n');
    let end = end.map_or(text.len(), |at| bytes.start + at);
    let indent = text[start..end].len() - text[start..end].trim_start().len();
    let start = (start + indent).min(bytes.start);
    // A match far along a long line is still shown.
    let from = text.ceil_char_boundary(start.max(bytes.start.saturating_sub(BEFORE)));
    let from = if from - start < BEFORE { start } else { from };
    let to = text.floor_char_boundary(end.min(bytes.end.min(end) + AFTER));
    Hit {
        path: path.clone(),
        outside,
        line,
        text: text[from..to].trim_end().replace('\t', " ").into(),
        mark: bytes.start - from..bytes.end.min(to) - from,
        bytes,
    }
}

impl VersoWindow {
    fn search_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> &mut Search {
        self.search.get_or_insert_with(|| {
            let query = cx.new(|cx| InputState::new(window, cx).placeholder("Search in all files"));
            let events = cx.subscribe(&query, |this: &mut Self, _, event, cx| {
                if matches!(event, InputEvent::Change | InputEvent::PressEnter { .. }) {
                    this.search_files(cx);
                }
            });
            Search {
                query,
                match_case: false,
                folder: String::new(),
                title: None,
                rows: Rc::default(),
                hits: 0,
                note: "".into(),
                waiting: false,
                cancel: Cancel::new(),
                task: Task::ready(()),
                _events: events,
            }
        })
    }

    /// Searches in one folder until the reader chooses otherwise.
    pub(crate) fn search_in(
        &mut self,
        folder: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.search_panel(window, cx).folder = folder;
        self.open_search(window, cx);
    }

    pub(crate) fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.code().document().map(|document| {
            let buffer = &document.side(self.code().active).buffer;
            buffer.selected_text().to_owned()
        });
        let selected = selected.filter(|text| !text.is_empty() && !text.contains('\n'));
        self.show_files(Files::Search, cx);
        self.wants_focus = false;
        let query = self.search_panel(window, cx).query.clone();
        query.update(cx, |query, cx| {
            if let Some(text) = selected {
                query.set_value(text, window, cx);
            }
            query.focus(window, cx);
        });
        self.search_files(cx);
    }

    fn search_files(&mut self, cx: &mut Context<Self>) {
        let files = self.snapshot.as_ref().map(|s| s.full_tree.clone());
        let root = self.repository.root().to_owned();
        let (Some(search), Some(files)) = (&mut self.search, files) else {
            return;
        };
        let query = search.query.read(cx).value();
        let escaped = regex::escape(&query);
        let mut pattern = RegexBuilder::new(&escaped);
        let pattern = pattern.case_insensitive(!search.match_case).build();
        search.cancel.cancel();
        search.waiting = false;
        search.title = None;
        let Some(pattern) = pattern.ok().filter(|_| !query.is_empty()) else {
            search.task = Task::ready(());
            search.show(Vec::new(), "".into());
            cx.notify();
            return;
        };
        search.cancel = Cancel::new();
        let cancel = search.cancel.clone();
        let folder = search.folder.clone();
        search.task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            let hits = on_thread(move || {
                let paths = files_in(&files, &folder);
                self::search(&root, &paths, &pattern, &cancel)
            });
            let hits = hits.await.unwrap_or_default();
            // Fails only if the window has closed.
            let _ = this.update(cx, |this, cx| {
                if let Some(search) = &mut this.search {
                    let note = match hits.len() {
                        0 => "Nothing found".into(),
                        MAX_HITS => format!("The first {MAX_HITS} matches"),
                        found => count(found, "result"),
                    };
                    search.show(hits, note.into());
                }
                cx.notify();
            });
        });
        cx.notify();
    }

    /// Asks a language server about the symbol at the caret.
    pub(crate) fn ask_language(
        &mut self,
        question: Question,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((path, text, at)) = self.symbol_at_caret() else {
            return;
        };
        let range = verso_edit::Buffer::new(text.clone()).word_at(at);
        let word = text[range.clone()].to_owned();
        // Right after a type's name, rust-analyzer lists only where it is made.
        let at = range.start;
        let title: SharedString = match question {
            Question::Definition => format!("Definition of {word}"),
            Question::References => format!("References to {word}"),
            Question::Callers => format!("Callers of {word}"),
        }
        .into();
        if question != Question::Definition {
            self.show_files(Files::Search, cx);
        }
        let search = self.search_panel(window, cx);
        search.cancel.cancel();
        search.cancel = Languages::limit();
        let cancel = search.cancel.clone();
        let quiet = question == Question::Definition;
        if !quiet {
            search.title = Some(title.clone());
            search.show(Vec::new(), "".into());
        }
        let languages = self.languages.clone();
        let root = self.repository.root().to_owned();
        // Names answer at once what a server can only say once it is loaded.
        let files = self.snapshot.as_ref().map(|s| s.full_tree.clone());
        let files = files.filter(|_| question != Question::Callers && !languages.is_ready(&path));
        let name = self.file().map(|file| Use {
            root: root.clone(),
            path: file.path.clone(),
            text: text.clone(),
            word: range,
        });
        let stop = cancel.clone();
        let named = files.zip(name).map(|(files, name)| {
            on_thread(move || match question {
                Question::Definition => name.definition(&files, &stop),
                _ => Meant {
                    hits: name.references(&files, &stop),
                    sure: false,
                },
            })
        });
        if let Some(search) = &mut self.search {
            search.waiting = !quiet;
        }
        let answer = on_thread(move || {
            let answer = languages.ask(question, &path, text, at, &cancel)?;
            Ok::<_, String>((places(&root, answer.found), answer.skipped.len()))
        });
        let progress = self.watch_progress(cx);
        let task = cx.spawn(async move |this, cx| {
            let named = match named {
                Some(named) => named.await.unwrap_or_default(),
                None => Meant::default(),
            };
            // Set if the names are listed until the server answers.
            let listed = !named.hits.is_empty();
            if listed {
                let sure = named.sure;
                let shown = this.update(cx, |this, cx| {
                    this.show_named(named, title.clone(), cx);
                });
                if sure || shown.is_err() {
                    return;
                }
            }
            let quiet = quiet && !listed;
            let answer = answer.await;
            drop(progress);
            // Fails only if the window has closed.
            let _ = this.update(cx, |this, cx| {
                this.language_note = None;
                if let Some(search) = &mut this.search {
                    search.waiting = false;
                }
                let answer = answer.unwrap_or_else(|_| Err("The question was dropped.".into()));
                match answer {
                    Ok((hits, _)) if quiet && hits.len() == 1 => {
                        this.go_to(hits.into_iter().next(), cx);
                    }
                    Ok((hits, _)) if quiet && hits.is_empty() => {
                        this.language_note = Some(format!("No definition of {word} found").into());
                    }
                    Ok((hits, _)) if listed && hits.is_empty() => {
                        if let Some(search) = &mut this.search {
                            search.note =
                                "Found by name only. The language server knows none.".into();
                        }
                    }
                    Err(problem) if listed => {
                        // What was found by name is better than nothing.
                        if let Some(search) = &mut this.search {
                            search.note = format!("Found by name only. {problem}").into();
                        }
                    }
                    Err(problem) if quiet => this.language_note = Some(problem.into()),
                    answer => {
                        if this.panel != Files::Search {
                            this.show_files(Files::Search, cx);
                        }
                        if let Some(search) = &mut this.search {
                            let (hits, note) = match answer {
                                Ok((hits, skipped)) => {
                                    let mut note = count(hits.len(), "result");
                                    if skipped > 0 {
                                        note += &format!(", {} left out", count(skipped, "file"));
                                    }
                                    (hits, note)
                                }
                                Err(problem) => (Vec::new(), problem),
                            };
                            search.title = Some(title);
                            search.show(hits, note.into());
                        }
                    }
                }
                cx.notify();
            });
        });
        if let Some(search) = &mut self.search {
            search.task = task;
        }
    }

    /// Shows what was found by name, or goes there if that must be it.
    fn show_named(&mut self, named: Meant, title: SharedString, cx: &mut Context<Self>) {
        self.language_note = None;
        if named.sure {
            if let Some(search) = &mut self.search {
                // The server goes on loading, but nobody waits for its answer.
                search.cancel.cancel();
                search.waiting = false;
            }
            self.go_to(named.hits.into_iter().next(), cx);
        } else {
            if self.panel != Files::Search {
                self.show_files(Files::Search, cx);
            }
            if let Some(search) = &mut self.search {
                let note = format!("{} by name", count(named.hits.len(), "result"));
                search.title = Some(title);
                search.waiting = true;
                search.show(named.hits, note.into());
            }
        }
        cx.notify();
    }

    /// Starts the language server for a file the reader looks at.
    pub(crate) fn prepare_language(&self, file: &ChangedFile) {
        // Tests must not start one, and out of view none is needed.
        if cfg!(test) || !self.is_active() || file.outside || file.commit.is_some() {
            return;
        }
        let languages = self.languages.clone();
        if let Some(path) = file.path.to_path() {
            std::thread::spawn(move || languages.prepare(&path));
        }
    }

    /// Shows in the status bar what a language server is busy with.
    pub(crate) fn watch_progress(&self, cx: &mut Context<Self>) -> Task<()> {
        let languages = self.languages.clone();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(400))
                    .await;
                let waiting = languages.waiting();
                let shown = this.update(cx, |this, cx| {
                    this.language_note = waiting.map(SharedString::from);
                    cx.notify();
                });
                if shown.is_err() {
                    return;
                }
            }
        })
    }

    /// The file on screen, its text, and where the caret is.
    fn symbol_at_caret(&self) -> Option<(PathBuf, Arc<String>, usize)> {
        let document = self.code().document()?;
        // A server only knows the files as they are now.
        let buffer = &document.after.buffer;
        let known = self.code().active == verso_review::Side::After;
        let file = self.file().filter(|file| known && file.commit.is_none())?;
        let path = file.path.to_path()?;
        let full = self.repository.root().join(path);
        Some((full, buffer.text().clone(), buffer.selection().head))
    }

    pub(crate) fn can_ask_language(&self) -> bool {
        self.symbol_at_caret().is_some()
    }

    /// Opens a file at a place, and remembers where the reader was.
    pub(crate) fn go_to(&mut self, hit: Option<Hit>, cx: &mut Context<Self>) {
        let Some(hit) = hit else {
            return;
        };
        self.remember_place();
        self.open_at(hit.path, hit.outside, hit.bytes, cx);
    }

    /// Opens a file where the reader left it.
    pub(crate) fn go_to_file(&mut self, path: RepoPath, outside: bool, cx: &mut Context<Self>) {
        self.remember_place();
        self.show_file(path, outside, cx);
    }

    fn show_file(&mut self, path: RepoPath, outside: bool, cx: &mut Context<Self>) {
        let file = match outside {
            true => Some(ChangedFile::outside(path.clone())),
            false => self.snapshot.as_ref().and_then(|s| s.file(&path)),
        };
        // Git ignores some files, which are only on disk.
        let ignored = || {
            let path = self.repository.root().join(path.to_path()?);
            let path = path.is_file().then_some(path)?;
            let path = RepoPath::new(path.as_os_str().as_encoded_bytes());
            Some(ChangedFile::outside(path))
        };
        if let Some(file) = file.or_else(ignored) {
            self.open(file, cx);
        }
    }

    pub(crate) fn open_at(
        &mut self,
        path: RepoPath,
        outside: bool,
        bytes: Range<usize>,
        cx: &mut Context<Self>,
    ) {
        let snapshot = self.snapshot.as_ref();
        let file = if outside {
            Some(ChangedFile::outside(path))
        } else {
            snapshot.and_then(|snapshot| snapshot.file(&path))
        };
        if let Some(file) = file {
            self.open_file_at(file, bytes, cx);
        }
    }

    pub(crate) fn open_file_at(
        &mut self,
        file: ChangedFile,
        bytes: Range<usize>,
        cx: &mut Context<Self>,
    ) {
        self.open(file, cx);
        if let Some(tab) = self.tabs.get_mut(self.current) {
            tab.go_to(bytes);
        }
    }

    fn place(&self) -> Option<Place> {
        // The files of a commit are gone once another one is shown.
        let file = self.file().filter(|file| file.commit.is_none())?;
        // It may still be loading.
        let document = self.code().document();
        let document = document.filter(|_| !self.code().is_rendered());
        let head = document.map(|document| document.after.buffer.selection().head);
        Some(Place::File(file.path.clone(), file.outside, head))
    }

    pub(crate) fn remember_place(&mut self) {
        self.places_ahead.clear();
        self.places_behind.extend(self.place());
    }

    /// Remembers the chat on screen before another one is shown.
    pub(crate) fn remember_chat(&mut self) {
        let chat = self.chats.current().entity_id();
        self.places_ahead.clear();
        self.places_behind.push(Place::Chat(chat, self.layout));
    }

    pub(crate) fn walk_places(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        loop {
            let place = match back {
                true => self.places_behind.pop(),
                false => self.places_ahead.pop(),
            };
            let Some(place) = place else {
                return;
            };
            let here = match &place {
                Place::File(path, outside, _) => {
                    let snapshot = self.snapshot.as_ref();
                    let exists = *outside || snapshot.is_some_and(|s| s.file(path).is_some());
                    let here = self.place();
                    let seen =
                        self.tab == Tab::Code && self.layout != Layout::Agent && !self.map_open;
                    if !exists || seen && here.as_ref() == Some(&place) {
                        continue;
                    }
                    here
                }
                Place::Chat(chat, _) => {
                    if self.chats.index_of(*chat).is_none() {
                        // It was closed since.
                        continue;
                    }
                    let shown = self.chats.current().entity_id();
                    Some(Place::Chat(shown, self.layout))
                }
                // The other worktree remembers this one.
                Place::Worktree(_) => None,
            };
            match back {
                true => self.places_ahead.extend(here),
                false => self.places_behind.extend(here),
            }
            match place {
                Place::File(path, outside, at) => {
                    self.show_file(path, outside, cx);
                    // A tab that is still open may be scrolled away from there.
                    let now = self.place();
                    let moved = !matches!(now, Some(Place::File(_, _, now)) if now == at);
                    if let Some(at) = at.filter(|_| moved)
                        && let Some(tab) = self.tabs.get_mut(self.current)
                    {
                        tab.go_to(at..at);
                    }
                }
                Place::Chat(chat, layout) => {
                    if let Some(index) = self.chats.index_of(chat) {
                        self.show_chat(index, window, cx);
                        self.set_layout(layout, cx);
                    }
                }
                Place::Worktree(root) => cx.emit(WindowEvent::Walk(root, back)),
            }
            return;
        }
    }

    pub(crate) fn search_results(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let search = self.search.as_ref()?;
        let case = segment("Aa", search.match_case).on_click(cx.listener(|this, _, _, cx| {
            if let Some(search) = &mut this.search {
                search.match_case = !search.match_case;
            }
            this.search_files(cx);
        }));
        let rows = search.rows.clone();
        let list = uniform_list(
            "search-results",
            rows.len(),
            cx.processor(move |this, range: Range<usize>, _, cx| {
                range
                    .map(|index| this.result_row(&rows, index, cx))
                    .collect()
            }),
        );
        let results = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .p_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(Input::new(&search.query)))
                    .child(segments().child(case)),
            )
            .children((!search.folder.is_empty()).then(|| self.search_folder(search, cx)))
            .children(
                search
                    .title
                    .clone()
                    .map(|title| ellipsis(title).flex_none().px_3().pb_1()),
            )
            .child(muted(search.note.clone()).px_3().pb_2().whitespace_normal())
            .children(search.waiting.then(|| {
                let work = self.language_note.clone();
                let work = work.unwrap_or("Asking the language server".into());
                muted(work).px_3().pb_2().whitespace_normal()
            }))
            .child(list.flex_1().min_h_0());
        Some(results.into_any_element())
    }

    /// Says that the search is limited to a folder, and ends that.
    fn search_folder(&self, search: &Search, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let everywhere = close_button(true, false)
            .debug_selector(|| "search-everywhere".into())
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(search) = &mut this.search {
                    search.folder.clear();
                }
                this.search_files(cx);
            }));
        div()
            .flex_none()
            .px_3()
            .pb_1()
            .flex()
            .items_center()
            .gap_1()
            .child(muted("Only in"))
            .child(ellipsis(search.folder.clone()))
            .child(everywhere)
    }

    fn result_row(&self, rows: &[ResultRow], index: usize, cx: &mut Context<Self>) -> AnyElement {
        let row = list_row(("found", index), false);
        match &rows[index] {
            ResultRow::File { path, hits } => {
                let path = path.to_string();
                let (directory, name) = path.rsplit_once(['/', '\\']).unwrap_or(("", &path));
                row.cursor_default()
                    .child(file_icon(name))
                    .child(div().flex_none().child(SharedString::from(name.to_owned())))
                    .child(ellipsis(directory.to_owned()).text_color(rgb(theme::MUTED)))
                    .child(muted(hits.to_string()))
                    .into_any_element()
            }
            ResultRow::Hit(hit) => {
                let target = hit.clone();
                let mark = gpui::HighlightStyle {
                    background_color: Some(rgb(theme::CHANGED_TEXT).into()),
                    ..gpui::HighlightStyle::default()
                };
                let text = StyledText::new(hit.text.clone());
                let text = match hit.mark.is_empty() {
                    true => text,
                    false => text.with_highlights([(hit.mark.clone(), mark)]),
                };
                row.pl(ui(16.))
                    .child(
                        muted((hit.line + 1).to_string())
                            .min_w(ui(30.))
                            .text_right()
                            .text_size(ui(11.)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .font_family(theme::code_font())
                            .text_size(ui(12.))
                            .child(text),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.go_to(Some(target.clone()), cx);
                    }))
                    .into_any_element()
            }
        }
    }

    pub(crate) fn run_navigation(
        &mut self,
        command: Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match command {
            Command::SearchFiles => self.search_in(String::new(), window, cx),
            Command::GoToDefinition => self.ask_language(Question::Definition, window, cx),
            Command::FindReferences => self.ask_language(Question::References, window, cx),
            Command::FindCallers => self.ask_language(Question::Callers, window, cx),
            Command::Back => self.walk_places(true, window, cx),
            Command::Forward => self.walk_places(false, window, cx),
            _ => {}
        }
    }
}

impl Search {
    fn show(&mut self, hits: Vec<Hit>, note: SharedString) {
        let mut rows: Vec<ResultRow> = Vec::new();
        let mut heading = 0;
        self.hits = hits.len();
        for hit in hits {
            match rows.get_mut(heading) {
                Some(ResultRow::File { path, hits }) if *path == hit.path => *hits += 1,
                _ => {
                    heading = rows.len();
                    let path = hit.path.clone();
                    rows.push(ResultRow::File { path, hits: 1 });
                }
            }
            rows.push(ResultRow::Hit(hit));
        }
        self.rows = Rc::new(rows);
        self.note = note;
    }
}

/// Turns what a server found into rows, reading each file once.
fn places(root: &Path, mut found: Vec<crate::language::Place>) -> Vec<Hit> {
    let order = |place: &crate::language::Place| {
        let location = &place.location;
        // The project's own files come first.
        let outside = !location.path.starts_with(root);
        (outside, location.path.clone(), location.bytes.start)
    };
    found.sort_by_cached_key(order);
    found.dedup_by(|a, b| a.location == b.location);
    let mut read: Option<(PathBuf, String)> = None;
    let mut hits = Vec::new();
    for place in found {
        let location = place.location;
        if read.as_ref().is_none_or(|(path, _)| *path != location.path) {
            let Ok(bytes) = std::fs::read(&location.path) else {
                continue;
            };
            let text = String::from_utf8_lossy(&bytes).into_owned();
            read = Some((location.path.clone(), text));
        }
        let Some((_, text)) = &read else {
            continue;
        };
        if text.get(location.bytes.clone()).is_none() {
            // The file on disk is not the one the server described.
            continue;
        }
        let (path, outside) = repo_path(root, &location.path);
        let mut hit = hit(&path, outside, text, location.bytes, location.line);
        if let Some(function) = place.function {
            hit.text = format!("{}  ({function})", hit.text).into();
        }
        hits.push(hit);
    }
    hits
}

/// The path as Git writes it, or the full path of a file that is elsewhere.
pub(crate) fn repo_path(root: &Path, path: &Path) -> (RepoPath, bool) {
    match path.strip_prefix(root) {
        Ok(inside) => {
            let parts: Vec<_> = inside
                .components()
                .map(|part| part.as_os_str().as_encoded_bytes())
                .collect();
            (RepoPath::new(parts.join(&b'/')), false)
        }
        Err(_) => (RepoPath::new(path.as_os_str().as_encoded_bytes()), true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::tests::{open, settle};
    use gpui::TestAppContext;

    #[test]
    fn a_search_can_be_limited_to_a_folder() {
        let paths = ["src/a", "src/deep/b", "srcs/c", "d"].map(|path| (RepoPath::new(path), None));
        let files = Folder::new(paths);
        let found = files_in(&files, "src/");
        assert_eq!(found, ["src/deep/b", "src/a"].map(RepoPath::new));
        assert_eq!(files_in(&files, "").len(), 4);
    }

    #[test]
    fn matches_are_shown_with_what_is_around_them() {
        let pattern = Regex::new("foo").unwrap();
        let long = format!("{}foo{}", "é".repeat(500), "x".repeat(500));
        let text = format!("a\r\n\tfoo(foo);\r\n{long}\nend foo");
        let path = RepoPath::new("a.rs");
        let hits = hits_in(
            &path,
            false,
            &text,
            pattern.find_iter(&text).map(|found| found.range()),
        );
        let shown: Vec<_> = hits
            .iter()
            .map(|hit| (hit.line, &hit.text[hit.mark.clone()]))
            .collect();
        assert_eq!(shown, [(1, "foo"), (1, "foo"), (2, "foo"), (3, "foo")]);
        assert_eq!(hits[1].text, "foo(foo);");
        assert!(hits[2].text.len() < 300);
        assert_eq!(hits[3].text, "end foo");
    }

    #[gpui::test]
    fn every_file_is_searched_and_places_are_remembered(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        std::fs::create_dir(directory.path().join("src")).unwrap();
        let other = "one\ntwo\nNeedle here\n";
        std::fs::write(directory.path().join("src/b.txt"), other).unwrap();
        std::fs::write(directory.path().join("binary"), b"needle\0").unwrap();
        let (view, cx) = open(directory.path(), ["old\n", "new\nneedle\n"], cx);
        cx.simulate_keystrokes("ctrl-shift-f");
        settle(cx);
        cx.simulate_input("needle");
        cx.executor().allow_parking();
        cx.executor().advance_clock(PAUSE);
        for _ in 0..200 {
            settle(cx);
            if view.read_with(cx, |view, _| view.search.as_ref().unwrap().hits > 0) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let hits = view.read_with(cx, |view, _| {
            let rows = view.search.as_ref().unwrap().rows.clone();
            let hits = rows.iter().filter_map(|row| match row {
                ResultRow::Hit(hit) => Some(hit.clone()),
                ResultRow::File { .. } => None,
            });
            hits.collect::<Vec<_>>()
        });
        let places: Vec<_> = hits
            .iter()
            .map(|hit| (hit.path.to_string(), hit.line))
            .collect();
        assert_eq!(places, [("src/b.txt".to_owned(), 2), ("a.txt".into(), 1)]);

        let here = |view: &VersoWindow| {
            let document = view.code().document().unwrap();
            let selection = document.after.buffer.selection().range();
            (view.file().unwrap().path.to_string(), selection)
        };
        view.update(cx, |view, cx| view.go_to(Some(hits[0].clone()), cx));
        settle(cx);
        view.read_with(cx, |view, _| {
            assert_eq!(here(view), ("src/b.txt".into(), 8..14))
        });
        view.update_in(cx, |view, window, cx| view.walk_places(true, window, cx));
        settle(cx);
        view.read_with(cx, |view, _| assert_eq!(here(view), ("a.txt".into(), 0..0)));
        view.update_in(cx, |view, window, cx| view.walk_places(false, window, cx));
        settle(cx);
        view.read_with(cx, |view, _| assert_eq!(here(view).0, "src/b.txt"));
    }

    #[gpui::test]
    fn files_opened_by_hand_are_places_too(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        for name in ["b.txt", "c.txt"] {
            std::fs::write(directory.path().join(name), "text\n").unwrap();
        }
        let (view, cx) = open(directory.path(), ["old\n", "new\n"], cx);
        let file = |cx: &mut gpui::VisualTestContext| {
            settle(cx);
            view.read_with(cx, |view, _| view.file().unwrap().path.to_string())
        };
        let walk = |back, cx: &mut gpui::VisualTestContext| {
            view.update_in(cx, |view, window, cx| view.walk_places(back, window, cx));
            file(cx)
        };
        for name in ["b", "c"] {
            cx.simulate_keystrokes("ctrl-p");
            cx.simulate_input(name);
            cx.simulate_keystrokes("enter");
            assert_eq!(file(cx), format!("{name}.txt"));
        }
        // Opening what is shown already is no step.
        view.update(cx, |view, _| view.remember_place());
        assert_eq!(walk(true, cx), "b.txt");
        assert_eq!(walk(true, cx), "a.txt");
        assert_eq!(walk(false, cx), "b.txt");
        cx.simulate_keystrokes("ctrl-tab");
        assert_eq!(file(cx), "c.txt");
        assert_eq!(walk(true, cx), "b.txt");

        // One that is gone is passed over.
        std::fs::remove_file(directory.path().join("c.txt")).unwrap();
        crate::code::tests::git(directory.path(), &["commit", "-qam", "gone"]);
        cx.executor().advance_clock(crate::window::REFRESH);
        settle(cx);
        assert_eq!(walk(false, cx), "b.txt");
        assert_eq!(walk(true, cx), "a.txt");
    }

    #[gpui::test]
    fn names_are_enough_without_a_language_server(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        std::fs::create_dir(directory.path().join("src")).unwrap();
        let used = "use crate::b::Tree;\nfn f(t: Tree) { find(t) }\nfn find(t: Tree) {}\n";
        std::fs::write(directory.path().join("src/a.rs"), used).unwrap();
        std::fs::write(
            directory.path().join("src/b.rs"),
            "// A Tree.\npub struct Tree;\n",
        )
        .unwrap();
        let (view, cx) = open(directory.path(), ["old\n", "new\n"], cx);
        cx.executor().allow_parking();
        let here = |view: &VersoWindow| {
            let document = view.code().document()?;
            let head = document.after.buffer.selection().range().start;
            Some((view.file()?.path.to_string(), head))
        };
        // Puts the caret on a word of `a.rs` and asks.
        let ask = |at: usize, command: Command, cx: &mut gpui::VisualTestContext| {
            let word = at..at + 1;
            let hit = hit(&RepoPath::new("src/a.rs"), false, used, word, 0);
            view.update(cx, |view, cx| view.go_to(Some(hit), cx));
            settle(cx);
            view.update_in(cx, |view, window, cx| view.run(command, window, cx));
        };
        let wait = |done: &dyn Fn(&VersoWindow) -> bool, cx: &mut gpui::VisualTestContext| {
            for _ in 0..400 {
                settle(cx);
                if view.read_with(cx, |view, _| done(view)) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            panic!("nothing happened");
        };
        let call = used.find("find").unwrap();
        ask(call, Command::GoToDefinition, cx);
        let own = ("src/a.rs".to_owned(), used.rfind("find").unwrap());
        wait(&|view| here(view) == Some(own.clone()), cx);
        let argument = used.find("t: Tree").unwrap() + 3;
        ask(argument, Command::GoToDefinition, cx);
        wait(&|view| here(view) == Some(("src/b.rs".into(), 22)), cx);

        ask(argument, Command::FindReferences, cx);
        let kept = |view: &VersoWindow| {
            let search = view.search.as_ref().unwrap();
            search.hits == 4 && !search.waiting && search.note.contains("by name only")
        };
        wait(&kept, cx);
    }

    #[test]
    fn paths_outside_the_repository_are_kept_whole() {
        let root = std::env::temp_dir();
        let inside = root.join("a").join("b.rs");
        assert_eq!(repo_path(&root, &inside), (RepoPath::new("a/b.rs"), false));
        let elsewhere = root.parent().unwrap().join("elsewhere.rs");
        let (path, outside) = repo_path(&root, &elsewhere);
        assert!(outside);
        assert_eq!(root.join(path.to_path().unwrap()), elsewhere);
    }
}
