//! The window: its state, its frame and the panels around the code.

use crate::code::{CodePane, Pane};
use crate::command::{Command, Group, Run};
use crate::find::Find;
use crate::palette::{Palette, PaletteEvent};
use crate::project::{Base, ChangedFile, Snapshot};
use crate::settings::{self, ThemeChoice};
use crate::settings_page::SettingsPage;
use crate::tabs::{FileTab, full_path};
use crate::theme::{self, rgb, ui};
use crate::tree::TreeRow;
use gpui::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, ElementId, Entity, FocusHandle,
    FontWeight, IntoElement, Menu, MenuItem, ParentElement, PathPromptOptions, PromptLevel, Render,
    SharedString, Stateful, Styled, Subscription, Task, Window, deferred, div, prelude::*, px, svg,
    uniform_list,
};
use gpui_component::GlobalState;
use gpui_component::menu::{AppMenuBar, ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_component::tooltip::Tooltip;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use verso_core::RepoPath;
use verso_git::Repository;

/// How often the repository is checked for changes made elsewhere.
const REFRESH: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Code,
    Status,
    Settings,
}

/// How the panel on the left shows files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Files {
    /// Changed files in a flat list.
    List,
    /// Changed files in their folders.
    Tree,
    /// Every file in the repository, in folders.
    All,
}

/// Which halves of the window are visible.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    Code,
    Both,
    Agent,
}

/// Where the old code appears.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Below,
    InPlace,
    Unfolded,
}

pub struct VersoWindow {
    pub(crate) repository: Arc<Repository>,
    pub(crate) snapshot: Option<Snapshot>,
    problem: Option<SharedString>,
    preferred_base: Option<Base>,
    pub(crate) tabs: Vec<FileTab>,
    pub(crate) current: usize,
    /// The number given to the last tab.
    pub(crate) last_id: usize,
    /// Stands in while no file is open.
    pub(crate) no_code: CodePane,
    pub(crate) find: Option<Find>,
    /// The pane in which the mouse is selecting text.
    pub(crate) drag: Option<Pane>,
    pub(crate) code_focus: FocusHandle,
    /// Whether the code should have the focus when it is drawn next.
    pub(crate) wants_focus: bool,
    panel: Files,
    /// How changes were last shown: as a list or a tree.
    changes_panel: Files,
    sidebar: bool,
    menu_bar: Entity<AppMenuBar>,
    /// Which commands can run and which are on, as the menus show them.
    menu_state: Vec<(bool, bool)>,
    palette: Option<(Entity<Palette>, Subscription)>,
    settings: Option<Entity<SettingsPage>>,
    /// The settings that decide the colours in the open document.
    colors: (ThemeChoice, Vec<(usize, u32)>),
    /// Folders the reader closed among the changes, where they start open.
    closed: HashSet<SharedString>,
    /// Folders the reader opened among all files, where they start closed.
    opened: HashSet<SharedString>,
    tree: Rc<Vec<TreeRow>>,
    pub(crate) tab: Tab,
    layout: Layout,
    focus: FocusHandle,
    watching: Task<()>,
}

impl VersoWindow {
    pub fn new(repository: Repository, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let mut this = Self {
            repository: Arc::new(repository),
            snapshot: None,
            problem: None,
            preferred_base: None,
            tabs: Vec::new(),
            current: 0,
            last_id: 0,
            no_code: CodePane::default(),
            find: None,
            drag: None,
            code_focus: cx.focus_handle(),
            wants_focus: false,
            panel: Files::List,
            changes_panel: Files::List,
            sidebar: true,
            menu_bar: AppMenuBar::new(cx),
            menu_state: Vec::new(),
            palette: None,
            settings: None,
            colors: (ThemeChoice::Dark, Vec::new()),
            closed: HashSet::new(),
            opened: HashSet::new(),
            tree: Rc::default(),
            tab: Tab::Code,
            layout: Layout::Code,
            focus,
            watching: Task::ready(()),
        };
        Self::guard_closing(window, cx);
        cx.observe_self(Self::update_menus).detach();
        settings::observe(cx, window, |this, _, cx| this.use_settings(cx));
        cx.observe_window_appearance(window, |this, _, cx| {
            settings::apply(cx);
            this.refresh_all(cx);
        })
        .detach();
        this.use_settings(cx);
        this.watch(cx);
        this
    }

    fn use_settings(&mut self, cx: &mut Context<Self>) {
        let settings = settings::get(cx).clone();
        let panes = self.tabs.iter_mut().map(|tab| &mut tab.code);
        for pane in panes.chain([&mut self.no_code]) {
            if pane.mode() != settings.old_code {
                pane.set_mode(settings.old_code);
            }
        }
        if self.changes_panel != settings.changes {
            self.changes_panel = settings.changes;
            if self.panel != Files::All {
                self.panel = settings.changes;
            }
            self.arrange();
        }
        let colors = (settings.theme, settings.colors);
        if self.colors != colors {
            self.colors = colors;
            self.refresh_all(cx);
        }
        cx.notify();
    }

    /// Reads the repository now and then regularly.
    pub(crate) fn watch(&mut self, cx: &mut Context<Self>) {
        let repository = self.repository.clone();
        let base = self.preferred_base;
        self.watching = cx.spawn(async move |this, cx| {
            loop {
                let repository = repository.clone();
                let read = cx
                    .background_executor()
                    .spawn(async move { Snapshot::read(&repository, base) })
                    .await;
                let updated = this.update(cx, |this, cx| {
                    settings::reload(cx);
                    match read {
                        Ok(snapshot) => this.show(snapshot, cx),
                        Err(error) => {
                            this.problem = Some(error.to_string().into());
                            cx.notify();
                        }
                    }
                });
                if updated.is_err() {
                    return;
                }
                cx.background_executor().timer(REFRESH).await;
            }
        });
    }

    fn show(&mut self, snapshot: Snapshot, cx: &mut Context<Self>) {
        if self.problem.is_none() && self.snapshot.as_ref() == Some(&snapshot) {
            return;
        }
        self.problem = None;
        let first = self.snapshot.is_none();
        if first && snapshot.files.is_empty() {
            self.panel = Files::All;
        }
        // Files that match the commit change with it, for example when another
        // branch is checked out.
        let moved = self.snapshot.as_ref().map(|s| &s.head) != Some(&snapshot.head);
        let start = snapshot.files.first().filter(|_| first).cloned();
        self.snapshot = Some(snapshot);
        self.arrange();
        self.update_tabs(moved, cx);
        if let Some(file) = start {
            self.open(file, cx);
        }
        cx.notify();
    }

    pub fn open_path(&mut self, path: &RepoPath, cx: &mut Context<Self>) {
        let file = self.snapshot.as_ref().and_then(|s| s.file(path));
        if let Some(file) = file {
            self.open(file, cx);
        }
    }

    pub fn show_files(&mut self, panel: Files, cx: &mut Context<Self>) {
        self.panel = panel;
        self.sidebar = true;
        self.arrange();
        cx.notify();
    }

    pub fn toggle_folder(&mut self, path: SharedString, cx: &mut Context<Self>) {
        let toggled = match self.panel {
            Files::All => &mut self.opened,
            Files::List | Files::Tree => &mut self.closed,
        };
        if !toggled.remove(&path) {
            toggled.insert(path);
        }
        self.arrange();
        cx.notify();
    }

    /// Works out which lines of the tree are visible.
    fn arrange(&mut self) {
        let rows = match (&self.snapshot, self.panel) {
            (Some(snapshot), Files::Tree) => snapshot
                .changed_tree
                .rows(&|folder| !self.closed.contains(folder)),
            (Some(snapshot), Files::All) => snapshot
                .full_tree
                .rows(&|folder| self.opened.contains(folder)),
            (None, _) | (_, Files::List) => Vec::new(),
        };
        self.tree = Rc::new(rows);
    }

    pub fn set_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        cx.notify();
    }

    pub fn set_layout(&mut self, layout: Layout, cx: &mut Context<Self>) {
        self.layout = layout;
        cx.notify();
    }

    pub fn set_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        self.code_mut().set_mode(mode);
        cx.notify();
    }

    pub fn toggle_old_code(&mut self, cx: &mut Context<Self>) {
        self.code_mut().toggle_old_code();
        cx.notify();
    }

    pub fn move_change(&mut self, forward: bool, cx: &mut Context<Self>) {
        self.tab = Tab::Code;
        self.code_mut().move_change(forward);
        cx.notify();
    }

    fn set_base(&mut self, base: Base, cx: &mut Context<Self>) {
        self.preferred_base = Some(base);
        self.watch(cx);
    }

    /// Whether the text of a file is on screen.
    fn reads_code(&self) -> bool {
        self.tab == Tab::Code && self.code().document().is_some()
    }

    /// Whether a command would do anything now.
    pub fn can_run(&self, command: Command, cx: &App) -> bool {
        match command {
            Command::NextChange | Command::PreviousChange => self.code().has_changes(),
            Command::ToggleOldCode
            | Command::OldCodeBelow
            | Command::OldCodeInPlace
            | Command::OldCodeUnfolded => self.code().can_compare(),
            Command::CopyPath | Command::CopyFullPath => self.file().is_some(),
            Command::Save => self.code().is_unsaved(),
            Command::SaveAll => !self.unsaved().is_empty(),
            Command::Undo | Command::Redo => {
                self.reads_code() && {
                    let buffer = self.code().document().map(|d| &d.after.buffer);
                    buffer.is_some_and(|buffer| match command {
                        Command::Undo => buffer.can_undo(),
                        _ => buffer.can_redo(),
                    })
                }
            }
            Command::Cut | Command::Paste => self.reads_code() && self.code().can_edit(),
            Command::Copy
            | Command::Find
            | Command::SelectAll
            | Command::SelectLine
            | Command::SelectWord => self.reads_code(),
            Command::Replace => self.reads_code() && self.code().can_edit(),
            Command::FindNext | Command::FindPrevious => !self.code().matches.is_empty(),
            Command::NextTab | Command::PreviousTab => self.tabs.len() > 1,
            Command::GoToFile | Command::CompareWithLastCommit => self.snapshot.is_some(),
            Command::CompareWithMain => self.snapshot.as_ref().is_some_and(|s| s.main.is_some()),
            Command::CloseTab => match self.tab {
                Tab::Code => !self.tabs.is_empty(),
                Tab::Status => false,
                Tab::Settings => true,
            },
            Command::OpenSettingsFile => settings::path(cx).is_some(),
            Command::OpenFolder
            | Command::OpenSettings
            | Command::Quit
            | Command::SearchCommands
            | Command::ShowFiles
            | Command::ShowChanges
            | Command::ToggleSidebar
            | Command::ChangesAsList
            | Command::ChangesAsTree
            | Command::ShowGitStatus
            | Command::LayoutCode
            | Command::LayoutBoth
            | Command::LayoutAgent => true,
        }
    }

    /// Whether a command chooses what is already chosen.
    fn is_on(&self, command: Command) -> bool {
        let base = self.snapshot.as_ref().map(|s| s.base);
        match command {
            Command::LayoutCode => self.layout == Layout::Code,
            Command::LayoutBoth => self.layout == Layout::Both,
            Command::LayoutAgent => self.layout == Layout::Agent,
            Command::ChangesAsList => self.changes_panel == Files::List,
            Command::ChangesAsTree => self.changes_panel == Files::Tree,
            Command::OldCodeBelow => self.code().mode() == Mode::Below,
            Command::OldCodeInPlace => self.code().mode() == Mode::InPlace,
            Command::OldCodeUnfolded => self.code().mode() == Mode::Unfolded,
            Command::CompareWithLastCommit => base == Some(Base::LastCommit),
            Command::CompareWithMain => base == Some(Base::MainBranch),
            _ => false,
        }
    }

    pub fn run(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_run(command, cx) {
            return;
        }
        match command {
            Command::OpenFolder => self.choose_folder(window, cx),
            Command::Quit => {
                let unsaved = self.unsaved();
                self.after_saving(unsaved, window, cx, |_, _, cx| cx.quit());
            }
            Command::Save => self.save_current(window, cx),
            Command::SaveAll => {
                let unsaved = self.unsaved();
                self.save(&unsaved, window, cx);
            }
            Command::Undo
            | Command::Redo
            | Command::Cut
            | Command::Copy
            | Command::Paste
            | Command::SelectAll
            | Command::SelectLine
            | Command::SelectWord => self.run_on_text(command, window, cx),
            Command::Find => self.open_find(false, window, cx),
            Command::Replace => self.open_find(true, window, cx),
            Command::FindNext => self.find_next(true, window, cx),
            Command::FindPrevious => self.find_next(false, window, cx),
            Command::NextTab => self.turn_tab(1, cx),
            Command::PreviousTab => self.turn_tab(self.tabs.len() - 1, cx),
            Command::CloseTab if self.tab == Tab::Code => {
                self.close_tab(self.current, window, cx);
            }
            Command::OpenSettings => {
                self.settings
                    .get_or_insert_with(|| cx.new(|cx| SettingsPage::new(window, cx)));
                self.set_tab(Tab::Settings, cx);
            }
            Command::OpenSettingsFile => self.open_settings_file(window, cx),
            Command::CloseTab => {
                self.settings = None;
                self.focus_code();
                self.set_tab(Tab::Code, cx);
            }
            Command::CopyPath => self.copy_path(false, cx),
            Command::CopyFullPath => self.copy_path(true, cx),
            Command::SearchCommands => self.open_palette(true, window, cx),
            Command::GoToFile => self.open_palette(false, window, cx),
            Command::ShowFiles => self.show_files(Files::All, cx),
            Command::ShowChanges => self.show_files(self.changes_panel, cx),
            Command::ToggleSidebar => {
                self.sidebar = !self.sidebar;
                cx.notify();
            }
            Command::ChangesAsList => {
                settings::set(None, "changes", Some("list".into()), cx);
                self.show_files(Files::List, cx);
            }
            Command::ChangesAsTree => {
                settings::set(None, "changes", Some("tree".into()), cx);
                self.show_files(Files::Tree, cx);
            }
            Command::ShowGitStatus => self.set_tab(Tab::Status, cx),
            Command::LayoutCode => self.set_layout(Layout::Code, cx),
            Command::LayoutBoth => self.set_layout(Layout::Both, cx),
            Command::LayoutAgent => self.set_layout(Layout::Agent, cx),
            Command::ToggleOldCode => self.toggle_old_code(cx),
            Command::OldCodeBelow => settings::set(None, "old-code", Some("below".into()), cx),
            Command::OldCodeInPlace => settings::set(None, "old-code", Some("in-place".into()), cx),
            Command::OldCodeUnfolded => {
                settings::set(None, "old-code", Some("unfolded".into()), cx)
            }
            Command::CompareWithLastCommit => self.set_base(Base::LastCommit, cx),
            Command::CompareWithMain => self.set_base(Base::MainBranch, cx),
            Command::NextChange => self.move_change(true, cx),
            Command::PreviousChange => self.move_change(false, cx),
        }
    }

    fn turn_tab(&mut self, by: usize, cx: &mut Context<Self>) {
        self.current = (self.current + by) % self.tabs.len();
        self.tab = Tab::Code;
        self.focus_code();
        self.search_again(cx);
        cx.notify();
    }

    /// Rebuilds the menus if a command became available, unavailable, on or off.
    fn update_menus(&mut self, cx: &mut Context<Self>) {
        let state = Command::ALL
            .iter()
            .map(|&c| (self.can_run(c, cx), self.is_on(c)));
        let state: Vec<_> = state.collect();
        if state == self.menu_state {
            return;
        }
        let menus = || {
            [
                Group::File,
                Group::Edit,
                Group::Selection,
                Group::View,
                Group::Go,
            ]
            .map(|group| {
                let commands = Command::ALL.iter().zip(&state);
                let items = commands.filter(|(command, _)| command.group() == group);
                let items = items.flat_map(|(&command, &(available, on))| {
                    let item = MenuItem::action(command.name(), Run(command))
                        .disabled(!available)
                        .checked(on);
                    let divider = command.starts_section().then(MenuItem::separator);
                    divider.into_iter().chain([item])
                });
                Menu::new(format!("{group:?}")).items(items)
            })
        };
        cx.set_menus(menus());
        let owned = menus().map(Menu::owned).into();
        GlobalState::global_mut(cx).set_app_menus(owned);
        self.menu_bar.update(cx, |bar, cx| bar.reload(cx));
        self.menu_state = state;
    }

    fn open_palette(&mut self, commands: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((palette, _)) = &self.palette {
            palette.update(cx, |palette, cx| palette.start(commands, window, cx));
            return;
        }
        let available = Command::ALL.iter().copied();
        let available = available
            .filter(|&command| self.can_run(command, cx))
            .collect();
        let files = self.snapshot.as_ref().map(|s| s.full_tree.clone());
        let palette = cx.new(|cx| Palette::new(commands, available, files, window, cx));
        let events = cx.subscribe_in(&palette, window, |this, _, event, window, cx| {
            this.palette = None;
            this.focus.focus(window, cx);
            this.focus_code();
            match event {
                PaletteEvent::Run(command) => this.run(*command, window, cx),
                PaletteEvent::Open(path) => this.open_path(path, cx),
                PaletteEvent::Close => {}
            }
            cx.notify();
        });
        self.palette = Some((palette, events));
        self.wants_focus = false;
        cx.notify();
    }

    fn open_settings_file(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = settings::path(cx) else {
            return;
        };
        let directory = path.parent().unwrap_or(&path).to_owned();
        let created = std::fs::create_dir_all(directory).and_then(|()| {
            let mut options = std::fs::File::options();
            options.append(true).create(true).open(&path)
        });
        match created {
            Ok(_) => cx.open_with_system(&path),
            Err(error) => warn(
                "The settings file could not be created",
                &error.to_string(),
                window,
                cx,
            ),
        }
    }

    fn copy_path(&self, full: bool, cx: &mut Context<Self>) {
        let Some(file) = self.file() else {
            return;
        };
        let text = match file.path.to_path() {
            Some(path) if full => self.repository.root().join(path).display().to_string(),
            _ => file.path.to_string(),
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    fn choose_folder(&self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let repository = match chosen.await {
                Ok(Ok(Some(paths))) => {
                    let discover = move || Some(Repository::discover(paths.first()?));
                    let found = cx.background_executor().spawn(async move { discover() });
                    match found.await {
                        Some(found) => found.map_err(|error| error.to_string()),
                        None => return,
                    }
                }
                Ok(Err(error)) => Err(error.to_string()),
                // Nothing was chosen.
                Ok(Ok(None)) | Err(_) => return,
            };
            // Fails only if the window has closed.
            let _ = this.update_in(cx, |this, window, cx| match repository {
                Ok(repository) => {
                    let unsaved = this.unsaved();
                    this.after_saving(unsaved, window, cx, |this, window, cx| {
                        this.switch_to(repository, window, cx);
                    });
                }
                Err(error) => {
                    warn("This folder could not be opened", &error, window, cx);
                }
            });
        })
        .detach();
    }

    /// Shows another repository in this window.
    fn switch_to(&mut self, repository: Repository, window: &mut Window, cx: &mut Context<Self>) {
        window.set_window_title(&title(&repository));
        self.repository = Arc::new(repository);
        self.snapshot = None;
        self.problem = None;
        self.preferred_base = None;
        self.tabs.clear();
        self.current = 0;
        self.find = None;
        self.panel = self.changes_panel;
        self.closed.clear();
        self.opened.clear();
        self.tab = Tab::Code;
        self.arrange();
        self.watch(cx);
        cx.notify();
    }

    pub(crate) fn files(&self) -> &[ChangedFile] {
        self.snapshot.as_ref().map_or(&[], |s| &s.files)
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let button = |label, command, cx: &mut Context<Self>| {
            command_button(label, command, self.is_on(command), cx)
        };
        let menus = div().flex_1().min_w_0().h_full();
        div()
            .h(ui(36.))
            .flex_none()
            .flex()
            .items_center()
            .px_2()
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            // macOS has its own menu bar at the top of the screen.
            .child(if cfg!(target_os = "macos") {
                menus
            } else {
                menus.child(self.menu_bar.clone())
            })
            .child(
                segments()
                    .child(button("Code", Command::LayoutCode, cx))
                    .child(button("Both", Command::LayoutBoth, cx))
                    .child(button("Agent", Command::LayoutAgent, cx)),
            )
    }

    /// The strip of icons that chooses what the panel beside it shows.
    fn icon_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let all = self.panel == Files::All;
        let icon = |path: &'static str, command: Command, on: bool, cx: &mut Context<Self>| {
            let on = on && self.sidebar;
            let colour = if on { theme::TEXT } else { theme::LINE_NUMBER };
            let edge = if on { theme::TEXT } else { theme::PANEL };
            let button = div()
                .id(path)
                .h(ui(44.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .border_l_2()
                .border_color(rgb(edge))
                .hover(|style| style.bg(rgb(theme::HOVERED)))
                .child(svg().path(path).size(ui(22.)).text_color(rgb(colour)));
            // Choosing what is already shown puts it away.
            let action = if on { Command::ToggleSidebar } else { command };
            hint(button, command)
                .on_click(cx.listener(move |this, _, window, cx| this.run(action, window, cx)))
        };
        div()
            .w(ui(44.))
            .flex_none()
            .h_full()
            .bg(rgb(theme::PANEL))
            .border_r_1()
            .border_color(rgb(theme::BORDER))
            .child(icon("icons/files.svg", Command::ShowFiles, all, cx))
            .child(icon("icons/git-branch.svg", Command::ShowChanges, !all, cx))
    }

    fn file_row(
        &self,
        index: usize,
        names: &HashMap<String, usize>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let file = &self.files()[index];
        let open = self.file().is_some_and(|f| f.path == file.path);
        let (name, directory) = file.name_and_directory();
        let ambiguous = names[&name] > 1 && !directory.is_empty();
        let target = file.clone();
        let row = list_row(("file", index), open)
            .child(file_icon(&name))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .gap_2()
                    .child(div().flex_none().child(name))
                    .children(ambiguous.then(|| {
                        // The end of the path is what tells files apart.
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis_start()
                            .text_color(rgb(theme::MUTED))
                            .child(directory)
                    })),
            )
            .child(line_count(file))
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                this.open(target.clone(), cx);
                if event.click_count() > 1 {
                    this.keep_tab();
                }
            }));
        self.file_menu(row, file.path.clone(), cx)
    }

    /// Adds what can be done with a file to a right click on it.
    fn file_menu(
        &self,
        row: Stateful<gpui::Div>,
        path: RepoPath,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let this = cx.weak_entity();
        let full = full_path(self.repository.root(), &path);
        row.context_menu(move |menu, _, _| {
            let (this, target) = (this.clone(), path.clone());
            let open = PopupMenuItem::new("Open").on_click(move |_, _, cx| {
                // Fails only if the window has closed.
                let _ = this.update(cx, |this, cx| {
                    this.open_path(&target, cx);
                    this.keep_tab();
                });
            });
            let menu = menu.item(open).separator();
            path_items(menu, path.to_string(), full.clone())
        })
        .into_any_element()
    }

    fn tree_row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let indent = |depth: usize| ui(12. + 14. * depth as f32);
        match &self.tree[index] {
            TreeRow::Folder {
                depth,
                name,
                path,
                changed,
                open,
            } => {
                let target = path.clone();
                let arrow = if *open { "▾" } else { "▸" };
                // An open folder shows its changes itself.
                let hidden = (!open && *changed > 0).then(|| muted(changed.to_string()));
                list_row(("tree", index), false)
                    .pl(indent(*depth))
                    .child(muted(arrow).w(ui(10.)))
                    .child(ellipsis(name.clone()))
                    .children(hidden)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_folder(target.clone(), cx);
                    }))
                    .into_any_element()
            }
            TreeRow::File {
                depth,
                name,
                path,
                change,
            } => {
                let open = self.file().is_some_and(|file| file.path == *path);
                let target = path.clone();
                let change = change.and_then(|index| self.files().get(index));
                let row = list_row(("tree", index), open)
                    .pl(indent(*depth) + ui(18.))
                    .child(file_icon(name))
                    .child(ellipsis(name.clone()))
                    .children(change.map(line_count))
                    .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                        this.open_path(&target, cx);
                        if event.click_count() > 1 {
                            this.keep_tab();
                        }
                    }));
                self.file_menu(row, path.clone(), cx)
            }
        }
    }

    fn panel_header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let title = match self.panel {
            Files::All => "Files",
            Files::List | Files::Tree => "Changes",
        };
        let button = |label, command, cx: &mut Context<Self>| {
            command_button(label, command, self.is_on(command), cx)
        };
        let views = (self.panel != Files::All).then(|| {
            segments()
                .child(button("List", Command::ChangesAsList, cx))
                .child(button("Tree", Command::ChangesAsTree, cx))
        });
        div()
            .h(ui(34.))
            .flex_none()
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .bg(rgb(theme::CHROME))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(muted(format!("{} changed", self.files().len())).flex_1())
            .children(views)
    }

    fn changes_panel(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let list = self.panel == Files::List;
        let rows = if list {
            self.files().len()
        } else {
            self.tree.len()
        };
        let mut names = HashMap::new();
        for file in self.files() {
            *names.entry(file.name_and_directory().0).or_insert(0) += 1;
        }
        div()
            .w(ui(280.))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(rgb(theme::PANEL))
            .border_r_1()
            .border_color(rgb(theme::BORDER))
            .child(self.panel_header(cx))
            .child(
                uniform_list(
                    // Each view keeps its own place.
                    ("files", self.panel as usize),
                    rows,
                    cx.processor(move |this, range: Range<usize>, _, cx| {
                        range
                            .map(|index| match list {
                                true => this.file_row(index, &names, cx),
                                false => this.tree_row(index, cx),
                            })
                            .collect()
                    }),
                )
                .flex_1()
                .min_h_0()
                .py_1(),
            )
            .children(self.code().change_list(cx))
    }

    fn tab_strip(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut tabs = Vec::new();
        for (index, open) in self.tabs.iter().enumerate() {
            let on = self.tab == Tab::Code && self.current == index;
            let id = ElementId::NamedInteger("file".into(), index as u64);
            let mark = if open.code.is_unsaved() {
                "\u{25cf}"
            } else {
                "\u{d7}"
            };
            let close = cx.listener(move |this: &mut Self, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.close_tab(index, window, cx);
            });
            let name = open.file.name_and_directory().0;
            let icon = file_icon(&name).mr(ui(6.));
            let tab = tab(id, name.into(), Some(icon), on)
                .when(!open.kept, |tab| tab.italic())
                .child(close_button(mark).on_click(close))
                .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                    this.current = index;
                    if event.click_count() > 1 {
                        this.keep_tab();
                    }
                    this.focus_code();
                    this.search_again(cx);
                    this.set_tab(Tab::Code, cx);
                }));
            tabs.push(self.tab_menu(tab, index, cx));
        }
        let status = tab(
            "status".into(),
            "Git status".into(),
            None,
            self.tab == Tab::Status,
        )
        .on_click(cx.listener(|this, _, _, cx| this.set_tab(Tab::Status, cx)));
        tabs.push(status.into_any_element());
        if self.settings.is_some() {
            let close = cx.listener(|this: &mut Self, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.tab = Tab::Settings;
                this.run(Command::CloseTab, window, cx);
            });
            let settings = tab(
                "settings".into(),
                "Settings".into(),
                None,
                self.tab == Tab::Settings,
            )
            .child(close_button("\u{d7}").on_click(close))
            .on_click(cx.listener(|this, _, _, cx| this.set_tab(Tab::Settings, cx)));
            tabs.push(settings.into_any_element());
        }
        div()
            .id("tabs")
            .h(ui(32.))
            .flex_none()
            .flex()
            .overflow_x_scroll()
            .bg(rgb(theme::PANEL))
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .children(tabs)
    }

    fn tab_menu(
        &self,
        tab: Stateful<gpui::Div>,
        index: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let this = cx.weak_entity();
        let path = self.tabs[index].file.path.clone();
        let full = full_path(self.repository.root(), &path);
        let others = self.tabs.len() > 1;
        tab.context_menu(move |menu, _, _| {
            let close = |label, others: bool| {
                let (this, path) = (this.clone(), path.clone());
                PopupMenuItem::new(label).on_click(move |_, window, cx| {
                    // Fails only if the window has closed.
                    let _ = this.update(cx, |this, cx| {
                        this.close_tabs(|file| (file.path == path) != others, window, cx);
                    });
                })
            };
            let menu = menu
                .item(close("Close", false))
                .item(close("Close others", true).disabled(!others))
                .separator();
            path_items(menu, path.to_string(), full.clone())
        })
        .into_any_element()
    }

    fn main_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if let (Tab::Settings, Some(settings)) = (self.tab, &self.settings) {
            return settings.clone().into_any_element();
        }
        if let Some(problem) = &self.problem {
            return notice(problem.clone()).into_any_element();
        }
        match (&self.snapshot, self.tab) {
            (None, _) => notice("Reading the repository").into_any_element(),
            (Some(snapshot), tab)
                if snapshot.files.is_empty() && (tab == Tab::Status || self.tabs.is_empty()) =>
            {
                notice("Nothing has changed").into_any_element()
            }
            (_, Tab::Status) => self.status_table(cx).into_any_element(),
            _ if self.tabs.is_empty() => notice("No file is open").into_any_element(),
            (_, Tab::Code | Tab::Settings) => {
                if std::mem::take(&mut self.wants_focus) {
                    self.code_focus.focus(window, cx);
                }
                let find = self.find_bar(cx);
                self.code().render(&self.code_focus, find, window, cx)
            }
        }
    }

    fn status_bar(&self) -> impl IntoElement {
        let path = self.file().map(|file| file.path.to_string());
        div()
            .h(ui(24.))
            .flex_none()
            .flex()
            .items_center()
            .px_3()
            .border_t_1()
            .border_color(rgb(theme::BORDER))
            .text_size(ui(12.))
            .text_color(rgb(theme::MUTED))
            .gap_3()
            .children(self.snapshot.as_ref().map(|snapshot| {
                let branch = snapshot.branch.clone().unwrap_or("Detached HEAD".into());
                let base = match (snapshot.base, snapshot.main) {
                    (Base::MainBranch, Some(main)) => main,
                    _ => "last commit",
                };
                format!("{branch}, compared with {base}")
            }))
            .child(div().flex_1())
            .child(path.unwrap_or_default())
    }
}

impl Render for VersoWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        theme::set_component_scale(window);
        let code = self.layout != Layout::Agent;
        let agent = self.layout != Layout::Code;
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(rgb(theme::CHROME))
            .text_color(rgb(theme::TEXT))
            .font_family(theme::ui_font())
            .text_size(ui(13.))
            .line_height(ui(18.))
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, Run(command): &Run, window, cx| {
                this.run(*command, window, cx);
            }))
            .child(self.toolbar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .when(code, |row| {
                        let panel = self.sidebar.then(|| self.changes_panel(cx));
                        row.child(self.icon_bar(cx)).children(panel).child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .flex()
                                .flex_col()
                                .bg(rgb(theme::EDITOR))
                                .child(self.tab_strip(cx))
                                .child(self.main_pane(window, cx)),
                        )
                    })
                    .when(agent, |row| {
                        row.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .flex()
                                .bg(rgb(theme::EDITOR))
                                .border_l_1()
                                .border_color(rgb(theme::BORDER))
                                .child(notice("No agent is connected yet")),
                        )
                    }),
            )
            .child(self.status_bar())
            .children(self.palette.as_ref().map(|(palette, _)| {
                let place = div()
                    .absolute()
                    .top(ui(44.))
                    .left_0()
                    .w_full()
                    .flex()
                    .justify_center();
                deferred(place.child(palette.clone())).with_priority(1)
            }))
    }
}

pub(crate) fn warn(title: &str, detail: &str, window: &mut Window, cx: &mut App) {
    // There is only one answer, so it does not need to be waited for.
    drop(window.prompt(PromptLevel::Warning, title, Some(detail), &["OK"], cx));
}

pub(crate) fn title(repository: &Repository) -> String {
    let name = repository.root().file_name().unwrap_or_default();
    format!("{} - Verso", name.to_string_lossy())
}

/// Menu items that are about where a file is.
fn path_items(menu: PopupMenu, path: String, full: Option<PathBuf>) -> PopupMenu {
    let copy = |label, text: String| {
        PopupMenuItem::new(label).on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        })
    };
    let menu = menu.item(copy("Copy path", path));
    let Some(full) = full else {
        return menu;
    };
    let copy_full = copy("Copy full path", full.display().to_string());
    let show = PopupMenuItem::new("Show in file manager");
    let show = show.on_click(move |_, _, cx| cx.reveal_path(&full));
    menu.item(copy_full).item(show)
}

fn file_icon(name: &str) -> gpui::Svg {
    let extension = name.rsplit_once('.').map_or("", |(_, extension)| extension);
    let (icon, color) = match extension.to_ascii_lowercase().as_str() {
        "rs" | "c" | "cc" | "cpp" | "cxx" | "py" | "js" | "ts" | "tsx" | "jsx" | "go" | "java"
        | "cs" | "swift" | "kt" | "lua" | "rb" | "zig" => ("file-code", theme::ACCENT),
        "h" | "hh" | "hpp" | "hxx" | "inl" | "ipp" => ("file-code", theme::KEYWORD),
        "html" | "css" | "scss" | "xml" | "vue" => ("file-code", theme::REMOVED),
        "json" | "toml" | "yaml" | "yml" | "ini" | "cmake" => ("file-braces", theme::LITERAL),
        "md" | "txt" | "rst" => ("file-text", theme::TYPE),
        "sh" | "bat" | "ps1" | "zsh" | "fish" => ("file-terminal", theme::ADDED),
        "png" | "jpg" | "jpeg" | "gif" | "svg" | "webp" | "ico" => ("file-image", theme::ADDED),
        "lock" => ("file-lock", theme::LINE_NUMBER),
        _ if name.starts_with('.') => ("file-cog", theme::LINE_NUMBER),
        _ => ("file", theme::LINE_NUMBER),
    };
    svg()
        .path(format!("icons/{icon}.svg"))
        .flex_none()
        .size(ui(15.))
        .text_color(rgb(color))
}

fn tab(
    id: ElementId,
    label: SharedString,
    icon: Option<gpui::Svg>,
    on: bool,
) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .h_full()
        .flex_none()
        .px(ui(14.))
        .flex()
        .items_center()
        .cursor_pointer()
        .border_r_1()
        .border_color(rgb(theme::BORDER))
        .text_color(rgb(if on { theme::TEXT } else { theme::MUTED }))
        .when(on, |tab| {
            tab.bg(rgb(theme::EDITOR)).child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .w_full()
                    .h(ui(2.))
                    .bg(rgb(theme::ACCENT)),
            )
        })
        .relative()
        .children(icon)
        .child(label)
}

fn close_button(mark: &'static str) -> Stateful<gpui::Div> {
    let button = div()
        .id("close")
        .ml_2()
        .px_1()
        .rounded(px(3.))
        .hover(|style| style.bg(rgb(theme::PRESSED)))
        .child(mark);
    hint(button, Command::CloseTab)
}

/// Names a button's command and its shortcut when the mouse rests on it.
fn hint(button: Stateful<gpui::Div>, command: Command) -> Stateful<gpui::Div> {
    button.tooltip(move |window, cx| {
        Tooltip::new(command.name())
            .action(&Run(command), None)
            .build(window, cx)
    })
}

pub(crate) fn command_button(
    label: &'static str,
    command: Command,
    on: bool,
    cx: &mut Context<VersoWindow>,
) -> Stateful<gpui::Div> {
    hint(segment(label, on), command)
        .on_click(cx.listener(move |this, _, window, cx| this.run(command, window, cx)))
}

/// A frame around buttons of which one is on.
pub(crate) fn segments() -> gpui::Div {
    div()
        .flex()
        .flex_none()
        .rounded(px(4.))
        .overflow_hidden()
        .border_1()
        .border_color(rgb(theme::CONTROL_LINE))
}

pub(crate) fn segment(label: impl Into<SharedString>, on: bool) -> Stateful<gpui::Div> {
    let label = label.into();
    div()
        .id(ElementId::Name(label.clone()))
        .h(ui(24.))
        .px(ui(10.))
        .flex()
        .items_center()
        .cursor_pointer()
        .hover(|style| style.bg(rgb(theme::HOVERED)))
        .when(on, |button| button.bg(rgb(theme::PRESSED)))
        .child(label)
}

pub(crate) fn list_row(id: impl Into<ElementId>, selected: bool) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .w_full()
        .h(ui(24.))
        .flex_none()
        .px_3()
        .flex()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .hover(|style| style.bg(rgb(theme::HOVERED)))
        .when(selected, |row| row.bg(rgb(theme::SELECTED)))
}

pub(crate) fn panel_heading(title: &'static str, note: String) -> impl IntoElement {
    div()
        .h(ui(30.))
        .flex_none()
        .px_3()
        .flex()
        .items_center()
        .bg(rgb(theme::CHROME))
        .child(
            div()
                .flex_1()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
        .child(muted(note))
}

pub(crate) fn muted(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .flex_none()
        .text_color(rgb(theme::MUTED))
        .child(text.into())
}

/// Text that fills the space it is given and is cut short if it must be.
pub(crate) fn ellipsis(text: impl Into<SharedString>) -> gpui::Div {
    div().flex_1().min_w_0().truncate().child(text.into())
}

pub(crate) fn notice(text: impl Into<SharedString>) -> impl IntoElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_color(rgb(theme::MUTED))
        .child(text.into())
}

pub(crate) fn line_count(file: &ChangedFile) -> impl IntoElement {
    let part = |count: usize, sign: &str, colour| {
        (count > 0).then(|| {
            div()
                .text_color(rgb(colour))
                .child(format!("{sign}{count}"))
        })
    };
    let count = div().flex_none().flex().gap(ui(6.));
    match file.lines {
        None => count.child(div().text_color(rgb(theme::ADDED)).child("new")),
        Some(_) if file.binary => count.child(muted("binary")),
        Some(lines) => count
            .children(part(lines.added, "+", theme::ADDED))
            .children(part(lines.removed, "\u{2212}", theme::REMOVED)),
    }
}

pub(crate) fn count(number: usize, noun: &str) -> String {
    let plural = if number == 1 { "" } else { "s" };
    format!("{number} {noun}{plural}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::tests::{git, open, settle};
    use gpui::{TestAppContext, VisualTestContext};

    #[gpui::test]
    fn unchanged_files_open_and_stay_open(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        std::fs::create_dir(directory.path().join("src")).unwrap();
        std::fs::write(directory.path().join("src/other.rs"), "fn other() {}\n").unwrap();
        let (view, cx) = open(directory.path(), ["old\n", "new\n"], cx);
        let opened = |view: &VersoWindow| view.file().unwrap().path.to_string();
        let refresh = |cx: &mut VisualTestContext| {
            cx.executor().advance_clock(REFRESH);
            settle(cx);
        };
        view.read_with(cx, |view, _| assert_eq!(opened(view), "a.txt"));

        view.update(cx, |view, cx| {
            view.show_files(Files::All, cx);
            assert_eq!(view.tree.len(), 2);
            view.toggle_folder("src/".into(), cx);
            assert_eq!(view.tree.len(), 3);
            view.open_path(&RepoPath::new("src/other.rs"), cx);
        });
        settle(cx);
        // Neither other edits nor a commit take the reader elsewhere.
        std::fs::write(directory.path().join("a.txt"), "newer\n").unwrap();
        refresh(cx);
        view.read_with(cx, |view, _| assert_eq!(opened(view), "src/other.rs"));
        git(directory.path(), &["commit", "-qam", "done"]);
        refresh(cx);
        view.read_with(cx, |view, _| {
            assert!(view.files().is_empty());
            assert_eq!(opened(view), "src/other.rs");
            assert_eq!(view.tree.len(), 3);
        });
    }

    #[gpui::test]
    fn a_clean_repository_starts_with_all_files(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (view, cx) = open(directory.path(), ["same\n", "same\n"], cx);
        view.update(cx, |view, cx| {
            assert_eq!(view.panel, Files::All);
            assert!(view.file().is_none());
            view.open_path(&RepoPath::new("a.txt"), cx);
        });
        settle(cx);
        // Keys that act on changes do nothing here.
        view.update(cx, |view, cx| {
            view.move_change(true, cx);
            view.toggle_old_code(cx);
            view.set_mode(Mode::Unfolded, cx);
        });
        settle(cx);
        view.read_with(cx, |view, _| assert!(view.file().is_some()));
    }

    #[gpui::test]
    fn shortcuts_open_the_popup_and_run_what_is_chosen(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("other.rs"), "").unwrap();
        let (view, cx) = open(directory.path(), ["old\n", "new\n"], cx);
        cx.simulate_keystrokes("ctrl-p");
        settle(cx);
        // Enter arrives before the search for the text has finished.
        cx.simulate_input("other");
        cx.simulate_keystrokes("enter");
        settle(cx);
        view.read_with(cx, |view, _| {
            assert!(view.palette.is_none());
            assert_eq!(view.file().unwrap().path.to_string(), "other.rs");
        });

        cx.simulate_keystrokes("ctrl-shift-p");
        cx.simulate_input("code and agent");
        settle(cx);
        cx.simulate_keystrokes("down up enter");
        settle(cx);
        view.read_with(cx, |view, _| assert_eq!(view.layout, Layout::Both));

        cx.simulate_keystrokes("ctrl-p");
        settle(cx);
        cx.simulate_keystrokes("escape");
        settle(cx);
        view.read_with(cx, |view, _| assert!(view.palette.is_none()));
        cx.simulate_keystrokes("ctrl-b");
        view.read_with(cx, |view, _| assert!(!view.sidebar));
    }

    #[gpui::test]
    fn commands_that_would_do_nothing_are_unavailable(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (view, cx) = open(directory.path(), ["same\n", "same\n"], cx);
        view.read_with(cx, |view, cx| {
            assert!(!view.can_run(Command::NextChange, cx));
            assert!(!view.can_run(Command::ToggleOldCode, cx));
            assert!(!view.can_run(Command::CopyPath, cx));
            assert!(view.can_run(Command::GoToFile, cx));
        });
    }

    #[gpui::test]
    fn settings_take_effect_at_once(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (view, cx) = open(directory.path(), ["old\n", "new\n"], cx);
        let go_to_file =
            |cx: &mut VisualTestContext| cx.update(|window, _| Command::GoToFile.shortcut(window));
        assert_eq!(go_to_file(cx).as_deref(), Some("Ctrl+P"));
        cx.update(|_, cx| {
            settings::set(Some("shortcuts"), "go-to-file", Some("ctrl-j".into()), cx);
            settings::set(None, "old-code", Some("unfolded".into()), cx);
        });
        settle(cx);
        view.read_with(cx, |view, _| assert_eq!(view.code().mode(), Mode::Unfolded));

        // The old shortcut stops working, and the new one starts.
        assert_eq!(go_to_file(cx).as_deref(), Some("Ctrl+J"));
        cx.simulate_keystrokes("ctrl-p");
        view.read_with(cx, |view, _| assert!(view.palette.is_none()));
        cx.simulate_keystrokes("ctrl-j");
        settle(cx);
        view.read_with(cx, |view, _| assert!(view.palette.is_some()));

        cx.update(|_, cx| settings::set(Some("shortcuts"), "go-to-file", None, cx));
        assert_eq!(go_to_file(cx).as_deref(), Some("Ctrl+P"));
    }
}
