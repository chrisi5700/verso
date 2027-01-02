//! The window: its state, its frame and the panels around the code.

use crate::agent::AgentPane;
use crate::breakpoints::{Breakpoints, Offer};
use crate::by_purpose::ByPurpose;
use crate::chats::Chats;
use crate::choices::Panel;
use crate::code::{CodePane, Pane, check_mark};
use crate::command::{ChooseDebugger, ChooseMode, Command, Group, OpenRecent, Run};
use crate::comments::{Comments, selected_lines};
use crate::commit::Shown;
use crate::compare::Look;
use crate::debug::Hover;
use crate::files::{FileActions, What};
use crate::find::Find;
use crate::frame::{Edge, Frame, ICON_BAR, KeptFrame, Sizes};
use crate::ignored::Ignored;
use crate::language::Languages;
use crate::map::MapView;
#[cfg(test)]
use crate::model_settings::ModelSettings;
use crate::new_commit::NewCommit;
use crate::palette::{Kind, Palette, PaletteEvent, Sources};
use crate::project::{Base, ChangedFile, GitState, Goals, Snapshot, short};
use crate::queue_panel;
use crate::recent;
use crate::remote::{self, RemotePage};
use crate::review::Progress;
use crate::reviewed::Reviewed;
use crate::runs::{Runs, Way};
use crate::search::Search;
use crate::settings;
use crate::settings_page::SettingsPage;
use crate::shells::KeptShells;
use crate::statistics::StatisticsPage;
use crate::tabs::{FileTab, full_path};
use crate::theme::{self, rgb, ui};
use crate::tree::TreeRow;
use crate::watch::Watch;
use futures::StreamExt;
use futures::future::Either;
use gpui::{
    AnyElement, App, Bounds, ClickEvent, ClipboardItem, Context, ElementId, Entity, EntityId,
    EventEmitter, FocusHandle, FontWeight, IntoElement, Menu, MenuItem, MouseButton,
    NavigationDirection, ParentElement, PathPromptOptions, Pixels, PromptLevel, Render,
    ScrollHandle, SharedString, Stateful, Styled, Subscription, Task, Window, canvas, deferred,
    div, prelude::*, px, svg, uniform_list,
};
use gpui_base::{TextSelection, TextSelectionLayer};
use gpui_component::GlobalState;
use gpui_component::menu::{AppMenuBar, ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_component::tooltip::Tooltip;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use verso_agent::{Agent, Call, Step};
use verso_core::RepoPath;
use verso_git::{NoGit, Repository};
use verso_run::Choice;

/// How often the repository is checked for changes made elsewhere.
pub(crate) const REFRESH: Duration = Duration::from_secs(2);

/// The same when the system reports changes, in case it missed one.
const RARE_REFRESH: Duration = Duration::from_secs(10);

/// Several files are often written together.
const GATHER: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Code,
    Settings,
    Statistics,
    Remote,
}

/// How the panel on the left shows files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Files {
    /// Changed files in a flat list.
    List,
    /// Changed files in their folders.
    Tree,
    /// Changes in groups that serve the same purpose.
    Purpose,
    /// Every file in the repository, in folders.
    All,
    /// Results of a search instead of files.
    Search,
    /// Where programs stop.
    Breakpoints,
    /// What agents and the reader build and test.
    Queue,
}

impl Files {
    pub(crate) fn shows_changes(self) -> bool {
        matches!(self, Self::List | Self::Tree | Self::Purpose)
    }
}

/// Which halves of the window are visible.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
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

/// Where the reader was.
#[derive(PartialEq)]
pub(crate) enum Place {
    /// A path, whether it is outside the repository, and the byte the caret was
    /// at unless the file was rendered.
    File(RepoPath, bool, Option<usize>),
    /// A chat, and what was visible beside it.
    Chat(EntityId, Layout),
    /// Another worktree, which knows itself what it showed.
    Worktree(PathBuf),
}

/// What one worktree asks of the window that shows it.
pub(crate) enum WindowEvent {
    /// Show this folder.
    Open(Repository),
    /// Show a chat in another worktree that is open already.
    Go(PathBuf, EntityId),
    /// Go back, or else forward, to a worktree that the reader came from.
    Walk(PathBuf, bool),
    /// Show the chat of a running agent, by its number, at one of its steps.
    GoToAgent(u64, String),
    /// Stop the agent or the run that a command in the queue belongs to.
    Stop(Step),
    /// Show the chat that other agents know by this address.
    GoToAddress(String),
    /// Do what the agent of a chat asks for.
    Call(EntityId, Box<Call>),
    /// Tell an agent how the task ended that it gave to this chat.
    Report(EntityId, String, String),
    /// Show what the reader runs in a worktree.
    GoToOutput(PathBuf),
    Quit,
}

impl EventEmitter<WindowEvent> for VersoWindow {}

/// A worktree, a chat in it, and what to say about that.
pub(crate) type Elsewhere = (PathBuf, EntityId, SharedString);

/// What the menus show: which commands can run and which are on, the modes, the
/// debuggers and the folders opened last.
type MenuState = (Vec<(bool, bool)>, Vec<Choice>, Vec<Offer>, Vec<PathBuf>);

/// Everything about one worktree: its files, changes and chats.
pub struct VersoWindow {
    pub(crate) repository: Arc<Repository>,
    pub(crate) snapshot: Option<Snapshot>,
    pub(crate) commit: Shown,
    problem: Option<SharedString>,
    /// What the working tree is compared with.
    pub(crate) base: Base,
    /// What other branches go into, as it was when that was last read.
    goals: Goals,
    /// The branch that was checked out last.
    branch: Option<String>,
    /// What is being done with branches.
    map_progress: Option<SharedString>,
    pub(crate) new_commit: NewCommit,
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
    pub(crate) panel: Files,
    pub(crate) search: Option<Search>,
    pub(crate) languages: Arc<Languages>,
    /// What a language server is doing, or why it could not answer.
    pub(crate) language_note: Option<SharedString>,
    /// Places the reader left by jumping elsewhere.
    pub(crate) places_behind: Vec<Place>,
    pub(crate) places_ahead: Vec<Place>,
    pub(crate) chats: Chats,
    /// Around everything that belongs to the files.
    files_focus: FocusHandle,
    strip: TabStrip,
    /// What decides how much room the tabs have.
    pub(crate) room: Room,
    pub(crate) reviewed: Reviewed,
    /// Where marks are kept, until they have been read.
    marks: Option<PathBuf>,
    pub(crate) progress: Progress,
    pub(crate) comments: Comments,
    pub(crate) by_purpose: ByPurpose,
    pub(crate) runs: Runs,
    pub(crate) breakpoints: Breakpoints,
    /// What the mouse is on while a program is stopped.
    pub(crate) hover: Option<Hover>,
    /// Whether another part of the panel below the code is shown.
    pub(crate) refocus: bool,
    /// How changes were last shown: as a list or a tree.
    pub(crate) changes_panel: Files,
    pub(crate) sidebar: bool,
    pub(crate) sizes: Sizes,
    pub(crate) kept_frame: KeptFrame,
    pub(crate) kept_shells: KeptShells,
    menu_bar: Entity<AppMenuBar>,
    menu_state: MenuState,
    palette: Option<(Entity<Palette>, Subscription)>,
    settings: Option<Entity<SettingsPage>>,
    pub(crate) statistics: Option<Entity<StatisticsPage>>,
    remote: Option<Entity<RemotePage>>,
    /// The settings that decide the colours in the open document.
    colors: theme::file::Palette,
    servers: String,
    debuggers: String,
    /// Folders the reader closed among the changes, where they start open.
    pub(crate) closed: HashSet<SharedString>,
    /// Folders the reader opened among all files, where they start closed.
    pub(crate) opened: HashSet<SharedString>,
    pub(crate) tree: Rc<Vec<TreeRow>>,
    pub(crate) shows_ignored: bool,
    /// Unset until they have been read.
    pub(crate) ignored: Option<Ignored>,
    pub(crate) reading_ignored: Task<()>,
    pub(crate) file_actions: FileActions,
    pub(crate) tab: Tab,
    pub(crate) layout: Layout,
    focus: FocusHandle,
    watching: Task<()>,
    pub(crate) map: Option<Entity<MapView>>,
    /// Whether the map of branches is shown instead of files and chats.
    pub(crate) map_open: bool,
    /// Whether this is the worktree on screen, which decides the menus.
    active: bool,
    /// What an agent in another worktree wants, and where it is.
    pub(crate) elsewhere: Option<Elsewhere>,
    /// A file to open as soon as the repository has been read.
    pub(crate) wanted: Option<RepoPath>,
}

impl VersoWindow {
    pub fn new(repository: Repository, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let settings = settings::get(cx);
        let root = repository.root().to_owned();
        let languages = Arc::new(Languages::new(root.clone(), settings.servers()));
        let servers = settings.servers.clone();
        let debuggers = settings.debuggers.clone();
        // Tests keep neither settings nor marks.
        let reviews = settings::path(cx).and(dirs::data_local_dir());
        let kept = reviews.map(|directory| directory.join("verso"));
        let reviews = kept.as_ref().map(|directory| directory.join("reviewed"));
        let comments = kept.as_ref().map(|directory| directory.join("comments"));
        let breakpoints = kept.as_ref().map(|directory| directory.join("breakpoints"));
        let modes = kept.as_ref().map(|directory| directory.join("modes"));
        let frames = kept.as_ref().map(|directory| directory.join("frames"));
        let shells = kept.as_ref().map(|directory| directory.join("shells"));
        let purposes = kept.map(|directory| directory.join("purposes"));
        let (kept_frame, frame) = KeptFrame::open(frames.as_deref(), &root);
        let chats = Chats::open(&root, window, cx);
        let mut this = Self {
            chats,
            files_focus: cx.focus_handle(),
            strip: TabStrip::default(),
            room: (frame, px(0.)),
            search: None,
            languages,
            language_note: None,
            places_behind: Vec::new(),
            places_ahead: Vec::new(),
            reviewed: Reviewed::default(),
            marks: reviews,
            progress: Progress::default(),
            comments: Comments::open(comments.as_deref(), &root),
            by_purpose: ByPurpose::open(purposes.as_deref(), &root),
            runs: Runs::open(modes.as_deref(), &root),
            breakpoints: Breakpoints::open(breakpoints.as_deref(), &root),
            hover: None,
            refocus: false,
            servers,
            debuggers,
            repository: Arc::new(repository),
            snapshot: None,
            commit: Shown::default(),
            problem: None,
            base: Base::default(),
            goals: Goals::new(),
            branch: None,
            map_progress: None,
            new_commit: NewCommit::new(window, cx),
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
            sidebar: frame.sidebar,
            sizes: frame.sizes,
            kept_frame,
            kept_shells: KeptShells::open(shells.as_deref(), &root),
            menu_bar: AppMenuBar::new(cx),
            menu_state: Default::default(),
            palette: None,
            settings: None,
            statistics: None,
            remote: None,
            colors: theme::current(),
            closed: HashSet::new(),
            opened: HashSet::new(),
            tree: Rc::default(),
            shows_ignored: false,
            ignored: None,
            reading_ignored: Task::ready(()),
            file_actions: FileActions::default(),
            tab: Tab::Code,
            layout: frame.layout,
            focus,
            watching: Task::ready(()),
            map: None,
            map_open: false,
            active: true,
            elsewhere: None,
            wanted: None,
        };
        cx.observe_self(Self::update_menus).detach();
        cx.observe_self(Self::keep_frame).detach();
        cx.observe_self(Self::keep_shells).detach();
        cx.on_app_quit(|this, _| {
            this.kept_frame.save();
            this.leave_shells();
            this.stop_all_runs();
            async {}
        })
        .detach();
        settings::observe(cx, window, |this, _, cx| this.use_settings(cx));
        cx.observe_window_appearance(window, |this, _, cx| {
            settings::apply(cx);
            this.refresh_all(cx);
        })
        .detach();
        this.use_settings(cx);
        this.watch(cx);
        this.restore_visible_shells(window, cx);
        this
    }

    /// Uses the map that all worktrees of the repository share.
    pub(crate) fn set_map(&mut self, map: Entity<MapView>, cx: &mut Context<Self>) {
        cx.observe(&map, |this, map, cx| {
            if this.goals != map.read(cx).goals() {
                this.watch(cx);
            }
            let progress = map.read(cx).progress();
            if this.map_progress != progress {
                this.map_progress = progress;
                cx.notify();
            }
        })
        .detach();
        self.map = Some(map);
    }

    /// The branch that is checked out.
    pub(crate) fn branch(&self) -> Option<&str> {
        self.branch.as_deref()
    }

    pub(crate) fn is_active(&self) -> bool {
        self.active
    }

    /// Puts it on screen or takes it off. It goes on working either way.
    pub(crate) fn set_active(&mut self, active: bool, cx: &mut Context<Self>) {
        self.active = active;
        if active {
            self.reviewed.read_again();
            // The menus still show what the other one could do.
            self.menu_state = Default::default();
            self.follow_modes(cx);
            self.look_for_debuggers(cx);
            self.map_open = false;
            self.focus_code();
            if let Some(file) = self.file().cloned() {
                self.prepare_language(&file);
            }
            cx.notify();
        }
    }

    /// Ends the language servers. They start again when they are needed.
    pub(crate) fn rest_languages(&mut self, cx: &App) {
        let root = self.repository.root().to_owned();
        self.languages = Arc::new(Languages::new(root, settings::get(cx).servers()));
    }

    pub(crate) fn set_elsewhere(&mut self, elsewhere: Option<Elsewhere>, cx: &mut Context<Self>) {
        if self.elsewhere != elsewhere {
            self.elsewhere = elsewhere;
            cx.notify();
        }
    }

    /// Shows the changes of the branch since it left the one it goes into.
    pub(crate) fn review(&mut self, cx: &mut Context<Self>) {
        self.map_open = false;
        self.set_base(Base::Branch, cx);
    }

    /// Opens a file, now or once it is known which there are.
    pub(crate) fn open_soon(&mut self, path: RepoPath, cx: &mut Context<Self>) {
        self.map_open = false;
        if self.snapshot.is_some() {
            self.open_path(&path, cx);
        } else {
            self.wanted = Some(path);
        }
    }

    fn show_map(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let repository = self.repository.clone();
        if self.map.is_none() {
            let map = cx.new(|cx| MapView::new(repository, window, cx));
            self.set_map(map, cx);
        }
        self.map_open = true;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn use_settings(&mut self, cx: &mut Context<Self>) {
        crate::builds::use_settings(cx);
        let settings = settings::get(cx).clone();
        let panes = self.tabs.iter_mut().map(|tab| &mut tab.code);
        for pane in panes.chain([&mut self.no_code]) {
            if pane.mode() != settings.old_code {
                pane.set_mode(settings.old_code);
            }
        }
        if self.changes_panel != settings.changes {
            self.changes_panel = settings.changes;
            if self.panel.shows_changes() {
                self.panel = settings.changes;
            }
            self.arrange();
            self.follow_changes(cx);
        }
        self.show_ignored(settings.ignored, cx);
        if self.servers != settings.servers {
            let root = self.repository.root().to_owned();
            self.languages = Arc::new(Languages::new(root, settings.servers()));
            self.servers = settings.servers.clone();
        }
        if self.debuggers != settings.debuggers {
            self.debuggers = settings.debuggers.clone();
            self.look_for_debuggers(cx);
        }
        let colors = theme::current();
        if self.colors != colors {
            self.colors = colors;
            self.refresh_all(cx);
        }
        cx.notify();
    }

    /// Reads the repository now and then regularly.
    pub(crate) fn watch(&mut self, cx: &mut Context<Self>) {
        let repository = self.repository.clone();
        self.watching = cx.spawn(async move |this, cx| {
            let root = repository.root().to_owned();
            // Tests move a clock of their own, which files know nothing of.
            let watch = async move { (!cfg!(test)).then(|| Watch::new(&root).ok()).flatten() };
            let mut watching = cx.background_executor().spawn(watch).await;
            let marks = this.update(cx, |this, _| this.marks.take());
            if let Ok(Some(marks)) = marks {
                let repository = repository.clone();
                let read = cx.background_executor().spawn(async move {
                    let trees = repository.worktrees().unwrap_or_default();
                    let first = trees.first().map(|tree| tree.path.as_path());
                    Reviewed::open(Some(&marks), first.unwrap_or(repository.root()))
                });
                let read = read.await;
                if this.update(cx, |this, _| this.reviewed = read).is_err() {
                    return;
                }
            }
            loop {
                let started = Instant::now();
                let repository = repository.clone();
                let wanted = this.update(cx, |this, cx| {
                    let map = this.map.as_ref();
                    this.goals = map.map_or_else(Goals::new, |map| map.read(cx).goals());
                    let opened = this.shows_ignored.then(|| this.opened.clone());
                    (this.base, this.goals.clone(), opened, this.ignored_tabs())
                });
                let Ok((base, goals, opened, tabs)) = wanted else {
                    return;
                };
                let read = cx
                    .background_executor()
                    .spawn(async move {
                        let snapshot = Snapshot::read(&repository, base, &goals)?;
                        let opened = opened.filter(|_| snapshot.no_git.is_none());
                        let ignored = opened.map(|opened| {
                            Ignored::read(&repository, snapshot.full_tree.clone(), &opened)
                        });
                        let now = |path| {
                            let file = ChangedFile::ignored(repository.root(), &path);
                            (path, file)
                        };
                        let tabs: Vec<_> = tabs.into_iter().map(now).collect();
                        Ok::<_, verso_git::Error>((snapshot, ignored, tabs))
                    })
                    .await;
                let updated = this.update(cx, |this, cx| {
                    settings::reload(cx);
                    match read {
                        Ok((snapshot, ignored, tabs)) => {
                            this.show(snapshot, ignored, cx);
                            this.update_ignored_tabs(tabs, cx);
                        }
                        Err(error) => {
                            this.problem = Some(error.to_string().into());
                            cx.notify();
                        }
                    }
                });
                if updated.is_err() {
                    return;
                }
                let took = started.elapsed();
                if let Some((mut watch, events)) = watching.take() {
                    let files = this.update(cx, |this, _| {
                        let snapshot = this.snapshot.as_ref();
                        // Watching very many folders could take what other programs need.
                        let snapshot = snapshot.filter(|snapshot| !snapshot.more_files);
                        let tree = snapshot.map(|snapshot| snapshot.full_tree.clone());
                        tree.map(|tree| (tree, this.ignored_tabs()))
                    });
                    let follow = async move {
                        if let Ok(Some((files, mut paths))) = files {
                            files.for_each(&mut |path, _| paths.push(path.clone()));
                            // As if there were a file in them.
                            files.for_each_empty(&mut |path| {
                                paths.push(RepoPath::new(format!("{path}_")));
                            });
                            watch.follow(paths.iter());
                        }
                        watch
                    };
                    let watch = cx.background_executor().spawn(follow).await;
                    watching = Some((watch, events));
                }
                // Never spend more than a part of the time on this.
                let pause = GATHER.max(took * 2);
                let mut waited = Duration::ZERO;
                loop {
                    let timer = cx.background_executor().timer(REFRESH);
                    let Some((_, events)) = &mut watching else {
                        timer.await;
                        break;
                    };
                    match futures::future::select(events.next(), timer).await {
                        Either::Left((Some(()), _)) => {
                            cx.background_executor().timer(pause).await;
                            // One look is enough for everything until now.
                            while events.try_recv().is_ok() {}
                            break;
                        }
                        Either::Left((None, timer)) => {
                            timer.await;
                            watching = None;
                            break;
                        }
                        Either::Right(_) => waited += REFRESH,
                    }
                    if this.update(cx, |_, cx| settings::reload(cx)).is_err() {
                        return;
                    }
                    if waited >= RARE_REFRESH {
                        break;
                    }
                }
            }
        });
    }

    fn show(&mut self, snapshot: Snapshot, ignored: Option<Ignored>, cx: &mut Context<Self>) {
        if self.file_actions.running > 0 {
            // It may be from before or after. There is another look at the end.
            return;
        }
        let ignored = ignored.filter(|_| self.shows_ignored);
        if self.problem.is_none() && self.snapshot.as_ref() == Some(&snapshot) {
            if let Some(ignored) = ignored {
                // They belong to the tree of this very snapshot.
                self.snapshot = Some(snapshot);
                self.ignored = Some(ignored);
                self.arrange();
                self.read_ignored(cx);
                cx.notify();
            }
            if let Some(path) = self.wanted.take() {
                self.open_path(&path, cx);
            }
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
        let start = snapshot.files.first();
        let start = start.filter(|_| first && !self.map_open).cloned();
        self.snapshot = Some(snapshot);
        if ignored.is_some() {
            self.ignored = ignored;
        }
        self.arrange();
        self.read_ignored(cx);
        self.follow_changes(cx);
        self.follow_progress(cx);
        self.follow_modes(cx);
        if let Some(snapshot) = &self.snapshot {
            self.chats.set_files(&snapshot.full_tree, cx);
        }
        if first {
            self.look_for_debuggers(cx);
        }
        self.update_tabs(moved, cx);
        if moved {
            self.follow_commit(cx);
        }
        if let Some(file) = start {
            let layout = self.layout;
            self.open(file, cx);
            self.layout = layout;
        }
        if let Some(path) = self.wanted.take() {
            self.open_path(&path, cx);
        }
        let branch = self.snapshot.as_ref().and_then(|s| s.branch.clone());
        if let Some(map) = self.map.clone().filter(|_| self.branch != branch) {
            // It knows what the branch goes into.
            map.update(cx, |map, cx| map.follow(cx));
        }
        self.branch.clone_from(&branch);
        self.chats.on_branch(branch.as_deref(), cx);
        cx.notify();
    }

    pub fn open_path(&mut self, path: &RepoPath, cx: &mut Context<Self>) {
        if let Some(file) = self.project_file(path) {
            self.open(file, cx);
        }
    }

    pub fn show_files(&mut self, panel: Files, cx: &mut Context<Self>) {
        self.panel = panel;
        self.sidebar = true;
        self.arrange();
        self.follow_changes(cx);
        cx.notify();
    }

    pub fn toggle_folder(&mut self, path: SharedString, cx: &mut Context<Self>) {
        let toggled = match self.panel {
            Files::All => &mut self.opened,
            _ => &mut self.closed,
        };
        if !toggled.remove(&path) {
            toggled.insert(path);
        }
        self.read_ignored(cx);
        self.stop_naming(cx);
    }

    /// Works out which lines of the tree are visible.
    pub(crate) fn arrange(&mut self) {
        let snapshot = self.snapshot.as_ref();
        let rows = match self.panel {
            Files::Tree => {
                let commit = self.commit.changes.as_ref().map(|commit| &commit.tree);
                let changed = commit.or(snapshot.map(|snapshot| &snapshot.changed_tree));
                changed.map(|tree| tree.rows(&|folder| !self.closed.contains(folder)))
            }
            Files::All => {
                let full = self.shown_tree();
                full.map(|tree| tree.rows(&|folder| self.opened.contains(folder)))
            }
            Files::List | Files::Purpose | Files::Search | Files::Breakpoints | Files::Queue => {
                None
            }
        };
        let mut rows = rows.unwrap_or_default();
        self.add_name_row(&mut rows);
        self.tree = Rc::new(rows);
    }

    pub fn set_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        self.show_code();
        self.focus_code();
        cx.notify();
    }

    pub fn set_layout(&mut self, layout: Layout, cx: &mut Context<Self>) {
        self.layout = layout;
        self.map_open = false;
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
        if let Some(media) = self.code().media().cloned() {
            media.update(cx, |media, cx| media.move_change(forward, cx));
        }
        self.code_mut().move_change(forward);
        cx.notify();
    }

    /// Whether the text of a file is on screen.
    pub(crate) fn reads_code(&self) -> bool {
        self.shows_file() && !self.code().is_rendered()
    }

    fn shows_file(&self) -> bool {
        self.tab == Tab::Code && self.code().document().is_some()
    }

    /// Whether a command would do anything now.
    pub fn can_run(&self, command: Command, cx: &App) -> bool {
        match command {
            Command::NextChange | Command::PreviousChange => {
                let media = self.code().media();
                self.code().has_changes() || media.is_some_and(|m| m.read(cx).has_changes())
            }
            Command::ToggleOldCode => self.code().can_compare() && !self.code().is_rendered(),
            Command::OldCodeBelow | Command::OldCodeInPlace | Command::OldCodeUnfolded => {
                self.code().can_compare()
            }
            Command::CopyPath | Command::CopyFullPath => self.file().is_some(),
            Command::NewFile | Command::NewFolder => self.snapshot.is_some(),
            Command::RenameFile => self.file().is_some_and(|file| file.is_on_disk()),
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
            Command::Copy if self.code().is_rendered() => {
                self.shows_file() && self.code().selected_in_page(cx).is_some()
            }
            Command::Copy | Command::SelectAll | Command::SelectLine | Command::SelectWord => {
                self.reads_code()
            }
            Command::Find => self.shows_file(),
            Command::ToggleRendered => self.tab == Tab::Code && self.code().can_render(),
            Command::OpenInBrowser => self.shows_file() && self.can_open_in_browser(),
            Command::Replace => self.shows_file() && self.code().can_edit(),
            Command::FindNext | Command::FindPrevious => !self.code().matches.is_empty(),
            Command::NextTab | Command::PreviousTab if self.in_chats() => self.chats.len() > 1,
            Command::NextTab | Command::PreviousTab => self.tabs.len() > 1,
            Command::GoToDefinition | Command::FindReferences | Command::FindCallers => {
                self.reads_code() && self.can_ask_language()
            }
            Command::Back => !self.places_behind.is_empty(),
            Command::StopAgent => self.agent().read(cx).is_working(),
            Command::ForkChat => self.agent().read(cx).chat().is_some(),
            // A side chat only reads, whatever is chosen.
            Command::ChoosePermissions | Command::NextPermissions => {
                self.agent().read(cx).talk.side.is_none()
            }
            Command::AddToMessage => self.shows_file(),
            Command::CommentOnCode => self.can_comment(),
            Command::SendComments => self.comments.has_drafts(),
            Command::Forward => !self.places_ahead.is_empty(),
            Command::SearchFiles | Command::GoToSymbol => self.snapshot.is_some(),
            Command::MarkReviewed => self.reads_code() && self.code().has_changes(),
            Command::GoToFile => self.snapshot.is_some(),
            Command::ShowUncommitted | Command::ToggleIgnored => {
                self.snapshot.is_some() && self.no_git().is_none()
            }
            Command::ShowBranch => self.snapshot.as_ref().is_some_and(|s| s.fork.is_some()),
            Command::ShowCommits => self
                .snapshot
                .as_ref()
                .is_some_and(|s| !s.commits.is_empty()),
            Command::MakeRepository => self.no_git() == Some(&NoGit::Missing),
            Command::MarkAll => self.progress().is_some_and(|(done, all)| done < all),
            Command::EarlierCommit => self.can_step(true),
            Command::LaterCommit => self.can_step(false),
            Command::ShowWorkingTree => self.commit.changes.is_some(),
            Command::CloseTab if self.map_open => true,
            Command::CloseTab if self.in_chats() => self.chats.can_close(cx),
            Command::CloseTab => match self.tab {
                Tab::Code => !self.tabs.is_empty(),
                Tab::Settings | Tab::Statistics | Tab::Remote => true,
            },
            Command::OpenSettingsFile => settings::path(cx).is_some(),
            Command::SortChanges | Command::ProposePurposes => !self.changes().is_empty(),
            Command::RunAgain => self.last_task().is_some(),
            Command::Configure | Command::ConfigureAnew => self.can_configure(),
            Command::RunHere => self.reads_code() && self.can_run_here(),
            Command::StopRun => self.can_stop_run(),
            Command::DebugAgain => self.can_debug_again(),
            Command::DebugHere => self.reads_code() && self.can_run_here(),
            Command::Continue
            | Command::Pause
            | Command::StepOver
            | Command::StepInto
            | Command::StepOut
            | Command::ChooseStep
            | Command::RunToCursor
            | Command::SetNextLine
            | Command::StepBack
            | Command::ContinueBack
            | Command::WatchSelection => self.can_debug(command, cx),
            Command::ToggleBreakpoint | Command::EditBreakpoint => {
                self.line_for_breakpoint().is_some()
            }
            Command::ShowDebugLog => self.has_debug_log(cx),
            Command::SendOutput => self.has_output(),
            Command::OpenFolder
            | Command::ChooseTask
            | Command::DebugTask
            | Command::AttachTo
            | Command::AddFunctionBreakpoint
            | Command::MuteBreakpoints
            | Command::ShowBreakpoints
            | Command::ShowQueue
            | Command::NewTerminal
            | Command::ToggleOutput
            | Command::OpenVers
            | Command::OpenSettings
            | Command::Quit
            | Command::SearchCommands
            | Command::ShowFiles
            | Command::ShowChanges
            | Command::ShowBranches
            | Command::ShowCommit
            | Command::Commit
            | Command::NewBranch
            | Command::Fetch
            | Command::Pull
            | Command::Push
            | Command::ToggleSidebar
            | Command::ChangesAsList
            | Command::ChangesAsTree
            | Command::ChangesByPurpose
            | Command::WriteToAgent
            | Command::ChooseModel
            | Command::UseSkill
            | Command::OpenChat
            | Command::NewConversation
            | Command::NewClaudeChat
            | Command::NewCodexChat
            | Command::ShowStatistics
            | Command::ShowRemote
            | Command::LayoutCode
            | Command::LayoutBoth
            | Command::LayoutAgent => true,
        }
    }

    /// Whether a command chooses what is already chosen.
    pub(crate) fn is_on(&self, command: Command) -> bool {
        match command {
            Command::LayoutCode => self.layout == Layout::Code,
            Command::LayoutBoth => self.layout == Layout::Both,
            Command::LayoutAgent => self.layout == Layout::Agent,
            Command::ToggleIgnored => self.shows_ignored,
            Command::ChangesAsList => self.changes_panel == Files::List,
            Command::ChangesAsTree => self.changes_panel == Files::Tree,
            Command::ChangesByPurpose => self.changes_panel == Files::Purpose,
            Command::ShowBranches => self.map_open,
            Command::ToggleOutput => self.shows_output(),
            Command::MuteBreakpoints => self.breakpoints.marks().muted,
            Command::OldCodeBelow => self.code().mode() == Mode::Below,
            Command::OldCodeInPlace => self.code().mode() == Mode::InPlace,
            Command::OldCodeUnfolded => self.code().mode() == Mode::Unfolded,
            Command::ShowUncommitted => self.look() == Look::Uncommitted,
            Command::ShowBranch => self.look() == Look::Branch,
            Command::ShowCommits => self.look() == Look::Commits,
            _ => false,
        }
    }

    pub fn run(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_run(command, cx) {
            return;
        }
        let stays = matches!(
            command,
            Command::OpenFolder
                | Command::Quit
                | Command::Save
                | Command::SaveAll
                | Command::StopAgent
                | Command::StopRun
                | Command::ChooseTask
                | Command::DebugTask
                | Command::AttachTo
                | Command::OpenSettingsFile
                | Command::ShowBranches
                | Command::Commit
                | Command::MakeRepository
                | Command::NewBranch
                | Command::Fetch
                | Command::Pull
                | Command::Push
                | Command::SearchCommands
                | Command::GoToFile
                | Command::GoToSymbol
                | Command::OpenChat
                | Command::ShowCommit
        );
        let over_map = self.map_open;
        // Everything else is about what the map hides.
        if self.map_open && !stays {
            self.map_open = false;
            cx.notify();
            if matches!(command, Command::CloseTab | Command::ToggleSidebar) {
                return;
            }
        }
        match command {
            Command::OpenFolder => self.choose_folder(window, cx),
            Command::Quit => cx.emit(WindowEvent::Quit),
            Command::ShowBranches => self.show_map(window, cx),
            Command::MakeRepository => self.make_repository(window, cx),
            // The map says what is missing.
            Command::ShowCommit if self.no_git().is_some() => self.show_map(window, cx),
            // The map commits to the branch that is selected there.
            Command::Commit if !self.map_open && self.no_git().is_none() => {
                self.start_commit(window, cx);
            }
            Command::Commit
            | Command::NewBranch
            | Command::Fetch
            | Command::Pull
            | Command::Push => {
                self.show_map(window, cx);
                if let Some(map) = &self.map {
                    map.update(cx, |map, cx| map.run(command, cx));
                }
            }
            Command::Save => self.save_current(window, cx),
            Command::SaveAll => {
                let unsaved = self.unsaved();
                self.save(&unsaved, window, cx);
            }
            Command::Copy if self.code().is_rendered() => {
                if let Some(text) = self.code().selected_in_page(cx) {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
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
            Command::NextTab if self.in_chats() => self.turn_chat(1, window, cx),
            Command::PreviousTab if self.in_chats() => {
                self.turn_chat(self.chats.len() - 1, window, cx);
            }
            Command::CloseTab if self.in_chats() => {
                self.close_chat(self.chats.current_index(), window, cx);
            }
            Command::NextTab => self.turn_tab(1, cx),
            Command::PreviousTab => self.turn_tab(self.tabs.len() - 1, cx),
            Command::CloseTab if self.tab == Tab::Code => {
                self.close_tab(self.current, window, cx);
            }
            Command::OpenSettings => {
                let root = self.repository.root().display().to_string();
                self.settings
                    .get_or_insert_with(|| cx.new(|cx| SettingsPage::new(root, window, cx)));
                self.set_tab(Tab::Settings, cx);
            }
            Command::ShowStatistics => {
                match &self.statistics {
                    Some(page) => page.update(cx, |page, cx| page.read_again(cx)),
                    None => self.statistics = Some(cx.new(StatisticsPage::new)),
                }
                self.set_tab(Tab::Statistics, cx);
            }
            Command::ShowRemote => {
                self.remote.get_or_insert_with(|| cx.new(RemotePage::new));
                self.set_tab(Tab::Remote, cx);
            }
            Command::OpenSettingsFile => self.open_settings_file(window, cx),
            Command::OpenVers => self.open_vers(window, cx),
            Command::CloseTab if self.tab == Tab::Statistics => self.close_statistics(cx),
            Command::CloseTab if self.tab == Tab::Remote => self.close_remote(cx),
            Command::CloseTab => self.close_settings(cx),
            Command::NewFile => self.name_beside(What::File, window, cx),
            Command::NewFolder => self.name_beside(What::Folder, window, cx),
            Command::RenameFile => self.rename_current(window, cx),
            Command::CopyPath => self.copy_path(false, cx),
            Command::CopyFullPath => self.copy_path(true, cx),
            Command::SearchCommands => self.open_palette(Kind::Commands, window, cx),
            Command::GoToFile => self.open_palette(Kind::Files, window, cx),
            Command::ChooseTask => self.open_palette(Kind::Tasks, window, cx),
            Command::RunAgain => self.run_again(Way::Run, window, cx),
            Command::RunHere => self.run_here(Way::Run, window, cx),
            Command::DebugTask => self.open_palette(Kind::Debug, window, cx),
            Command::AttachTo => self.open_palette(Kind::Processes, window, cx),
            Command::DebugAgain => self.run_again(Way::Debug, window, cx),
            Command::DebugHere => self.run_here(Way::Debug, window, cx),
            Command::Continue
            | Command::Pause
            | Command::StepOver
            | Command::StepInto
            | Command::StepOut
            | Command::ChooseStep
            | Command::RunToCursor
            | Command::SetNextLine
            | Command::StepBack
            | Command::ContinueBack
            | Command::WatchSelection => self.run_debugger(command, cx),
            Command::ToggleBreakpoint => {
                if let Some((path, line)) = self.line_for_breakpoint() {
                    self.toggle_breakpoint(path, line, window, cx);
                }
            }
            Command::EditBreakpoint => self.edit_breakpoint_here(window, cx),
            Command::AddFunctionBreakpoint => self.add_function_breakpoint(window, cx),
            Command::MuteBreakpoints => self.mute_breakpoints(window, cx),
            Command::ShowBreakpoints => self.show_breakpoints(cx),
            // The chats alone have no icon that would put it away again.
            Command::ShowQueue if self.sidebar && self.panel == Files::Queue && !over_map => {
                self.sidebar = false;
                cx.notify();
            }
            Command::ShowQueue => self.show_files(Files::Queue, cx),
            Command::ShowDebugLog => self.show_debug_log(window, cx),
            Command::StopRun => self.stop_run(cx),
            Command::Configure => self.configure(false, window, cx),
            Command::ConfigureAnew => self.configure(true, window, cx),
            Command::NewTerminal => self.new_shell(window, cx),
            Command::ToggleOutput => self.toggle_terminal(window, cx),
            Command::SendOutput => self.send_output(window, cx),
            Command::GoToSymbol => self.open_palette(Kind::Symbols, window, cx),
            Command::SearchFiles
            | Command::GoToDefinition
            | Command::FindReferences
            | Command::FindCallers
            | Command::Back
            | Command::Forward => self.run_navigation(command, window, cx),
            Command::MarkReviewed => self.mark_reviewed(window, cx),
            Command::WriteToAgent => {
                self.show_agent(cx);
                self.agent()
                    .clone()
                    .update(cx, |agent, cx| agent.focus(window, cx));
            }
            Command::AddToMessage => self.add_to_message(window, cx),
            Command::CommentOnCode => self.comment_on_code(window, cx),
            Command::SendComments => self.send_comments(None, window, cx),
            Command::StopAgent => self.agent().clone().update(cx, AgentPane::stop),
            Command::NewConversation => self.new_chat(None, window, cx),
            Command::NewClaudeChat => self.new_chat(Some(Agent::Claude), window, cx),
            Command::NewCodexChat => self.new_chat(Some(Agent::Codex), window, cx),
            Command::ForkChat => self.fork_chat(self.chats.current_index(), window, cx),
            Command::OpenChat => self.open_palette(Kind::Chats, window, cx),
            Command::ChooseModel
            | Command::ChoosePermissions
            | Command::NextPermissions
            | Command::UseSkill => {
                self.show_agent(cx);
                self.agent().clone().update(cx, |agent, cx| match command {
                    Command::ChooseModel => agent.toggle_panel(Panel::Model, window, cx),
                    Command::ChoosePermissions => {
                        agent.toggle_panel(Panel::Permissions, window, cx);
                    }
                    Command::NextPermissions => agent.next_mode(window, cx),
                    _ => agent.use_skill(window, cx),
                });
            }
            Command::ShowFiles => self.show_files(Files::All, cx),
            Command::ShowChanges => self.show_files(self.changes_panel, cx),
            Command::ToggleSidebar => {
                self.sidebar = !self.sidebar;
                cx.notify();
            }
            Command::ToggleIgnored => {
                let show = !self.shows_ignored;
                let value = if show { "show" } else { "hide" };
                settings::set(None, "ignored-files", Some(value.into()), cx);
                self.show_ignored(show, cx);
                self.show_files(Files::All, cx);
            }
            Command::ChangesAsList => {
                settings::set(None, "changes", Some("list".into()), cx);
                self.show_files(Files::List, cx);
            }
            Command::ChangesAsTree => {
                settings::set(None, "changes", Some("tree".into()), cx);
                self.show_files(Files::Tree, cx);
            }
            Command::ChangesByPurpose => {
                settings::set(None, "changes", Some("purpose".into()), cx);
                self.show_files(Files::Purpose, cx);
            }
            Command::SortChanges => self.sort_changes(false, cx),
            Command::ProposePurposes => self.sort_changes(true, cx),
            Command::LayoutCode => self.set_layout(Layout::Code, cx),
            Command::LayoutBoth => self.set_layout(Layout::Both, cx),
            Command::LayoutAgent => self.set_layout(Layout::Agent, cx),
            Command::ToggleOldCode => self.toggle_old_code(cx),
            Command::ToggleRendered => self.toggle_rendered(cx),
            Command::OpenInBrowser => self.open_in_browser(cx),
            Command::OldCodeBelow => settings::set(None, "old-code", Some("below".into()), cx),
            Command::OldCodeInPlace => settings::set(None, "old-code", Some("in-place".into()), cx),
            Command::OldCodeUnfolded => {
                settings::set(None, "old-code", Some("unfolded".into()), cx)
            }
            Command::ShowUncommitted => self.set_base(Base::LastCommit, cx),
            Command::ShowBranch => self.set_base(Base::Branch, cx),
            Command::ShowCommits => self.show_commits(window, cx),
            Command::MarkAll => self.mark_all("", window, cx),
            Command::ShowCommit => self.open_palette(Kind::Commits, window, cx),
            Command::EarlierCommit => self.step(true, window, cx),
            Command::LaterCommit => self.step(false, window, cx),
            Command::ShowWorkingTree => self.leave_commit(cx),
            Command::NextChange => self.move_change(true, cx),
            Command::PreviousChange => self.move_change(false, cx),
        }
    }

    #[cfg(test)]
    pub(crate) fn model_settings(&self, cx: &App) -> Option<Entity<ModelSettings>> {
        Some(self.settings.as_ref()?.read(cx).models.clone())
    }

    fn close_settings(&mut self, cx: &mut Context<Self>) {
        self.settings = None;
        self.set_tab(Tab::Code, cx);
    }

    fn close_statistics(&mut self, cx: &mut Context<Self>) {
        self.statistics = None;
        self.set_tab(Tab::Code, cx);
    }

    /// Closes the page. Remote control stays on.
    fn close_remote(&mut self, cx: &mut Context<Self>) {
        self.remote = None;
        self.set_tab(Tab::Code, cx);
    }

    /// Mentions the selected lines, or the current one, in the message to the
    /// agent, which reads the file itself.
    fn add_to_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((file, document)) = self.file().zip(self.code().document()) else {
            return;
        };
        let lines = selected_lines(&document.after.buffer);
        let (first, last) = (lines.start + 1, lines.end);
        let place = match first == last {
            // There are no lines to be seen.
            _ if self.code().is_rendered() => file.path.to_string(),
            true => format!("{}:{first}", file.path),
            false => format!("{}:{first}-{last}", file.path),
        };
        // The agent would look at the file on disk otherwise.
        let place = match &file.commit {
            Some(commit) => format!("{place} in commit {}", short(commit)),
            None => place,
        };
        self.show_agent(cx);
        self.agent()
            .clone()
            .update(cx, |agent, cx| agent.add_to_message(&place, window, cx));
    }

    /// Makes room for the files if only the chats are visible.
    pub(crate) fn show_code(&mut self) {
        self.map_open = false;
        if self.layout == Layout::Agent {
            self.layout = Layout::Both;
        }
    }

    pub(crate) fn show_agent(&mut self, cx: &mut Context<Self>) {
        self.map_open = false;
        if self.layout == Layout::Code {
            self.set_layout(Layout::Both, cx);
        }
        self.wants_focus = false;
        self.leave_helper();
    }

    /// Marks the current change, or takes the mark back, and moves on to the
    /// next change that is still open.
    fn mark_reviewed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let code = self.code();
        let current = code.current;
        let Some(document) = code.document() else {
            return;
        };
        let changes: Vec<_> = document.changes.iter().map(|c| c.fingerprint).collect();
        let Some(Some(change)) = changes.get(current).copied() else {
            // The text is being compared again after an edit.
            return;
        };
        let on = !self.reviewed.contains(change);
        let unsaved = code.is_unsaved();
        let mut result = self.reviewed.set([change], on);
        let open = |index: &usize| !changes[*index].is_some_and(|c| self.reviewed.contains(c));
        let next = (current..changes.len()).chain(0..current).find(open);
        // The file is done when all its changes are.
        if let Some(file) = self
            .file()
            .filter(|_| !unsaved)
            .map(ChangedFile::fingerprint)
        {
            result = result.and(self.reviewed.set([file], next.is_none()));
        }
        match next {
            Some(next) if on => self.code_mut().select(next),
            None if on => {
                self.next_open_file(cx);
            }
            _ => {}
        }
        if let Err(error) = result {
            warn(
                "The mark could not be saved",
                &error.to_string(),
                window,
                cx,
            );
        }
        cx.notify();
    }

    fn turn_tab(&mut self, by: usize, cx: &mut Context<Self>) {
        self.remember_place();
        self.current = (self.current + by) % self.tabs.len();
        self.tab = Tab::Code;
        self.focus_code();
        self.search_again(cx);
        cx.notify();
    }

    /// Rebuilds the menus if a command became available, unavailable, on or off.
    fn update_menus(&mut self, cx: &mut Context<Self>) {
        if !self.active {
            return;
        }
        let state = Command::ALL
            .iter()
            .map(|&c| (self.can_run(c, cx), self.is_on(c)));
        let recent = recent::folders(cx).iter();
        let recent = recent.filter(|folder| *folder != self.repository.root());
        let state = (
            state.collect::<Vec<_>>(),
            self.runs.choices().to_vec(),
            self.breakpoints.offers.clone(),
            recent.cloned().collect(),
        );
        if state == self.menu_state {
            return;
        }
        let menus = || {
            [
                Group::File,
                Group::Edit,
                Group::Selection,
                Group::View,
                Group::Git,
                Group::Run,
                Group::Agent,
                Group::Go,
            ]
            .map(|group| {
                let commands = Command::ALL.iter().zip(&state.0);
                let items = commands.filter(|(c, _)| c.group() == group && c.in_menu());
                let items = items.flat_map(|(&command, &(available, on))| {
                    let item = MenuItem::action(command.name(), Run(command))
                        .disabled(!available)
                        .checked(on);
                    let divider = command.starts_section().then(MenuItem::separator);
                    let recent = (command == Command::OpenFolder).then(|| {
                        let folders = state.3.iter().map(|folder| {
                            MenuItem::action(recent::label(folder), OpenRecent(folder.clone()))
                        });
                        MenuItem::submenu(Menu::new("Open recent").items(folders))
                    });
                    // An empty menu would only be in the way.
                    let recent = recent.filter(|_| !state.3.is_empty());
                    divider.into_iter().chain([item]).chain(recent)
                });
                let modes = state.1.iter().filter(|_| group == Group::Run);
                let modes = modes.enumerate().flat_map(|(index, choice)| {
                    let modes = choice.modes.iter().map(|mode| {
                        let choose = ChooseMode {
                            project: choice.project.clone(),
                            mode: mode.id.clone(),
                        };
                        MenuItem::action(mode.name.clone(), choose)
                            .checked(choice.current.as_ref() == Some(&mode.id))
                    });
                    let menu = Menu::new(choice.title.clone()).items(modes);
                    let divider = (index == 0).then(MenuItem::separator);
                    divider.into_iter().chain([MenuItem::submenu(menu)])
                });
                let offers = state.2.iter().filter(|_| group == Group::Run);
                let offers = offers.map(|offer| {
                    let all = offer.all.iter().map(|(name, missing)| {
                        let choose = ChooseDebugger {
                            language: offer.language.clone(),
                            debugger: name.clone(),
                        };
                        MenuItem::action(name.clone(), choose)
                            .disabled(missing.is_some())
                            .checked(offer.current.as_ref() == Some(name))
                    });
                    let title = format!("Debugger for {}", offer.language);
                    MenuItem::submenu(Menu::new(title).items(all))
                });
                Menu::new(format!("{group:?}")).items(items.chain(modes).chain(offers))
            })
        };
        cx.set_menus(menus());
        let owned = menus().map(Menu::owned).into();
        GlobalState::global_mut(cx).set_app_menus(owned);
        self.menu_bar.update(cx, |bar, cx| bar.reload(cx));
        self.menu_state = state;
    }

    fn open_palette(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((palette, _)) = &self.palette {
            palette.update(cx, |palette, cx| palette.start(kind, window, cx));
            return;
        }
        let available = Command::ALL.iter().copied();
        let available = available
            .filter(|&command| self.can_run(command, cx))
            .collect();
        let files = self.shown_tree().cloned();
        let languages = self.languages.clone();
        let sources = Sources {
            commands: available,
            files,
            languages,
            root: self.repository.root().to_owned(),
            repository: self.repository.clone(),
            last_task: self.last_task().cloned(),
            attachers: self.breakpoints.attachers.clone(),
            modes: self.runs.chosen().clone(),
            chat: self.agent().read(cx).chat().map(String::from),
            open_chats: self
                .chats
                .panes(cx)
                .filter_map(|pane| pane.chat().map(String::from))
                .collect(),
        };
        let palette = cx.new(|cx| Palette::new(kind, sources, window, cx));
        let events = cx.subscribe_in(&palette, window, |this, _, event, window, cx| {
            this.palette = None;
            this.focus.focus(window, cx);
            if this.in_chats() {
                this.agent()
                    .clone()
                    .update(cx, |agent, cx| agent.focus(window, cx));
            } else {
                this.focus_code();
            }
            match event {
                PaletteEvent::Run(command) => this.run(*command, window, cx),
                PaletteEvent::Open(path) => {
                    this.remember_place();
                    this.open_path(path, cx);
                }
                PaletteEvent::Task(task, way) => {
                    this.run_task(task.clone(), way.clone(), window, cx);
                }
                PaletteEvent::Attach(process, debugger) => {
                    let (name, debugger) = (process.name.clone(), debugger.clone());
                    this.attach(process.id, name, debugger, window, cx);
                }
                PaletteEvent::Go(hit) => this.go_to(Some(hit.clone()), cx),
                PaletteEvent::Chat(chat) => this.open_chat(chat.clone(), window, cx),
                PaletteEvent::Commit(commit) => {
                    this.show_commit(commit.clone(), None, window, cx);
                }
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
                    let discover = move || Some(Repository::open(paths.first()?));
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
            let _ = this.update_in(cx, |_, window, cx| match repository {
                Ok(repository) => cx.emit(WindowEvent::Open(repository)),
                Err(error) => {
                    warn("This folder could not be opened", &error, window, cx);
                }
            });
        })
        .detach();
    }

    fn open_recent(&self, folder: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let path = folder.clone();
        let found = cx.background_executor().spawn(async move {
            match path.is_dir() {
                true => Repository::open(&path).map_err(|error| (error.to_string(), false)),
                false => Err((format!("{} is not there any more.", path.display()), true)),
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let found = found.await;
            // Fails only if the window has closed.
            let _ = this.update_in(cx, |_, window, cx| match found {
                Ok(repository) => cx.emit(WindowEvent::Open(repository)),
                Err((error, gone)) => {
                    if gone {
                        recent::remove(&folder, cx);
                        cx.notify();
                    }
                    warn("This folder could not be opened", &error, window, cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn working_files(&self) -> &[ChangedFile] {
        self.snapshot.as_ref().map_or(&[], |s| &s.files)
    }

    /// The changed files in the panel. All files are those on disk, even while
    /// a commit is shown.
    pub(crate) fn files(&self) -> &[ChangedFile] {
        match self.panel.shows_changes() {
            true => self.changes(),
            false => self.working_files(),
        }
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let button = |icon, command, cx: &mut Context<Self>| {
            command_icon(icon, command, self.is_on(command), cx)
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
            // They have to be at hand while the panel with them is away.
            .children(
                (!self.shows_output())
                    .then(|| self.step_buttons(cx))
                    .flatten()
                    .map(|steps| div().pr_2().child(steps)),
            )
            .child(
                segments()
                    .child(button("code", Command::LayoutCode, cx))
                    .child(button("columns-2", Command::LayoutBoth, cx))
                    .child(button("sparkles", Command::LayoutAgent, cx)),
            )
    }

    /// The strip of icons that chooses what the panel beside it shows.
    fn icon_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let changes = self.panel.shows_changes();
        let icon = |path: &'static str, command: Command, on: bool, cx: &mut Context<Self>| {
            let on = match command {
                Command::ShowBranches => on,
                _ => on && self.sidebar && !self.map_open,
            };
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
        // Who needs the reader matters more than what runs.
        let dot = match queue_panel::someone_needs_reader(cx) {
            true => Some(theme::PARTIAL),
            false => crate::builds::status(cx).map(|_| theme::ACCENT),
        };
        let dot = dot.map(|colour| {
            div()
                .absolute()
                .top(ui(9.))
                .right(ui(9.))
                .size(ui(8.))
                .rounded_full()
                .bg(rgb(colour))
        });
        div()
            .w(ui(ICON_BAR))
            .flex_none()
            .h_full()
            .bg(rgb(theme::PANEL))
            .border_r_1()
            .border_color(rgb(theme::BORDER))
            .child(icon(
                "icons/files.svg",
                Command::ShowFiles,
                self.panel == Files::All,
                cx,
            ))
            .child(icon(
                "icons/search.svg",
                Command::SearchFiles,
                self.panel == Files::Search,
                cx,
            ))
            .child(icon(
                "icons/git-branch.svg",
                Command::ShowChanges,
                changes,
                cx,
            ))
            .child(icon(
                "icons/bug.svg",
                Command::ShowBreakpoints,
                self.panel == Files::Breakpoints,
                cx,
            ))
            .child(
                icon(
                    "icons/list-ordered.svg",
                    Command::ShowQueue,
                    self.panel == Files::Queue,
                    cx,
                )
                .relative()
                .children(dot),
            )
            .child(icon(
                "icons/git-graph.svg",
                Command::ShowBranches,
                self.map_open,
                cx,
            ))
    }

    fn file_row(
        &self,
        index: usize,
        names: &HashMap<String, usize>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let file = &self.files()[index];
        if let Some(field) = self.name_field(&file.path.to_string(), 0, cx) {
            return field;
        }
        let open = self.file().is_some_and(|f| f.is_same(file));
        let (name, directory) = file.name_and_directory();
        let ambiguous = names[&name] > 1 && !directory.is_empty();
        let target = file.clone();
        let row = list_row(("file", index), open)
            .debug_selector(|| "changed-file".into())
            .children(self.tick(&file.path, index, cx))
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
            .children(self.is_done(file).then(check_mark))
            .child(line_count(file))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.remember_place();
                this.open(target.clone(), cx);
            }));
        self.file_menu(row, file.path.clone(), Some(file), cx)
    }

    /// Says what the marks in the tree of all files are about.
    fn tree_note(&self) -> String {
        let files = self.working_files().len();
        let snapshot = self.snapshot.as_ref();
        let fork = snapshot.and_then(|s| s.fork.as_ref().filter(|_| s.base == Base::Branch));
        match fork {
            Some(fork) => format!("{files} changed since {}", fork.base),
            None if snapshot.is_none() => "Reading the files\u{2026}".to_owned(),
            None if files == 0 => String::new(),
            None => format!("{files} uncommitted"),
        }
    }

    fn panel_header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let title = match self.panel {
            Files::All => "Files",
            Files::Search => "Search",
            Files::Breakpoints => "Breakpoints",
            Files::Queue => "Queue",
            Files::List | Files::Tree | Files::Purpose => "Changes",
        };
        let button = |icon, command, cx: &mut Context<Self>| {
            command_icon(icon, command, self.is_on(command), cx)
        };
        div()
            .h(ui(34.))
            .flex_none()
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .bg(rgb(theme::CHROME))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(
                div().flex_1().children(
                    (!matches!(
                        self.panel,
                        Files::Search | Files::Breakpoints | Files::Queue
                    ) && self.no_git().is_none())
                    .then(|| match self.panel.shows_changes() {
                        true => muted(self.files().len().to_string()),
                        false => muted(self.tree_note()),
                    }),
                ),
            )
            .children(
                (self.panel == Files::All && self.can_run(Command::ToggleIgnored, cx)).then(|| {
                    let icon = if self.shows_ignored { "eye" } else { "eye-off" };
                    segments().child(button(icon, Command::ToggleIgnored, cx))
                }),
            )
            .children((self.panel == Files::Breakpoints).then(|| {
                segments()
                    .child(button("plus", Command::AddFunctionBreakpoint, cx))
                    .child(button("circle-off", Command::MuteBreakpoints, cx))
            }))
    }

    fn changes_panel(&self, width: Pixels, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let list = self.panel == Files::List;
        let no_git = self.no_git().filter(|_| self.panel.shows_changes());
        let offer = no_git.map(|why| self.offer_repository(why, cx));
        let purposes =
            (self.panel == Files::Purpose && no_git.is_none()).then(|| self.purpose_panel(cx));
        let breakpoints = self.panel == Files::Breakpoints;
        let list_of_breakpoints = breakpoints.then(|| self.breakpoint_list(cx));
        let queue = self.panel == Files::Queue;
        let queue_list = queue.then(|| self.queue_list(cx));
        let search = self.panel == Files::Search;
        let files =
            !search && !breakpoints && !queue && self.panel != Files::Purpose && no_git.is_none();
        let results = search.then(|| self.search_results(cx)).flatten();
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
            .relative()
            .w(width)
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(rgb(theme::PANEL))
            .border_r_1()
            .border_color(rgb(theme::BORDER))
            .child(self.panel_header(cx))
            .children(
                (self.panel.shows_changes() && no_git.is_none()).then(|| self.compare_bar(cx)),
            )
            .children(
                (self.panel.shows_changes() && no_git.is_none())
                    .then(|| self.files_bar(cx))
                    .flatten(),
            )
            .children(offer)
            .children(results)
            .children(purposes)
            .children(list_of_breakpoints)
            .children(queue_list)
            .children(files.then(|| {
                let list = uniform_list(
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
                .track_scroll(self.file_actions.scroll(self.panel))
                .size_full()
                .py_1();
                let area = div().flex_1().min_h_0().flex().flex_col();
                let old = self.panel.shows_changes() && self.is_reading_changes();
                area.when(old, |area| area.opacity(0.4))
                    .child(self.file_area(list, cx))
            }))
            .children(self.commit_box(cx))
            .children(self.comment_list(cx))
            .child(self.edge(Edge::Files, cx))
    }

    fn tab_strip(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut tabs = Vec::new();
        let mut names = HashMap::new();
        for open in &self.tabs {
            *names.entry(open.file.name_and_directory().0).or_insert(0) += 1;
        }
        for (index, open) in self.tabs.iter().enumerate() {
            let on = self.tab == Tab::Code && self.current == index;
            let id = ElementId::NamedInteger("file".into(), index as u64);
            let close = cx.listener(move |this: &mut Self, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.close_tab(index, window, cx);
            });
            let (name, directory) = open.file.name_and_directory();
            let icon = file_icon(&name).mr(ui(6.));
            // Tells files with the same name apart.
            let directory = (names[&name] > 1).then(|| muted(directory).ml(ui(6.)));
            let commit = open.file.commit.as_ref();
            let commit = commit.map(|commit| muted(short(commit).to_owned()).ml(ui(6.)));
            let tab = tab(id, name, icon, on)
                .children(directory)
                .children(commit)
                .child(close_button(on, open.code.is_unsaved()).on_click(close))
                .on_aux_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if event.is_middle_click() {
                        this.close_tab(index, window, cx);
                    }
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.current != index {
                        this.remember_place();
                    }
                    this.current = index;
                    this.search_again(cx);
                    this.set_tab(Tab::Code, cx);
                }));
            tabs.push(self.tab_menu(tab, index, cx));
        }
        if self.settings.is_some() {
            let close = cx.listener(|this: &mut Self, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                this.close_settings(cx);
            });
            let settings = tab(
                "settings".into(),
                "Settings",
                tab_icon("settings"),
                self.tab == Tab::Settings,
            )
            .child(close_button(self.tab == Tab::Settings, false).on_click(close))
            .on_click(cx.listener(|this, _, _, cx| this.set_tab(Tab::Settings, cx)));
            tabs.push(settings.into_any_element());
        }
        let statistics = tabs.len();
        if self.statistics.is_some() {
            let close = cx.listener(|this: &mut Self, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                this.close_statistics(cx);
            });
            let on = self.tab == Tab::Statistics;
            let icon = tab_icon("chart-column");
            let statistics = tab("statistics".into(), "Tokens and costs", icon, on)
                .child(close_button(on, false).on_click(close))
                .on_click(cx.listener(|this, _, _, cx| this.set_tab(Tab::Statistics, cx)));
            tabs.push(statistics.into_any_element());
        }
        if self.remote.is_some() {
            let close = cx.listener(|this: &mut Self, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                this.close_remote(cx);
            });
            let on = self.tab == Tab::Remote;
            let icon = tab_icon("smartphone");
            let remote = tab("remote".into(), "Remote control", icon, on)
                .child(close_button(on, false).on_click(close))
                .on_click(cx.listener(|this, _, _, cx| this.set_tab(Tab::Remote, cx)));
            tabs.push(remote.into_any_element());
        }
        let shown = match self.tab {
            Tab::Code => self.current,
            Tab::Settings => self.tabs.len(),
            Tab::Statistics => statistics,
            // The last one.
            Tab::Remote => tabs.len() - 1,
        };
        let count = tabs.len();
        self.strip.draw("tabs", (shown, count), self.room, tabs)
    }

    fn tab_menu(
        &self,
        tab: Stateful<gpui::Div>,
        index: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let this = cx.weak_entity();
        let file = self.tabs[index].file.clone();
        let path = file.path.clone();
        let full = full_path(self.repository.root(), &path);
        let others = self.tabs.len() > 1;
        tab.context_menu(move |menu, _, _| {
            let close = |label, others: bool| {
                let (this, tab) = (this.clone(), file.clone());
                PopupMenuItem::new(label).on_click(move |_, window, cx| {
                    // Fails only if the window has closed.
                    let _ = this.update(cx, |this, cx| {
                        this.close_tabs(|file| file.is_same(&tab) != others, window, cx);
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
        if self.tab != Tab::Code && std::mem::take(&mut self.wants_focus) {
            self.files_focus.focus(window, cx);
        }
        if let (Tab::Settings, Some(settings)) = (self.tab, &self.settings) {
            return settings.clone().into_any_element();
        }
        if let (Tab::Statistics, Some(statistics)) = (self.tab, &self.statistics) {
            return statistics.clone().into_any_element();
        }
        if let (Tab::Remote, Some(remote)) = (self.tab, &self.remote) {
            return remote.clone().into_any_element();
        }
        if let Some(problem) = &self.problem {
            return focused_notice(problem.clone(), &self.code_focus).into_any_element();
        }
        match (&self.snapshot, self.tab) {
            (Some(_), Tab::Code) if self.commit.changes.is_some() && self.tabs.is_empty() => {
                let text = match self.changes().is_empty() {
                    true => "This commit changed no files",
                    false => "No file is open",
                };
                focused_notice(text, &self.code_focus).into_any_element()
            }
            (None, _) => {
                focused_notice("Reading the repository", &self.code_focus).into_any_element()
            }
            (Some(snapshot), _)
                if snapshot.no_git.is_none()
                    && snapshot.files.is_empty()
                    && self.panel == self.changes_panel
                    && self.tabs.is_empty() =>
            {
                focused_notice("Nothing has changed", &self.code_focus).into_any_element()
            }
            _ if self.tabs.is_empty() => {
                focused_notice("No file is open", &self.code_focus).into_any_element()
            }
            (_, Tab::Code | Tab::Settings | Tab::Statistics | Tab::Remote) => {
                if std::mem::take(&mut self.wants_focus) {
                    self.code_focus.focus(window, cx);
                }
                let find = self.find_bar(cx);
                self.sync_notes();
                self.sync_gutter(cx);
                let root = self.repository.root();
                let code =
                    self.code()
                        .render(&self.code_focus, find, &self.reviewed, root, window, cx);
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(code)
                    .children(self.comment_editor(cx))
                    .children(self.breakpoint_editor(cx))
                    .children(self.hovered_value())
                    .into_any_element()
            }
        }
    }

    /// Follows the focus from the files to the chats and back. Elsewhere, as in
    /// a menu, commands are still about where it was before.
    fn note_focus(&mut self, window: &Window, cx: &mut Context<Self>) {
        let focused = match self.chats.focused {
            true => !self.files_focus.contains_focused(window, cx),
            false => self.chats.focus.contains_focused(window, cx),
        };
        if focused != self.chats.focused {
            self.chats.focused = focused;
            // The menus are updated on notice, which has no effect while drawing.
            let this = cx.weak_entity();
            cx.defer(move |cx| drop(this.update(cx, |_, cx| cx.notify())));
        }
    }

    fn status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let path = self.file().map(ChangedFile::place);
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
                if snapshot.no_git.is_some() {
                    return match snapshot.more_files {
                        true => format!("No Git, only {} files listed", Snapshot::MOST_FILES),
                        false => "No Git".to_owned(),
                    };
                }
                let branch = snapshot.branch.clone().unwrap_or("Detached HEAD".into());
                if let Some(shown) = &self.commit.changes {
                    return match &shown.branch {
                        Some(shown) => format!("{branch}, showing {}", shown.name),
                        None => format!("{branch}, showing commit {}", short(&shown.commit.oid)),
                    };
                }
                let base = match (snapshot.base, &snapshot.fork) {
                    (Base::Branch, Some(fork)) => &fork.base,
                    _ => "the last commit",
                };
                format!("{branch}, compared with {base}")
            }))
            .child(div().flex_1())
            .children(self.map_progress.clone())
            .children(remote::is_on(cx).then(|| {
                div()
                    .id("remote-on")
                    .cursor_pointer()
                    .child("Remote control is on")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.run(Command::ShowRemote, window, cx);
                    }))
            }))
            .children(self.run_status(cx))
            .children(crate::builds::status(cx).map(|what| {
                div()
                    .id("queue")
                    .cursor_pointer()
                    .child(what)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.run(Command::ShowQueue, window, cx);
                    }))
            }))
            .children(self.elsewhere.clone().map(|(path, chat, what)| {
                div()
                    .id("elsewhere")
                    .cursor_pointer()
                    .text_color(rgb(theme::TEXT))
                    .child(what)
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(WindowEvent::Go(path.clone(), chat));
                    }))
            }))
            .children(self.chats.state(cx).map(|(chat, state)| {
                div()
                    .id("agent-state")
                    .cursor_pointer()
                    .text_color(rgb(theme::TEXT))
                    .child(state)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.show_chat(chat, window, cx);
                    }))
            }))
            .children(self.language_note.clone())
            .child(path.unwrap_or_default())
    }
}

impl Render for VersoWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        theme::set_component_scale(window);
        self.keep_panel_focus(window, cx);
        self.note_focus(window, cx);
        self.room = (self.frame(), window.viewport_size().width);
        let (files_width, agent_width) = self.widths(self.room.1);
        let map = self.map.clone().filter(|_| self.map_open);
        let code = self.layout != Layout::Agent && map.is_none();
        let agent = self.layout != Layout::Code && map.is_none();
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
            .on_action(cx.listener(|_, Run(command): &Run, window, cx| {
                // A menu gives the focus back when it closes, so this comes after.
                let command = *command;
                cx.defer_in(window, move |this, window, cx| {
                    this.run(command, window, cx)
                });
            }))
            .on_action(cx.listener(|this, choose: &ChooseMode, window, cx| {
                this.choose_mode(choose, window, cx);
            }))
            .on_action(
                cx.listener(|_, OpenRecent(folder): &OpenRecent, window, cx| {
                    // As above.
                    let folder = folder.clone();
                    cx.defer_in(window, move |this, window, cx| {
                        this.open_recent(folder, window, cx)
                    });
                }),
            )
            .on_action(cx.listener(|this, choose: &ChooseDebugger, window, cx| {
                let ChooseDebugger { language, debugger } = choose.clone();
                this.choose_debugger(language, debugger, window, cx);
            }))
            .key_context("Window")
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(|this, _, window, cx| this.run(Command::Back, window, cx)),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(|this, _, window, cx| this.run(Command::Forward, window, cx)),
            )
            .on_action(|_: &gpui_component::input::Copy, window, cx| {
                let text = TextSelection::selected_text(window, cx);
                if text.trim().is_empty() {
                    cx.propagate();
                } else {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.trim().to_owned()));
                }
            })
            // Follows the mouse while text outside the code is being selected.
            .child(TextSelectionLayer)
            .child(self.toolbar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .on_drag_move(cx.listener(|this, event, _, cx| {
                        this.drag_edge(&[Edge::Files, Edge::Agent], event, cx);
                    }))
                    .when_some(map, |row, map| {
                        row.child(self.icon_bar(cx))
                            .child(div().flex_1().min_w_0().h_full().child(map))
                    })
                    .when(code, |row| {
                        let panel = self.sidebar.then(|| self.changes_panel(files_width, cx));
                        let files = div()
                            .track_focus(&self.files_focus)
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .child(self.icon_bar(cx))
                            .children(panel);
                        row.child(
                            files.child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .flex()
                                    .flex_col()
                                    .bg(rgb(theme::EDITOR))
                                    .on_drag_move(cx.listener(|this, event, _, cx| {
                                        this.drag_edge(&[Edge::Output], event, cx);
                                    }))
                                    .child(self.tab_strip(cx))
                                    .child(self.main_pane(window, cx))
                                    .children(self.output_panel(cx)),
                            ),
                        )
                    })
                    // The only list that is about the chats too.
                    .when(
                        agent && !code && self.sidebar && self.panel == Files::Queue,
                        |row| row.child(self.changes_panel(files_width, cx)),
                    )
                    .when(agent, |row| {
                        row.child(
                            div()
                                .track_focus(&self.chats.focus)
                                .relative()
                                .map(|chats| match code {
                                    true => chats.flex_none().w(agent_width),
                                    false => chats.flex_1().min_w_0(),
                                })
                                .h_full()
                                .flex()
                                .flex_col()
                                .bg(rgb(theme::EDITOR))
                                .border_l_1()
                                .border_color(rgb(theme::BORDER))
                                .child(self.chat_strip(cx))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_h_0()
                                        .child(sized_first(self.chats.current().clone())),
                                )
                                .children(code.then(|| self.edge(Edge::Agent, cx))),
                        )
                    }),
            )
            .child(self.status_bar(cx))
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
    let root = repository.root();
    let name = root.file_name().unwrap_or(root.as_os_str());
    format!("{} - Verso", name.to_string_lossy())
}

/// Menu items that are about where a file is.
pub(crate) fn path_items(menu: PopupMenu, path: String, full: Option<PathBuf>) -> PopupMenu {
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

/// An icon from the set that is used everywhere. Text beside one looks right
/// with an icon a little larger than its letters.
pub(crate) fn icon(name: &str, size: f32, colour: theme::Color) -> gpui::Svg {
    svg()
        .path(format!("icons/{name}.svg"))
        .flex_none()
        .size(ui(size))
        .text_color(rgb(colour))
}

/// Shows whether what is below a row can be seen.
pub(crate) fn fold_icon(open: bool) -> gpui::Svg {
    let name = if open {
        "chevron-down"
    } else {
        "chevron-right"
    };
    icon(name, 14., theme::LINE_NUMBER)
}

pub(crate) fn file_icon(name: &str) -> gpui::Svg {
    let extension = match name {
        "CMakeLists.txt" | "Makefile" | "Dockerfile" | "Containerfile" => "cmake",
        _ => name.rsplit_once('.').map_or("", |(_, extension)| extension),
    };
    let (name, color) = match extension.to_ascii_lowercase().as_str() {
        "rs" | "c" | "cc" | "cpp" | "cxx" | "py" | "js" | "ts" | "tsx" | "jsx" | "go" | "java"
        | "cs" | "swift" | "kt" | "kts" | "lua" | "rb" | "zig" | "php" | "sql" | "proto"
        | "mjs" | "cjs" | "wgsl" | "wesl" | "glsl" | "vert" | "frag" | "geom" | "tesc" | "tese"
        | "comp" | "hlsl" | "hlsli" | "slang" | "metal" => ("file-code", theme::ACCENT),
        "h" | "hh" | "hpp" | "hxx" | "inl" | "ipp" => ("file-code", theme::KEYWORD),
        "html" | "htm" | "css" | "scss" | "xml" | "vue" | "svelte" => ("file-code", theme::REMOVED),
        "json" | "toml" | "yaml" | "yml" | "ini" | "cmake" | "mk" => {
            ("file-braces", theme::LITERAL)
        }
        "md" | "txt" | "rst" => ("file-text", theme::TYPE),
        "sh" | "bash" | "bat" | "ps1" | "zsh" | "fish" => ("file-terminal", theme::ADDED),
        "png" | "jpg" | "jpeg" | "gif" | "svg" | "webp" | "ico" => ("file-image", theme::ADDED),
        "bmp" | "tif" | "tiff" | "tga" | "qoi" | "hdr" | "exr" => ("file-image", theme::ADDED),
        "pdf" => ("file-text", theme::REMOVED),
        "mp3" | "wav" | "flac" | "ogg" | "opus" | "m4a" => ("file-headphone", theme::KEYWORD),
        "mp4" | "webm" | "mov" | "mkv" => ("file-video-camera", theme::KEYWORD),
        "stl" | "obj" | "glb" | "gltf" | "ply" | "3mf" | "step" | "stp" | "iges" | "igs" => {
            ("file-box", theme::LITERAL)
        }
        "vers" => ("house", theme::LITERAL),
        "lock" => ("file-lock", theme::LINE_NUMBER),
        _ if name.starts_with('.') => ("file-cog", theme::LINE_NUMBER),
        _ => ("file", theme::LINE_NUMBER),
    };
    icon(name, 15., color)
}

/// The scrolled part of a row of tabs.
#[derive(Default)]
pub(crate) struct TabStrip {
    scroll: ScrollHandle,
    shown: Option<((usize, usize), Room)>,
}

pub(crate) type Room = (Frame, Pixels);

impl TabStrip {
    /// `shown` is the current tab, and how many there are.
    pub fn draw(
        &mut self,
        id: &'static str,
        shown: (usize, usize),
        room: Room,
        tabs: Vec<AnyElement>,
    ) -> gpui::Div {
        if self.shown != Some((shown, room)) {
            self.shown = Some((shown, room));
            self.scroll.scroll_to_item(shown.0);
        }
        let tabs = div()
            .id(id)
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .overflow_x_scroll()
            .track_scroll(&self.scroll)
            .children(tabs);
        div()
            .h(ui(32.))
            .w_full()
            .flex_none()
            .flex()
            .bg(rgb(theme::PANEL))
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .child(tabs)
    }
}

/// The tab under the mouse shows its button to close it.
const TAB: &str = "tab";

pub(crate) fn tab(
    id: ElementId,
    label: impl IntoElement,
    icon: impl IntoElement,
    on: bool,
) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .h_full()
        .flex_none()
        .pl(ui(12.))
        .pr(ui(8.))
        .flex()
        .items_center()
        .cursor_pointer()
        .group(TAB)
        .text_color(rgb(if on { theme::TEXT } else { theme::MUTED }))
        .when(!on, |tab| {
            tab.hover(|style| style.bg(rgb(theme::HOVERED)).text_color(rgb(theme::TEXT)))
        })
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
        .child(icon)
        .child(label)
}

fn tab_icon(name: &str) -> gpui::Svg {
    icon(name, 15., theme::LINE_NUMBER).mr(ui(6.))
}

/// Closes a tab. It keeps its place while it cannot be seen, so that tabs do
/// not change their width under the mouse.
pub(crate) fn close_button(on: bool, unsaved: bool) -> Stateful<gpui::Div> {
    let mark = match unsaved {
        true => div()
            .size(ui(8.))
            .rounded_full()
            .bg(rgb(theme::PARTIAL))
            .into_any_element(),
        false => icon("x", 13., theme::MUTED).into_any_element(),
    };
    let button = div()
        .id("close")
        .ml(ui(4.))
        .size(ui(18.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(3.))
        .hover(|style| style.bg(rgb(theme::PRESSED)))
        .when(!on && !unsaved, |button| {
            button
                .opacity(0.)
                .group_hover(TAB, |style| style.opacity(1.))
        })
        .child(mark);
    hint(button, Command::CloseTab)
}

/// Names a button's command and its shortcut when the mouse rests on it.
pub(crate) fn hint(button: Stateful<gpui::Div>, command: Command) -> Stateful<gpui::Div> {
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

/// A button that shows an icon, and its command when the mouse rests on it.
pub(crate) fn command_icon(
    icon: &'static str,
    command: Command,
    on: bool,
    cx: &mut Context<VersoWindow>,
) -> Stateful<gpui::Div> {
    hint(icon_segment(command.id(), icon, on), command)
        .on_click(cx.listener(move |this, _, window, cx| this.run(command, window, cx)))
}

pub(crate) fn icon_segment(id: &'static str, icon: &'static str, on: bool) -> Stateful<gpui::Div> {
    let colour = if on { theme::TEXT } else { theme::MUTED };
    div()
        .id(id)
        .debug_selector(move || id.into())
        .h(ui(24.))
        .px(ui(8.))
        .flex()
        .flex_none()
        .items_center()
        .cursor_pointer()
        .hover(|style| style.bg(rgb(theme::HOVERED)))
        .when(on, |button| button.bg(rgb(theme::PRESSED)))
        .child(self::icon(icon, 16., colour))
}

/// A frame around segments. Those are known by their labels, and of two things
/// known by the same name only one can be clicked. So each frame has a name too.
#[track_caller]
pub(crate) fn segments() -> Stateful<gpui::Div> {
    div()
        .id(ElementId::CodeLocation(*std::panic::Location::caller()))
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
        // A selected row stays marked under the mouse.
        .hover(move |style| {
            style.bg(rgb(if selected {
                theme::SELECTED
            } else {
                theme::HOVERED
            }))
        })
        .when(selected, |row| row.bg(rgb(theme::SELECTED)))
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

/// Fills the space there is, and only then lays out the content in it.
///
/// Rows ask what is in them how narrow it can be. A text field that grows wraps
/// all of its text to find out, which takes most of a second for a long one.
fn sized_first(content: impl IntoElement) -> impl IntoElement {
    let mut content = content.into_any_element();
    let place = move |bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App| {
        content.prepaint_as_root(bounds.origin, bounds.size.into(), window, cx);
        content
    };
    canvas(place, |_, mut content, window, cx| {
        content.paint(window, cx)
    })
    .size_full()
}

/// A notice in place of the code. The code may still have the focus, and what is
/// not drawn gets no commands, neither from the keys nor from a menu.
pub(crate) fn focused_notice(
    text: impl Into<SharedString>,
    focus: &FocusHandle,
) -> impl IntoElement {
    div().size_full().track_focus(focus).child(notice(text))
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
    if file.git == GitState::Conflicted {
        let conflict = div().text_color(rgb(theme::REMOVED)).child("conflict");
        return count.child(conflict);
    }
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
impl VersoWindow {
    pub(crate) fn settings_page(&self) -> Option<Entity<SettingsPage>> {
        self.settings.clone()
    }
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
    fn ignored_files_are_shown_on_request(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        std::fs::write(root.join(".gitignore"), "build/\nown.json\n").unwrap();
        std::fs::write(root.join("own.json"), "{}\n").unwrap();
        std::fs::create_dir_all(root.join("build/deep")).unwrap();
        std::fs::write(root.join("build/deep/x.txt"), "x\n").unwrap();
        let (view, cx) = open(root, ["old\n", "new\n"], cx);
        let refresh = |cx: &mut VisualTestContext| {
            cx.executor().advance_clock(REFRESH);
            settle(cx);
        };
        let rows = |cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| {
                let rows = view.tree.iter().map(|row| match row {
                    TreeRow::Folder { path, .. } => path.to_string(),
                    TreeRow::File { path, .. } => path.to_string(),
                    TreeRow::Name { .. } => unreachable!(),
                });
                rows.collect::<Vec<_>>()
            })
        };
        let own = RepoPath::new("own.json");
        view.update(cx, |view, cx| view.show_files(Files::All, cx));
        settle(cx);
        assert_eq!(rows(cx), [".gitignore", "a.txt"]);

        let button = cx
            .debug_bounds("toggle-ignored")
            .expect("there is a button");
        cx.simulate_click(button.center(), Default::default());
        settle(cx);
        assert_eq!(rows(cx), ["build/", ".gitignore", "a.txt", "own.json"]);
        for folder in ["build/", "build/deep/"] {
            view.update(cx, |view, cx| view.toggle_folder(folder.into(), cx));
            settle(cx);
        }
        let all = [
            "build/",
            "build/deep/",
            "build/deep/x.txt",
            ".gitignore",
            "a.txt",
            "own.json",
        ];
        assert_eq!(rows(cx), all);

        view.update(cx, |view, cx| view.open_path(&own, cx));
        settle(cx);
        // It can be edited, and follows what others write.
        std::fs::write(root.join("a.txt"), "newer\n").unwrap();
        std::fs::write(root.join("own.json"), "{ \"a\": 1 }\n").unwrap();
        refresh(cx);
        assert_eq!(rows(cx), all);
        view.read_with(cx, |view, _| {
            assert_eq!(view.file().unwrap().path, own);
            let document = view.code().document().unwrap();
            assert!(document.editable);
            assert_eq!(document.after.buffer.text().to_string(), "{ \"a\": 1 }\n");
        });

        view.update_in(cx, |view, window, cx| {
            view.run(Command::ToggleIgnored, window, cx);
        });
        refresh(cx);
        assert_eq!(rows(cx), [".gitignore", "a.txt"]);
        view.read_with(cx, |view, _| assert_eq!(view.file().unwrap().path, own));
        std::fs::remove_file(root.join("own.json")).unwrap();
        refresh(cx);
        view.read_with(cx, |view, _| {
            assert!(view.tabs.iter().all(|t| t.file.path != own))
        });
    }

    #[gpui::test]
    fn the_current_tab_stays_in_view(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        for index in 0..12 {
            let name = format!("a_file_with_a_long_name_{index:02}.txt");
            std::fs::write(directory.path().join(name), "text\n").unwrap();
        }
        let (view, cx) = open(directory.path(), ["a\n", "b\n"], cx);
        let in_view = |cx: &mut gpui::VisualTestContext| {
            settle(cx);
            view.read_with(cx, |view, _| {
                let scroll = &view.strip.scroll;
                let tab = scroll.bounds_for_item(view.current).unwrap();
                let (left, room) = (tab.left() + scroll.offset().x, scroll.bounds());
                assert!(left >= room.left() && left + tab.size.width <= room.right());
            });
        };
        view.update_in(cx, |view, window, cx| {
            view.run(Command::LayoutCode, window, cx);
            for index in 0..12 {
                let name = format!("a_file_with_a_long_name_{index:02}.txt");
                view.open_path(&RepoPath::new(name.as_str()), cx);
            }
            assert_eq!(view.tabs.len(), 13);
        });
        in_view(cx);
        // There is less room beside the agent.
        for command in [Command::LayoutBoth, Command::LayoutCode] {
            view.update_in(cx, |view, window, cx| view.run(command, window, cx));
            in_view(cx);
        }
        view.update(cx, |view, cx| {
            view.current = 0;
            cx.notify();
        });
        in_view(cx);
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
    fn the_mark_in_the_popup_follows_the_mouse(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        for name in ["b.txt", "c.txt", "d.txt"] {
            std::fs::write(directory.path().join(name), "").unwrap();
        }
        let (view, cx) = open(directory.path(), ["old\n", "new\n"], cx);
        // Rows are not as high as they were meant to be then.
        cx.update(|window, _| window.set_scale_factor(1.25));
        cx.simulate_keystrokes("ctrl-p");
        settle(cx);
        let row = cx.debug_bounds("result-2").unwrap().center();
        cx.simulate_mouse_move(row, None, gpui::Modifiers::default());
        // What is marked is what opens, however it was marked.
        cx.simulate_keystrokes("down enter");
        settle(cx);
        view.read_with(cx, |view, _| {
            assert_eq!(view.file().unwrap().path.to_string(), "d.txt");
        });
    }

    #[gpui::test]
    fn commands_work_where_no_text_is_shown(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("sound.wav"), b"RIFF\0\0\0\0WAVE").unwrap();
        let picture = image::RgbaImage::new(4, 4);
        picture.save(directory.path().join("dot.png")).unwrap();
        let (view, cx) = open(directory.path(), ["old\n", "new\n"], cx);
        view.update(cx, |view, cx| {
            view.open_path(&RepoPath::new("sound.wav"), cx)
        });
        settle(cx);
        let popup_opens = |cx: &mut gpui::VisualTestContext| {
            assert!(cx.update(|window, cx| view.read(cx).code_focus.is_focused(window)));
            for command in [Command::GoToFile, Command::DebugTask, Command::ChooseTask] {
                cx.dispatch_action(Run(command));
                settle(cx);
                let has_focus = cx.update(|window, cx| {
                    let popup = view.read(cx).palette.as_ref();
                    popup.is_some_and(|(popup, _)| popup.read(cx).has_focus(window, cx))
                });
                assert!(has_focus, "{command:?}");
                cx.simulate_keystrokes("escape");
                settle(cx);
                view.read_with(cx, |view, _| assert!(view.palette.is_none(), "{command:?}"));
                cx.update(|window, cx| view.read(cx).code_focus.clone().focus(window, cx));
                settle(cx);
            }
        };
        popup_opens(cx);
        view.update(cx, |view, cx| view.open_path(&RepoPath::new("dot.png"), cx));
        settle(cx);
        popup_opens(cx);
        while view.read_with(cx, |view, _| !view.tabs.is_empty()) {
            cx.dispatch_action(Run(Command::CloseTab));
            settle(cx);
        }
        cx.update(|window, cx| view.read(cx).code_focus.clone().focus(window, cx));
        settle(cx);
        popup_opens(cx);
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
    fn the_popup_keeps_the_focus_when_a_menu_opened_it(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("other.rs"), "").unwrap();
        let (view, cx) = open(directory.path(), ["old\n", "new\n"], cx);
        view.update_in(cx, |view, window, cx| {
            view.run(Command::LayoutBoth, window, cx);
            let agent = view.agent().clone();
            agent.update(cx, |agent, cx| agent.focus(window, cx));
        });
        settle(cx);
        let menu = gpui::point(gpui::px(24.), gpui::px(18.));
        cx.simulate_click(menu, gpui::Modifiers::default());
        settle(cx);
        // The last menu, which is about going somewhere, is before the first.
        cx.simulate_keystrokes("left");
        settle(cx);
        cx.simulate_keystrokes("down enter");
        settle(cx);
        view.read_with(cx, |view, _| assert!(view.palette.is_some()));
        cx.simulate_input("other");
        settle(cx);
        cx.simulate_keystrokes("enter");
        settle(cx);
        view.read_with(cx, |view, _| {
            assert!(view.palette.is_none());
            assert_eq!(view.file().unwrap().path.to_string(), "other.rs");
        });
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
            |cx: &mut VisualTestContext| cx.update(|_, cx| Command::GoToFile.shortcut(cx));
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

    #[gpui::test]
    fn review_marks_follow_the_code_and_not_its_line_numbers(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("a.rs");
        let function =
            |name: &str, body: &str| format!("fn {name}() {{\n    {body}\n    end();\n}}\n\n");
        let text = |a: &str, b: &str| function("a", a) + &function("b", b);
        std::fs::write(&path, text("one();", "one();")).unwrap();
        let (view, cx) = open(directory.path(), ["same\n", "same\n"], cx);
        let refresh = |cx: &mut VisualTestContext| {
            cx.executor().advance_clock(REFRESH);
            settle(cx);
        };
        let marked = |cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| {
                let changes = &view.code().document().unwrap().changes;
                let marked =
                    |c: &crate::document::Change| view.reviewed.contains(c.fingerprint.unwrap());
                let file = view.reviewed.contains(view.file().unwrap().fingerprint());
                (changes.iter().map(marked).collect::<Vec<_>>(), file)
            })
        };
        std::fs::write(&path, text("two();", "two();")).unwrap();
        refresh(cx);
        view.update(cx, |view, cx| view.open_path(&RepoPath::new("a.rs"), cx));
        settle(cx);
        cx.simulate_keystrokes("alt-r");
        assert_eq!(marked(cx), (vec![true, false], false));
        view.read_with(cx, |view, _| assert_eq!(view.code().current, 1));
        cx.simulate_keystrokes("alt-r");
        assert_eq!(marked(cx), (vec![true, true], true));

        // Lines above move both, and an edit to one function opens only that.
        let edited = text("two();", "two();\n    more();");
        std::fs::write(&path, format!("// new\n\n{edited}")).unwrap();
        refresh(cx);
        assert_eq!(marked(cx), (vec![false, true, false], false));
    }
}
