//! The file tree and what can be done in it: making, renaming, moving, copying
//! and deleting files and folders.

use crate::code::check_mark;
use crate::disk;
use crate::map::DraggedLabel;
use crate::project::{ChangedFile, all_files};
use crate::tabs::full_path;
use crate::theme::{self, rgb, ui};
use crate::tree::TreeRow;
use crate::window::{
    Files, Place, VersoWindow, ellipsis, file_icon, fold_icon, icon, line_count, list_row, muted,
    path_items, warn,
};
use gpui::{
    AnyElement, Context, DragMoveEvent, Entity, IntoElement, KeyDownEvent, ParentElement, Pixels,
    Point, PromptLevel, ScrollStrategy, SharedString, Stateful, Styled, Subscription, Task,
    UniformListScrollHandle, WeakEntity, Window, deferred, div, prelude::*, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use std::path::Path;
use std::time::Duration;
use verso_core::RepoPath;
use verso_git::Repository;

/// How long something is held over a closed folder before that opens.
const LINGER: Duration = Duration::from_millis(700);

/// What the reader gives a name to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum What {
    File,
    Folder,
    Copy,
    /// Something that exists.
    Rename,
}

struct Naming {
    what: What,
    /// The folder for something new, empty or ending in a slash. Otherwise what
    /// is copied or renamed, without a slash at the end.
    path: String,
    input: Entity<InputState>,
    /// Why the name cannot be used.
    problem: Option<SharedString>,
    _events: Subscription,
}

/// Paths of folders have no slash at the end here.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Change {
    File(String),
    Folder(String),
    Copy(String, String),
    Move(String, String),
    Delete(String),
}

#[derive(Default)]
pub(crate) struct FileActions {
    naming: Option<Naming>,
    /// How many changes to files are under way.
    pub running: usize,
    /// The folder that something is dragged over, empty or ending in a slash.
    drop_on: Option<SharedString>,
    /// Opens a folder that the mouse stays on.
    opening: Option<Task<()>>,
    /// The places in the list of changes, their tree and the one of all files.
    scroll: [UniformListScrollHandle; 3],
}

/// A file or folder on its way to another folder.
struct DraggedFile {
    path: String,
}

/// Its name beside the mouse, where it hides nothing.
struct DraggedName {
    name: String,
    /// Where in its row it was taken.
    grabbed: Point<Pixels>,
}

impl Render for DraggedName {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let label = cx.new(|_| DraggedLabel(self.name.clone()));
        div()
            .pl(self.grabbed.x + ui(12.))
            .pt(self.grabbed.y + ui(10.))
            .child(label)
    }
}

impl FileActions {
    pub fn scroll(&self, panel: Files) -> &UniformListScrollHandle {
        &self.scroll[match panel {
            Files::List => 0,
            Files::Tree => 1,
            _ => 2,
        }]
    }
}

impl Change {
    /// Returns whether the file can be seen afterwards.
    fn carry_out(&self, repository: &Repository) -> std::io::Result<bool> {
        let root = repository.root();
        let file = match self {
            Self::File(path) => disk::make_file(root, path).map(|()| Some(path)),
            Self::Folder(path) => disk::make_folder(root, path).map(|()| None),
            Self::Copy(from, to) => disk::copy_file(root, from, to).map(|()| Some(to)),
            Self::Move(from, to) => {
                let to = disk::rename(root, from, to).map(|()| to)?;
                Ok(full_path(root, &RepoPath::new(to.as_str()))
                    .is_some_and(|path| path.is_file())
                    .then_some(to))
            }
            Self::Delete(path) => disk::delete(root, path).map(|()| None),
        }?;
        // Git may have been told to ignore it.
        let listed = |file: &String| {
            let file = RepoPath::new(file.as_str());
            all_files(repository).map_or(true, |all| all.contains(&file))
        };
        Ok(file.is_none_or(listed))
    }

    fn failure(&self) -> String {
        let name = |path: &str| disk::split(path).1.to_owned();
        match self {
            Self::File(path) | Self::Folder(path) | Self::Copy(_, path) => {
                format!("{} could not be made", name(path))
            }
            Self::Move(from, to) if disk::split(from).0 == disk::split(to).0 => {
                format!("{} could not be renamed", name(from))
            }
            Self::Move(from, _) => format!("{} could not be moved", name(from)),
            Self::Delete(path) => format!("{} could not be deleted", name(path)),
        }
    }
}

/// The path after moving something into a folder, unless that changes nothing
/// or the folder is inside it.
fn moved_to(path: &str, folder: &str) -> Option<String> {
    let (parent, name) = disk::split(path);
    let inside = disk::follow(folder, path, "").is_some();
    (parent != folder && !inside).then(|| format!("{folder}{name}"))
}

fn is_inside(path: &RepoPath, folder: &str) -> bool {
    disk::follow(&path.to_string(), folder, "").is_some()
}

/// The path of a folder as in the rest of this module.
fn bare(folder: &str) -> String {
    folder.strip_suffix('/').unwrap_or(folder).to_owned()
}

/// A menu item that does something with the window.
fn item(
    label: impl Into<SharedString>,
    this: &WeakEntity<VersoWindow>,
    act: impl Fn(&mut VersoWindow, &mut Window, &mut Context<VersoWindow>) + 'static,
) -> PopupMenuItem {
    let this = this.clone();
    PopupMenuItem::new(label).on_click(move |_, window, cx| {
        // Fails only if the window has closed.
        let _ = this.update(cx, |this, cx| act(this, window, cx));
    })
}

/// Items that make something new in a folder. `at` names it if that is not
/// clear.
fn new_items(menu: PopupMenu, folder: &str, at: &str, this: &WeakEntity<VersoWindow>) -> PopupMenu {
    let new = |label: &str, what| {
        let folder = folder.to_owned();
        item(format!("{label}{at}…"), this, move |this, window, cx| {
            this.start_naming(what, folder.clone(), window, cx);
        })
    };
    menu.item(new("New file", What::File))
        .item(new("New folder", What::Folder))
}

impl VersoWindow {
    /// Whether the files on the left are those on disk, not of a commit.
    fn shows_disk(&self) -> bool {
        self.snapshot.is_some() && (self.panel == Files::All || self.commit.changes.is_none())
    }

    /// Opens the folders around a file, given its path.
    fn unfold(&mut self, path: &str) {
        for (slash, _) in path.match_indices('/') {
            let folder = SharedString::from(path[..=slash].to_owned());
            match self.panel {
                Files::Tree => {
                    self.closed.remove(&folder);
                }
                _ => {
                    self.opened.insert(folder);
                }
            }
        }
    }

    /// Asks for a name beside the file that is open.
    pub(crate) fn name_beside(&mut self, what: What, window: &mut Window, cx: &mut Context<Self>) {
        let file = self.file().filter(|file| file.is_on_disk());
        let path = file.map(|file| file.path.to_string());
        let folder = path.map(|path| disk::split(&path).0.to_owned());
        self.start_naming(what, folder.unwrap_or_default(), window, cx);
    }

    pub(crate) fn rename_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(file) = self.file().filter(|file| file.is_on_disk()) {
            self.start_naming(What::Rename, file.path.to_string(), window, cx);
        }
    }

    /// Shows a field for a name in the tree.
    fn start_naming(
        &mut self,
        what: What,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = disk::split(&path).1;
        let (name, hint) = match what {
            What::File => (String::new(), "Name of the file"),
            What::Folder => (String::new(), "Name of the folder"),
            What::Copy => (disk::copy_name(name), ""),
            What::Rename => (name.to_owned(), ""),
        };
        // The ending mostly stays.
        let stem = name.rfind('.').filter(|&dot| dot > 0);
        let stem = stem.unwrap_or(name.len());
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(name)
                .placeholder(hint)
        });
        let events = cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => this.finish_naming(window, cx),
            InputEvent::Blur => this.stop_naming(cx),
            InputEvent::Change => {
                if let Some(naming) = &mut this.file_actions.naming {
                    naming.problem = None;
                    cx.notify();
                }
            }
            _ => {}
        });
        let changed = self.files().iter().any(|file| is_inside(&file.path, &path));
        let place = match what {
            What::Rename => self.shows_disk() && changed && self.panel != Files::Purpose,
            // It may not be among the changes, such as a new folder.
            _ => false,
        };
        self.map_open = false;
        self.sidebar = true;
        if !place && self.panel != Files::All {
            self.show_files(Files::All, cx);
        }
        self.unfold(&path);
        self.file_actions.naming = Some(Naming {
            what,
            path: path.clone(),
            input: input.clone(),
            problem: None,
            _events: events,
        });
        self.arrange();
        let list = self.panel == Files::List;
        let row = match list {
            true => self.files().iter().position(|f| f.path.to_string() == path),
            false => self.tree.iter().position(|row| match row {
                TreeRow::Name { .. } => true,
                TreeRow::Folder { path: own, .. } => what == What::Rename && bare(own) == path,
                TreeRow::File { path: own, .. } => what == What::Rename && own.to_string() == path,
            }),
        };
        if let Some(row) = row {
            let scroll = self.file_actions.scroll(self.panel);
            scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }
        // The menu gives the focus back when it closes, so this comes after.
        cx.defer_in(window, move |_, window, cx| {
            input.update(cx, |input, cx| {
                input.focus(window, cx);
                input.set_selected_range(0..stem, cx);
            });
        });
        cx.notify();
    }

    pub(crate) fn stop_naming(&mut self, cx: &mut Context<Self>) {
        self.file_actions.naming = None;
        self.arrange();
        cx.notify();
    }

    fn finish_naming(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(naming) = &mut self.file_actions.naming else {
            return;
        };
        let (name, path) = (naming.input.read(cx).value(), naming.path.clone());
        let change = match naming.what {
            What::File => disk::new_path(&path, &name).map(Change::File),
            What::Folder => disk::new_path(&path, &name).map(Change::Folder),
            What::Copy => {
                disk::new_path(disk::split(&path).0, &name).map(|to| Change::Copy(path.clone(), to))
            }
            What::Rename => disk::renamed(&path, &name).map(|to| Change::Move(path.clone(), to)),
        };
        match change {
            Err(problem) => {
                naming.problem = Some(problem.into());
                cx.notify();
            }
            Ok(Change::Move(from, to)) if from == to => self.stop_naming(cx),
            Ok(change @ Change::Move(..)) if self.chats.are_working(cx) => {
                let title = format!("Rename {}?", disk::split(&path).1);
                self.ask_first(title, Vec::new(), "Rename", change, window, cx);
            }
            Ok(change) => self.change_files(change, window, cx),
        }
    }

    /// Asks whether to go on, and mentions agents that are working.
    fn ask_first(
        &mut self,
        title: String,
        mut detail: Vec<String>,
        yes: &str,
        change: Change,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.chats.are_working(cx) {
            let name = match &change {
                Change::Delete(_) => "An agent is working here and may still need it.",
                _ => "An agent is working here and may still use the old name.",
            };
            detail.push(name.into());
        }
        let detail = detail.join("\n\n");
        let detail = (!detail.is_empty()).then_some(&*detail);
        let answer = window.prompt(PromptLevel::Warning, &title, detail, &[yes, "Cancel"], cx);
        cx.spawn_in(window, async move |this, cx| {
            if answer.await == Ok(0) {
                // Fails only if the window has closed.
                let _ = this.update_in(cx, |this, window, cx| {
                    this.change_files(change, window, cx);
                });
            }
        })
        .detach();
    }

    fn delete(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let tabs = self.tabs.iter().filter(|tab| tab.code.is_unsaved());
        let tabs = tabs.filter(|tab| tab.file.is_on_disk() && is_inside(&tab.file.path, &path));
        let unsaved: Vec<_> = tabs.map(|tab| tab.file.path.to_string()).collect();
        let change = Change::Delete(path.clone());
        if unsaved.is_empty() && !self.chats.are_working(cx) {
            self.change_files(change, window, cx);
            return;
        }
        let title = format!("Delete {}?", disk::split(&path).1);
        let edits = (!unsaved.is_empty()).then(|| {
            let files = unsaved.join("\n");
            format!("These edits are not saved and would be lost:\n{files}")
        });
        let detail = edits.into_iter().collect();
        self.ask_first(title, detail, "Delete", change, window, cx);
    }

    fn change_files(&mut self, change: Change, window: &mut Window, cx: &mut Context<Self>) {
        self.file_actions.running += 1;
        let repository = self.repository.clone();
        let work = change.clone();
        let work = cx
            .background_executor()
            .spawn(async move { work.carry_out(&repository) });
        cx.spawn_in(window, async move |this, cx| {
            let done = work.await;
            // Fails only if the window has closed.
            let _ = this.update_in(cx, |this, window, cx| {
                this.file_actions.running -= 1;
                match done {
                    Ok(listed) => this.files_changed(change, listed, window, cx),
                    Err(error) => {
                        let error = error.to_string();
                        match &mut this.file_actions.naming {
                            Some(naming) => naming.problem = Some(error.into()),
                            None => warn(&change.failure(), &error, window, cx),
                        }
                    }
                }
                this.watch(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Lets everything that knows files by their path follow a change.
    fn files_changed(
        &mut self,
        change: Change,
        listed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(change, Change::Delete(_)) {
            self.stop_naming(cx);
        }
        let made = match &change {
            Change::File(path) | Change::Copy(_, path) => {
                if listed || self.shows_ignored {
                    self.remember_place();
                    // It is opened as soon as it has been found.
                    self.wanted = Some(RepoPath::new(path.as_str()));
                }
                Some(path)
            }
            Change::Folder(path) => Some(path),
            Change::Move(from, to) => {
                self.follow_move(from, to, window, cx);
                Some(to)
            }
            Change::Delete(path) => {
                self.drop_tabs(|file| file.is_on_disk() && is_inside(&file.path, path));
                None
            }
        };
        if let Some(path) = made {
            self.unfold(path);
            if !listed && !self.shows_ignored {
                let title = format!("{} is not shown", disk::split(path).1);
                let detail = "It is there, but Git is told to ignore files with this name. \
                              The eye above the files shows them.";
                warn(&title, detail, window, cx);
            }
        }
    }

    fn follow_move(&mut self, from: &str, to: &str, window: &mut Window, cx: &mut Context<Self>) {
        let follow = |path: &RepoPath| {
            let path = disk::follow(&path.to_string(), from, to)?;
            Some(RepoPath::new(path))
        };
        for index in 0..self.tabs.len() {
            let file = &self.tabs[index].file;
            if let Some(path) = follow(&file.path).filter(|_| file.is_on_disk()) {
                let ignored = file.ignored;
                let mut file = ChangedFile::unchanged(path);
                file.ignored = ignored;
                self.tabs[index].file = file;
                self.load(index, cx);
            }
        }
        for place in self.places_behind.iter_mut().chain(&mut self.places_ahead) {
            if let Place::File(path, false, _) = place
                && let Some(new) = follow(path)
            {
                *path = new;
            }
        }
        for folders in [&mut self.opened, &mut self.closed] {
            let moved = |folder: SharedString| match disk::follow(&folder, from, to) {
                Some(new) => new.into(),
                None => folder,
            };
            *folders = folders.drain().map(moved).collect();
        }
        if self.comments.follow(from, to) {
            self.keep_comments(window, cx);
        }
        let paths = [from, to].map(|path| RepoPath::new(path).to_path());
        if let [Some(from), Some(to)] = paths {
            let root: &Path = self.repository.root();
            let (from, to) = (root.join(from), root.join(to));
            if self.breakpoints.follow_move(&from, &to) {
                self.breakpoints_changed(window, cx);
            }
        }
    }

    /// Adds the row where something new gets its name.
    pub(crate) fn add_name_row(&mut self, rows: &mut Vec<TreeRow>) {
        let Some(naming) = &self.file_actions.naming else {
            return;
        };
        let path = &naming.path;
        let place = rows.iter().enumerate().find_map(|(index, row)| match row {
            TreeRow::Folder {
                path: own, depth, ..
            } => match naming.what {
                What::File | What::Folder => (own.as_ref() == path).then_some((index, depth + 1)),
                What::Copy => None,
                What::Rename => (bare(own) == *path).then_some((index, *depth)),
            },
            TreeRow::File {
                path: own, depth, ..
            } => (own.to_string() == *path).then_some((index, *depth)),
            TreeRow::Name { .. } => None,
        });
        let is_new = matches!(naming.what, What::File | What::Folder);
        match (naming.what, place) {
            (What::Rename, Some(_)) => {}
            (What::Rename, None) if self.panel == Files::List => {}
            (_, Some((index, depth))) => rows.insert(index + 1, TreeRow::Name { depth }),
            (_, None) if is_new && path.is_empty() && self.panel == Files::All => {
                rows.insert(0, TreeRow::Name { depth: 0 });
            }
            // What it was about is gone, or something else is shown.
            _ => self.file_actions.naming = None,
        }
    }

    /// The field for a new name in place of a row, if that is being renamed.
    pub(crate) fn name_field(
        &self,
        path: &str,
        depth: usize,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let naming = self.file_actions.naming.as_ref()?;
        let this_one = naming.what == What::Rename && naming.path == path;
        this_one.then(|| self.naming_row(naming, depth, cx))
    }

    fn naming_row(&self, naming: &Naming, depth: usize, cx: &mut Context<Self>) -> AnyElement {
        let cancel = cx.listener(|this, event: &KeyDownEvent, _, cx| {
            if event.keystroke.key == "escape" {
                cx.stop_propagation();
                this.stop_naming(cx);
            }
        });
        let folder = naming.what == What::Folder
            || naming.what == What::Rename
                && self.tree.iter().any(|row| match row {
                    TreeRow::Folder { path, .. } => bare(path) == naming.path,
                    _ => false,
                });
        let symbol = match folder {
            true => icon("folder", 14., theme::LINE_NUMBER),
            false => file_icon(&naming.input.read(cx).value()),
        };
        let problem = naming.problem.clone().map(|problem| {
            let text = div()
                .absolute()
                .top(ui(24.))
                .left(indent(depth))
                .right(ui(8.))
                .p_2()
                .rounded(px(4.))
                .bg(rgb(theme::EDITOR))
                .border_1()
                .border_color(rgb(theme::REMOVED))
                .whitespace_normal()
                .child(problem);
            deferred(text)
        });
        div()
            .relative()
            .h(ui(24.))
            .w_full()
            .pl(indent(depth) + ui(20.))
            .pr_2()
            .flex()
            .items_center()
            .gap_2()
            .bg(rgb(theme::EDITOR))
            .capture_key_down(cancel)
            .child(symbol)
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&naming.input)
                        .appearance(false)
                        .px_0()
                        .h(ui(22.)),
                ),
            )
            .children(problem)
            .into_any_element()
    }

    /// Where files can be dropped and new ones made, around the list of them.
    pub(crate) fn file_area(&self, list: impl IntoElement, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.weak_entity();
        let disk = self.shows_disk();
        let area = div()
            .id("file-area")
            .flex_1()
            .min_h_0()
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<DraggedFile>, _, cx| {
                    // The rows are asked after this and know better.
                    let over = event.bounds.contains(&event.event.position);
                    this.drag_over(over.then(SharedString::default), event, cx);
                }),
            )
            .on_drop(cx.listener(|this, dragged: &DraggedFile, window, cx| {
                this.drop_file(&dragged.path, window, cx);
            }))
            .child(list.into_any_element());
        area.context_menu(move |menu, _, _| match disk {
            true => new_items(menu, "", "", &this),
            false => menu,
        })
        .into_any_element()
    }

    /// Notes which folder something would go to.
    fn drag_over(
        &mut self,
        folder: Option<SharedString>,
        event: &DragMoveEvent<DraggedFile>,
        cx: &mut Context<Self>,
    ) {
        let path = event.drag(cx).path.clone();
        let folder = folder.filter(|folder| moved_to(&path, folder).is_some());
        if self.file_actions.drop_on == folder {
            return;
        }
        let actions = &mut self.file_actions;
        actions.drop_on.clone_from(&folder);
        actions.opening = folder.filter(|folder| !folder.is_empty()).map(|folder| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(LINGER).await;
                // Fails only if the window has closed.
                let _ = this.update(cx, |this, cx| {
                    let still = this.file_actions.drop_on.as_ref() == Some(&folder);
                    if still && cx.has_active_drag() {
                        this.unfold(&folder);
                        this.arrange();
                        cx.notify();
                    }
                });
            })
        });
        cx.notify();
    }

    fn drop_file(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.file_actions.opening = None;
        cx.notify();
        let Some(folder) = self.file_actions.drop_on.take() else {
            return;
        };
        let Some(to) = moved_to(path, &folder) else {
            return;
        };
        let name = disk::split(path).1;
        let title = match folder.as_ref() {
            "" => format!("Move {name} to the top level of the project?"),
            folder => format!("Move {name} to {folder}?"),
        };
        // A slip of the mouse would be hard to notice otherwise.
        let change = Change::Move(path.to_owned(), to);
        self.ask_first(title, Vec::new(), "Move", change, window, cx);
    }

    /// Lets a row be dragged, and dropped on the folder it stands for.
    fn draggable(
        &self,
        row: Stateful<gpui::Div>,
        path: String,
        folder: SharedString,
        cx: &mut Context<Self>,
    ) -> Stateful<gpui::Div> {
        let target = self.file_actions.drop_on.as_ref();
        let over = target.is_some_and(|target| path_is_under(&path, target));
        let over = over && cx.has_active_drag();
        let name = disk::split(&path).1.to_owned();
        row.when(over, |row| row.bg(rgb(theme::SELECTED)))
            .on_drag(DraggedFile { path }, move |_, grabbed, _, cx| {
                let name = name.clone();
                cx.new(|_| DraggedName { name, grabbed })
            })
            .on_drag_move(
                cx.listener(move |this, event: &DragMoveEvent<DraggedFile>, _, cx| {
                    if event.bounds.contains(&event.event.position) {
                        this.drag_over(Some(folder.clone()), event, cx);
                    }
                }),
            )
    }

    pub(crate) fn tree_row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        match &self.tree[index] {
            TreeRow::Name { depth } => match &self.file_actions.naming {
                Some(naming) => self.naming_row(naming, *depth, cx),
                None => div().into_any_element(),
            },
            TreeRow::Folder {
                depth,
                name,
                path,
                changed,
                open,
            } => {
                if let Some(field) = self.name_field(&bare(path), *depth, cx) {
                    return field;
                }
                let target = path.clone();
                // An open folder shows its changes itself.
                let hidden = (!open && *changed > 0).then(|| muted(changed.to_string()));
                let selector = path.clone();
                let ignored = self.panel == Files::All && self.is_ignored(path);
                let row = list_row(("tree", index), false)
                    .debug_selector(move || format!("folder-{selector}"))
                    .pl(indent(*depth))
                    .when(ignored, |row| row.text_color(rgb(theme::MUTED)))
                    .child(fold_icon(*open))
                    .child(ellipsis(name.clone()))
                    .children(hidden)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_folder(target.clone(), cx);
                    }));
                let row = match self.shows_disk() {
                    true => self.draggable(row, bare(path), path.clone(), cx),
                    false => row,
                };
                self.folder_menu(row, path, name, cx)
            }
            TreeRow::File {
                depth,
                name,
                path,
                change,
            } => {
                let full = path.to_string();
                if let Some(field) = self.name_field(&full, *depth, cx) {
                    return field;
                }
                let change = change.and_then(|index| self.files().get(index));
                let commit = change.and_then(|file| file.commit.as_ref());
                let same =
                    |file: &ChangedFile| file.path == *path && file.commit.as_ref() == commit;
                let open = self.file().is_some_and(same);
                let (target, changed) = (path.clone(), change.cloned());
                let done = change.is_some_and(|file| self.is_done(file));
                let ignored = self.panel == Files::All && self.is_ignored(&full);
                let row = list_row(("tree", index), open)
                    .debug_selector(|| "changed-file".into())
                    .pl(indent(*depth) + ui(20.))
                    .when(ignored, |row| row.text_color(rgb(theme::MUTED)))
                    .children(change.and_then(|_| self.tick(path, index, cx)))
                    .child(file_icon(name))
                    .child(ellipsis(name.clone()))
                    .children(done.then(check_mark))
                    .children(change.map(line_count))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.remember_place();
                        match changed.clone() {
                            Some(file) => this.open(file, cx),
                            None => this.open_path(&target, cx),
                        }
                    }));
                let row = match self.shows_disk() && change.is_none_or(ChangedFile::is_on_disk) {
                    true => {
                        let folder = disk::split(&full).0.to_owned();
                        self.draggable(row, full, folder.into(), cx)
                    }
                    false => row,
                };
                self.file_menu(row, path.clone(), change, cx)
            }
        }
    }

    /// Adds what can be done with a folder to a right click on it. `shown` has
    /// several names if each folder holds nothing but the next. It is about the
    /// last one then and says so.
    fn folder_menu(
        &self,
        row: Stateful<gpui::Div>,
        path: &str,
        shown: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let this = cx.weak_entity();
        let (path, folder) = (bare(path), path.to_owned());
        let full = full_path(self.repository.root(), &RepoPath::new(path.as_str()));
        let (at, name) = match shown.rsplit_once('/') {
            Some((_, last)) => (format!(" in {last}"), format!(" {last}")),
            None => Default::default(),
        };
        let disk = self.shows_disk();
        let tree = self.panel == Files::Tree;
        let left = tree && self.has_unreviewed(&folder);
        row.context_menu(move |menu, _, _| {
            let menu = match disk {
                true => new_items(menu, &folder, &at, &this).separator(),
                false => menu,
            };
            let menu = if disk {
                let target = folder.clone();
                let search = item("Search in this folder", &this, move |this, window, cx| {
                    this.search_in(target.clone(), window, cx);
                });
                let menu = menu.item(search);
                match full.clone() {
                    Some(full) => menu.item(item(
                        "Open terminal here",
                        &this,
                        move |this, window, cx| this.new_shell_in(&full, window, cx),
                    )),
                    None => menu,
                }
            } else {
                menu
            };
            let target = folder.clone();
            let menu = menu.item(item("Add to message", &this, move |this, window, cx| {
                this.mention(&target, window, cx);
            }));
            let menu = if tree {
                let target = folder.clone();
                let mark = item("Mark all as reviewed", &this, move |this, window, cx| {
                    this.mark_all(&target, window, cx);
                });
                menu.item(mark.disabled(!left))
            } else {
                menu
            };
            let menu = menu.separator();
            let menu = match disk {
                true => change_items(menu, &path, &name, false, &this).separator(),
                false => menu,
            };
            path_items(menu, path.clone(), full.clone())
        })
        .into_any_element()
    }

    /// Adds what can be done with a file to a right click on it.
    pub(crate) fn file_menu(
        &self,
        row: Stateful<gpui::Div>,
        path: RepoPath,
        change: Option<&ChangedFile>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // For one of a commit, as that cannot be edited.
        let old = change.filter(|file| file.commit.is_some()).cloned();
        let here = self.snapshot.as_ref().and_then(|s| s.file(&path));
        let ignored = || ChangedFile::unchanged(path.clone());
        let here = here.or_else(|| self.is_ignored(&path.to_string()).then(ignored));
        let on_disk = old.is_none() && here.as_ref().is_some_and(ChangedFile::is_on_disk);
        let here = here.is_some();
        let this = cx.weak_entity();
        let full = full_path(self.repository.root(), &path);
        row.context_menu(move |menu, _, _| {
            let menu = match &old {
                Some(old) => {
                    let old = old.clone();
                    menu.item(item("Open", &this, move |this, _, cx| {
                        this.remember_place();
                        this.open(old.clone(), cx);
                    }))
                }
                None => menu,
            };
            let label = match old {
                Some(_) => "Open the file on disk",
                None => "Open",
            };
            let target = path.clone();
            let open = item(label, &this, move |this, _, cx| {
                this.remember_place();
                this.open_path(&target, cx);
            });
            let menu = menu.item(open.disabled(!here));
            let path = path.to_string();
            let menu = match on_disk {
                true => {
                    let target = path.clone();
                    let mention = item("Add to message", &this, move |this, window, cx| {
                        this.mention(&target, window, cx);
                    });
                    let menu = menu.item(mention).separator();
                    let menu = new_items(menu, disk::split(&path).0, "", &this).separator();
                    change_items(menu, &path, "", true, &this)
                }
                false => menu,
            };
            path_items(menu.separator(), path, full.clone())
        })
        .into_any_element()
    }

    /// Puts a path into the message to the agent.
    fn mention(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.show_agent(cx);
        self.agent()
            .clone()
            .update(cx, |agent, cx| agent.add_to_message(path, window, cx));
    }

    fn has_unreviewed(&self, folder: &str) -> bool {
        self.files()
            .iter()
            .any(|file| file.path.as_bytes().starts_with(folder.as_bytes()) && !self.is_done(file))
    }
}

fn indent(depth: usize) -> Pixels {
    ui(12. + 14. * depth as f32)
}

/// Whether something is in a folder that ends in a slash or is empty, or is
/// that folder.
fn path_is_under(path: &str, folder: &str) -> bool {
    folder.is_empty() || disk::follow(path, &bare(folder), "").is_some()
}

/// Items that change a file or folder. `name` begins with a space, unless it is
/// clear which one is meant.
fn change_items(
    menu: PopupMenu,
    path: &str,
    name: &str,
    file: bool,
    this: &WeakEntity<VersoWindow>,
) -> PopupMenu {
    let naming = |label: String, what| {
        let path = path.to_owned();
        item(label, this, move |this, window, cx| {
            this.start_naming(what, path.clone(), window, cx);
        })
    };
    let menu = menu.item(naming(format!("Rename{name}…"), What::Rename));
    let menu = match file {
        true => menu.item(naming("Duplicate…".into(), What::Copy)),
        false => menu,
    };
    let path = path.to_owned();
    menu.item(item(
        format!("Delete{name}"),
        this,
        move |this, window, cx| {
            this.delete(path.clone(), window, cx);
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::tests::{open, settle};
    use crate::command::Command;
    use crate::window::REFRESH;
    use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext};

    fn wait(cx: &mut VisualTestContext) {
        for _ in 0..3 {
            cx.executor().advance_clock(REFRESH);
            settle(cx);
        }
    }

    /// A project with `a.txt`, `src/deep/b.txt` and `src/c.txt`, with every
    /// folder open.
    fn project<'a>(
        root: &Path,
        cx: &'a mut TestAppContext,
    ) -> (Entity<VersoWindow>, &'a mut VisualTestContext) {
        for (path, text) in [("src/deep/b.txt", "b\n"), ("src/c.txt", "c\n")] {
            disk::make_file(root, path).unwrap();
            std::fs::write(root.join(path), text).unwrap();
        }
        let (view, cx) = open(root, ["one\n", "one\n"], cx);
        view.update(cx, |view, cx| {
            view.show_files(Files::All, cx);
            for folder in ["src/", "src/deep/"] {
                view.toggle_folder(folder.into(), cx);
            }
        });
        wait(cx);
        (view, cx)
    }

    fn rows(view: &Entity<VersoWindow>, cx: &mut VisualTestContext) -> Vec<String> {
        view.read_with(cx, |view, _| {
            let rows = view.tree.iter().map(|row| match row {
                TreeRow::Folder { path, .. } => path.to_string(),
                TreeRow::File { path, .. } => path.to_string(),
                TreeRow::Name { depth } => format!("name at {depth}"),
            });
            rows.collect()
        })
    }

    fn name(
        view: &Entity<VersoWindow>,
        cx: &mut VisualTestContext,
        what: What,
        path: &str,
        name: &str,
    ) {
        view.update_in(cx, |view, window, cx| {
            view.start_naming(what, path.into(), window, cx);
        });
        settle(cx);
        cx.simulate_keystrokes("ctrl-a");
        cx.simulate_input(name);
        cx.simulate_keystrokes("enter");
        wait(cx);
    }

    fn drag(cx: &mut VisualTestContext, from: &'static str, to: Point<Pixels>) {
        let start = cx.debug_bounds(from).unwrap().center();
        let none = Modifiers::none();
        cx.simulate_mouse_down(start, MouseButton::Left, none);
        for step in [start + gpui::point(px(6.), px(0.)), to, to] {
            cx.simulate_mouse_move(step, MouseButton::Left, none);
            settle(cx);
        }
        cx.simulate_mouse_up(to, MouseButton::Left, none);
        settle(cx);
    }

    #[gpui::test]
    fn files_and_folders_are_made_and_renamed(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let (view, cx) = project(root, cx);

        view.update_in(cx, |view, window, cx| {
            view.start_naming(What::File, "src/".into(), window, cx);
        });
        settle(cx);
        assert_eq!(rows(&view, cx)[..2], ["src/", "name at 1"]);
        // A name that is taken is refused, and can be corrected.
        cx.simulate_input("c.txt");
        cx.simulate_keystrokes("enter");
        wait(cx);
        view.read_with(cx, |view, _| {
            let naming = view.file_actions.naming.as_ref().unwrap();
            assert_eq!(naming.problem.as_deref(), Some("c.txt exists already."));
        });
        cx.simulate_keystrokes("ctrl-a");
        cx.simulate_input("new/d.txt");
        cx.simulate_keystrokes("enter");
        wait(cx);
        assert!(root.join("src/new/d.txt").exists());
        view.read_with(cx, |view, _| {
            assert_eq!(view.file().unwrap().path.to_string(), "src/new/d.txt");
            assert!(view.file_actions.naming.is_none());
        });

        // Escape makes nothing.
        view.update_in(cx, |view, window, cx| {
            view.start_naming(What::Folder, String::new(), window, cx);
        });
        settle(cx);
        cx.simulate_input("never");
        cx.simulate_keystrokes("escape");
        wait(cx);
        assert!(!root.join("never").exists());

        // A folder without files stays visible.
        name(&view, cx, What::Folder, "", "empty");
        assert_eq!(rows(&view, cx)[0], "empty/");
        name(&view, cx, What::Rename, "empty", "hollow");
        assert!(rows(&view, cx).contains(&"hollow/".into()));
        name(&view, cx, What::Copy, "src/c.txt", "e.txt");
        assert_eq!(std::fs::read(root.join("src/e.txt")).unwrap(), b"c\n");
    }

    #[gpui::test]
    fn what_is_open_follows_a_renamed_folder(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let (view, cx) = project(root, cx);
        let path = |path: &str| root.canonicalize().unwrap().join(path);
        view.update_in(cx, |view, window, cx| {
            view.open_path(&RepoPath::new("src/deep/b.txt"), cx);
            let file = path("src/deep/b.txt");
            view.toggle_breakpoint(file, 0, window, cx);
        });
        wait(cx);
        // An edit that was never saved.
        cx.simulate_input("typed ");
        settle(cx);
        name(&view, cx, What::Rename, "src", "source");
        assert!(root.join("source/deep/b.txt").exists() && !root.join("src").exists());
        view.read_with(cx, |view, _| {
            let tab = &view.tabs[view.current];
            assert_eq!(tab.file.path.to_string(), "source/deep/b.txt");
            assert!(tab.code.is_unsaved() && tab.code.conflict.is_none());
            let marks = view.breakpoints.marks();
            assert_eq!(marks.in_file(&path("source/deep/b.txt")).count(), 1);
        });
        // The folders in it are still open.
        assert_eq!(rows(&view, cx)[2], "source/deep/b.txt");
        view.update_in(cx, |view, window, cx| view.run(Command::Save, window, cx));
        wait(cx);
        let saved = std::fs::read_to_string(root.join("source/deep/b.txt"));
        assert_eq!(saved.unwrap(), "typed b\n");
    }

    #[gpui::test]
    fn files_are_moved_by_dragging(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let (_view, cx) = project(root, cx);
        let deep = cx.debug_bounds("folder-src/deep/").unwrap().center();
        let below =
            cx.debug_bounds("folder-src/").unwrap().center() + gpui::point(px(0.), px(400.));

        // Into itself or where it is already, nothing is asked.
        drag(cx, "folder-src/", deep);
        drag(cx, "folder-src/", below);
        assert!(!cx.has_pending_prompt());

        drag(cx, "folder-src/deep/", below);
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        wait(cx);
        assert!(root.join("src/deep").exists());
        drag(cx, "folder-src/deep/", below);
        cx.simulate_prompt_answer("Move");
        wait(cx);
        assert!(root.join("deep/b.txt").exists() && !root.join("src/deep").exists());

        let deep = cx.debug_bounds("folder-deep/").unwrap().center();
        drag(cx, "folder-src/", deep);
        cx.simulate_prompt_answer("Move");
        wait(cx);
        assert!(root.join("deep/src/c.txt").exists());
    }

    #[gpui::test]
    fn deleting_asks_only_if_edits_would_be_lost(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let (view, cx) = project(root, cx);
        let delete = |cx: &mut VisualTestContext, path: &str| {
            view.update_in(cx, |view, window, cx| view.delete(path.into(), window, cx));
            wait(cx);
        };
        view.update(cx, |view, cx| {
            view.open_path(&RepoPath::new("src/c.txt"), cx);
        });
        wait(cx);
        delete(cx, "src/deep");
        assert!(!cx.has_pending_prompt() && !root.join("src/deep").exists());

        cx.simulate_input("typed ");
        settle(cx);
        delete(cx, "src");
        assert!(cx.has_pending_prompt() && root.join("src").exists());
        cx.simulate_prompt_answer("Delete");
        wait(cx);
        assert!(!root.join("src").exists());
        let open = |view: &VersoWindow| view.tabs.iter().any(|t| is_inside(&t.file.path, "src"));
        view.read_with(cx, |view, _| assert!(!open(view)));
    }

    #[gpui::test]
    fn a_folder_can_be_marked_as_reviewed(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let (view, cx) = project(root, cx);
        for path in ["a.txt", "src/c.txt"] {
            std::fs::write(root.join(path), "new text\n").unwrap();
        }
        view.update(cx, |view, cx| view.show_files(Files::Tree, cx));
        wait(cx);
        view.update_in(cx, |view, window, cx| {
            assert!(view.has_unreviewed("src/"));
            view.mark_all("src/", window, cx);
            assert!(!view.has_unreviewed("src/"));
            assert_eq!(view.progress(), Some((1, 2)));
        });
    }

    #[test]
    fn some_folders_are_no_target() {
        assert_eq!(moved_to("a/b", ""), Some("b".into()));
        assert_eq!(moved_to("a/b", "c/d/"), Some("c/d/b".into()));
        assert_eq!(moved_to("a/b", "a/"), None);
        assert_eq!(moved_to("a/b", "a/b/"), None);
        assert_eq!(moved_to("a/b", "a/b/c/"), None);
        assert_eq!(moved_to("a/b", "a/bc/"), Some("a/bc/b".into()));
    }
}
