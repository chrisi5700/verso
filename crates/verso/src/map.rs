//! The map of branches, with the worktrees as tiles below it.

mod combine;
mod doing;
mod git;
mod pulls;

use self::doing::what;
use crate::branches::{Branches, Known, Merge, Node, Rewritten, Tree, ago, short};
use crate::command::Command;
use crate::map_layout::{Layout, MOST_LETTERS, Side, Spot, Spur, spread};
use crate::no_git;
use crate::project::{Whole, short as short_name};
use crate::queue_panel;
use crate::theme::{self, rgb, ui};
use crate::window::{count, ellipsis, icon, muted, notice, segment, segments};
use gpui::{
    Anchor, AnyElement, App, ClickEvent, Context, Div, Entity, EventEmitter, FontWeight,
    MouseButton, MouseDownEvent, MouseMoveEvent, PathBuilder, PinchEvent, Pixels, Point,
    PromptLevel, Render, ScrollEvent, SharedString, Stateful, Subscription, Task, WeakEntity,
    Window, canvas, div, point, prelude::*, px,
};
use gpui_component::button::Button;
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_component::tooltip::Tooltip;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use verso_core::RepoPath;
use verso_git::{Body, Commit, LineOrigin, NoGit, Oid, Repository};
use verso_worktree::{Start, Target};

/// How often the repository is read again while the map is on screen.
const REFRESH: Duration = Duration::from_secs(3);
/// Branches without a commit for longer than this are left out at first.
const DAYS: u32 = 14;
/// Why a worktree has to be left alone, if that is an agent.
pub(crate) const AGENT_WORKING: &str = "Agent working";
/// Files listed on a tile.
const MOST_FILES: usize = 3;

/// Messages about what went well go away by themselves after this long.
const MESSAGE_STAYS: Duration = Duration::from_secs(30);
/// How far the map can be zoomed out and in.
const ZOOM: std::ops::RangeInclusive<f32> = 0.3..=3.;
/// How much of the map stays in view, however far it is moved.
const STAYS: f32 = 90.;

const TILE: &str = "tile";
const SIDE_WIDTH: f32 = 420.;
const TOP_HEIGHT: f32 = 40.;
const TILES_HEIGHT: f32 = 214.;
/// The menu, the status bar and the strip of icons around the map.
const AROUND: (f32, f32) = (44., 60.);

pub(crate) enum MapEvent {
    /// Go to a worktree, and to a file in it.
    Go(PathBuf, Option<RepoPath>),
    /// Something else is checked out in a worktree, or it is gone.
    Changed(PathBuf),
    Removed(PathBuf),
    /// Go to a worktree and show the changes of its branch.
    Review(PathBuf),
    /// Show the changes of a branch that is not checked out.
    Look(Whole),
    /// Show what a commit changed, and a file in it.
    Commit(Commit, Option<RepoPath>),
    /// Write this to the agent of a worktree.
    Ask(PathBuf, String),
    /// Make a repository of the folder.
    MakeRepository,
}

impl EventEmitter<MapEvent> for MapView {}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Pull,
    Uncommitted,
    Commits,
}

/// How the circle of a branch is filled and what surrounds it, which tells
/// whether there is a pull request for it.
const OPEN: (theme::Color, theme::Color) = (theme::ACCENT, theme::ACCENT);
const DRAFT: (theme::Color, theme::Color) = (theme::SELECTED, theme::ACCENT);
const NO_PULL: (theme::Color, theme::Color) = (theme::EDITOR, theme::LINK);

/// What the lower end of the side panel asks for.
enum Sheet {
    Closed,
    /// Which worktree to check the branch out in.
    Where,
    New(NewTree),
    Branch(git::NewBranch),
    Rename(git::Rename),
    Commit(git::NewCommit),
    Write(pulls::Writing),
    Merge(verso_github::Method),
    /// How to combine the commits here with those on the remote.
    Combine,
}

struct NewTree {
    /// Whether to make a branch as well.
    branch: bool,
    name: Entity<InputState>,
    folder: Entity<InputState>,
    /// Set once the reader has typed a folder.
    own_folder: bool,
    /// The submodules it will have, once they are known, and whether to get
    /// them.
    submodules: Vec<String>,
    fill: bool,
    _reading: Task<()>,
    _events: [Subscription; 2],
}

struct Message {
    text: SharedString,
    failed: bool,
    undo: Option<git::Undo>,
    /// Takes the message away. It begins when the message is first drawn.
    leaving: Option<Task<()>>,
}

/// Why the branches could not be read.
enum Trouble {
    NoGit(NoGit),
    Other(verso_git::Error),
}

/// Lines added and removed in a file.
type FileLines = (RepoPath, Option<(usize, usize)>);

pub(crate) struct MapView {
    repository: Arc<Repository>,
    known: Arc<Known>,
    branches: Option<Branches>,
    labels: Vec<(String, String)>,
    layout: Layout,
    /// How much room it had when it was drawn last.
    room: (f32, f32),
    problem: Option<SharedString>,
    no_git: Option<NoGit>,
    days: Entity<InputState>,
    find: Entity<InputState>,
    pub(crate) pulls: pulls::Pulls,
    selected: Option<String>,
    /// To be selected once it exists.
    wanted: Option<String>,
    /// Waits until the repository was read, and then until the next frame.
    pending: Option<Command>,
    ready: Option<Command>,
    part: Part,
    /// The commit whose files are listed.
    commit: Option<Oid>,
    files: HashMap<Oid, Option<Vec<FileLines>>>,
    sheet: Sheet,
    fetched: combine::Fetched,
    message: Option<Message>,
    /// What Git is changing.
    doing: Option<doing::Doing>,
    /// The worktree that is being opened.
    opening: Option<PathBuf>,
    /// How far the reader has moved the map.
    moved: Point<Pixels>,
    moving: Option<Point<Pixels>>,
    zoom: f32,
    /// Where the map was drawn last.
    corner: Rc<Cell<Point<Pixels>>>,
    /// The branch being dragged to a worktree.
    dragged: Option<String>,
    /// The worktree this window shows.
    here: PathBuf,
    /// Worktrees that must be left alone, and why.
    occupied: HashMap<PathBuf, &'static str>,
    /// What agents did there that the reader has not seen.
    news: HashMap<PathBuf, &'static str>,
    reading: Task<()>,
    /// Whether it was drawn since the repository was last read. If not, it is
    /// not on screen, and nothing is read until it is again.
    drawn: bool,
    asleep: bool,
    _events: [Subscription; 2],
}

/// A branch on its way to a worktree.
struct Dragged(String);

pub(crate) struct DraggedLabel(pub String);

impl Render for DraggedLabel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_3()
            .py_1()
            .rounded(px(4.))
            .bg(rgb(theme::TEXT))
            .text_color(rgb(theme::EDITOR))
            .font_family(theme::code_font())
            .text_size(ui(13.))
            .child(self.0.clone())
    }
}

impl MapView {
    pub fn new(repository: Arc<Repository>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let days = cx.new(|cx| InputState::new(window, cx).default_value(DAYS.to_string()));
        let find = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Find branch, commit, person or file")
        });
        let events = [
            cx.subscribe(&days, |this, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.follow(cx);
                }
            }),
            cx.subscribe(&find, |_, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
        ];
        Self {
            here: repository.root().to_owned(),
            pulls: pulls::Pulls::new(&repository, cx),
            repository,
            known: Arc::default(),
            branches: None,
            labels: Vec::new(),
            layout: Layout::default(),
            room: (1000., 600.),
            problem: None,
            no_git: None,
            days,
            find,
            selected: None,
            wanted: None,
            pending: None,
            ready: None,
            part: Part::Commits,
            commit: None,
            files: HashMap::new(),
            sheet: Sheet::Closed,
            fetched: combine::Fetched::default(),
            message: None,
            doing: None,
            opening: None,
            moved: Point::default(),
            moving: None,
            zoom: 1.,
            corner: Rc::default(),
            dragged: None,
            occupied: HashMap::new(),
            news: HashMap::new(),
            reading: Task::ready(()),
            drawn: false,
            asleep: true,
            _events: events,
        }
    }

    /// Tells it which worktree the window shows and which are in use.
    pub fn set_here(
        &mut self,
        here: PathBuf,
        occupied: HashMap<PathBuf, &'static str>,
        cx: &mut Context<Self>,
    ) {
        if self.here != here {
            let trees = self.branches.iter().flat_map(|branches| &branches.trees);
            let tree = trees.into_iter().find(|tree| tree.path == here);
            let branch = tree.and_then(|tree| tree.branch.clone());
            self.here = here;
            if let Some(branch) = branch {
                self.select(&branch, Part::Uncommitted, cx);
            }
            cx.notify();
        }
        if self.occupied != occupied {
            self.occupied = occupied;
            cx.notify();
        }
    }

    /// Tells it what agents did in the worktrees that the reader has not seen.
    pub fn set_news(&mut self, news: HashMap<PathBuf, &'static str>, cx: &mut Context<Self>) {
        if self.news != news {
            self.news = news;
            cx.notify();
        }
    }

    /// Reads the repository now, and regularly while the map is on screen.
    pub(crate) fn follow(&mut self, cx: &mut Context<Self>) {
        self.asleep = false;
        self.recall_pulls(cx);
        let days = self.days.read(cx).value().trim().parse().unwrap_or(0);
        let (repository, known) = (self.repository.clone(), self.known.clone());
        self.reading = cx.spawn(async move |this, cx| {
            loop {
                let started = Instant::now();
                let now = this.read_with(cx, |this, _| {
                    (this.room, this.pulls.links(), this.pulls.numbers())
                });
                let Ok((room, links, numbers)) = now else {
                    return;
                };
                let (repository, known) = (repository.clone(), known.clone());
                let read = cx.background_executor().spawn(async move {
                    if let Some(why) = repository.no_git() {
                        return Err(Trouble::NoGit(why));
                    }
                    let read = Branches::read(&repository, days, &known, &links);
                    read.map(|branches| {
                        let labels: Vec<_> = (0..branches.nodes.len())
                            .map(|index| {
                                let (name, note) = label(&branches, index);
                                let number = numbers.get(&branches.nodes[index].name);
                                let number =
                                    number.map_or(String::new(), |n| format!("#{n} \u{b7} "));
                                (name, number + &note)
                            })
                            .collect();
                        let layout = Layout::new(&branches, &labels, room);
                        (branches, labels, layout)
                    })
                    .map_err(Trouble::Other)
                });
                let read = read.await;
                let shown = this.update(cx, |this, cx| {
                    this.no_git = None;
                    match read {
                        Err(Trouble::NoGit(why)) => {
                            this.no_git = Some(why);
                            this.branches = None;
                            // It would come as a surprise later.
                            this.pending = None;
                        }
                        Ok((branches, labels, layout)) => {
                            this.problem = None;
                            this.labels = labels;
                            this.layout = layout;
                            this.show(branches);
                            this.settle();
                            this.ready = this.pending.take().or(this.ready.take());
                        }
                        Err(Trouble::Other(error)) => this.problem = Some(error.to_string().into()),
                    }
                    this.ask_hub(false, cx);
                    this.fetch_quietly(cx);
                    this.drawn = false;
                    cx.notify();
                });
                if shown.is_err() {
                    return;
                }
                // Never spend more than a part of the time on this.
                let pause = REFRESH.max(started.elapsed() * 5);
                cx.background_executor().timer(pause).await;
                let drawn = this.update(cx, |this, _| {
                    this.asleep = !this.drawn;
                    this.drawn
                });
                if !drawn.unwrap_or(false) {
                    return;
                }
            }
        });
    }

    fn show(&mut self, branches: Branches) {
        // It is not there if it could not be made.
        let busy = self.is_busy();
        if let Some(name) = self.wanted.take_if(|_| !busy)
            && branches.named(&name).is_some()
        {
            self.selected = Some(name);
        }
        let gone = |name: &String| branches.named(name).is_none();
        if self.selected.as_ref().is_none_or(gone) {
            let here = branches.trees.iter().find(|tree| tree.path == self.here);
            let branch = here.and_then(|tree| tree.branch.clone());
            let first = branches.nodes.first().map(|node| node.name.clone());
            self.selected = branch.filter(|name| !gone(name)).or(first);
            self.part = Part::Uncommitted;
        }
        self.branches = Some(branches);
    }

    /// Whether what it shows is about a worktree.
    pub fn has_tree(&self, path: &Path) -> bool {
        let trees = self.branches.iter().flat_map(|branches| &branches.trees);
        trees.into_iter().any(|tree| tree.path == path)
    }

    #[cfg(test)]
    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    fn node(&self) -> Option<(usize, &Node)> {
        let branches = self.branches.as_ref()?;
        let index = branches.named(self.selected.as_ref()?)?;
        Some((index, &branches.nodes[index]))
    }

    fn select(&mut self, name: &str, part: Part, cx: &mut Context<Self>) {
        self.selected = Some(name.to_owned());
        self.part = part;
        self.commit = None;
        self.sheet = Sheet::Closed;
        self.read_details(false, cx);
        cx.notify();
    }

    /// Why a branch cannot be checked out in a worktree, if so.
    fn refusal(&self, branch: &str, tree: &Tree) -> Option<String> {
        let holder = self.branches.as_ref()?.tree_with(branch);
        match holder {
            Some(holder) if holder.path == tree.path => Some("Already here".into()),
            Some(holder) => Some(format!("Already in {}", holder.name)),
            None => self.in_use(tree),
        }
    }

    /// Why a worktree has to stay as it is, if so.
    fn in_use(&self, tree: &Tree) -> Option<String> {
        if let Some(why) = self.occupied.get(&tree.path) {
            return Some((*why).into());
        }
        match tree {
            Tree { missing: true, .. } => Some("Its folder is gone".into()),
            Tree { problem, .. } if problem.is_some() => problem.clone(),
            Tree { files, .. } if !files.is_empty() => Some(uncommitted(files.len())),
            _ => None,
        }
    }

    fn target(&self, node: &Node) -> Target {
        match &node.remote {
            Some(remote) if !node.local => Target::Remote {
                remote: remote.clone(),
                name: node.name.clone(),
            },
            _ => Target::Branch(node.name.clone()),
        }
    }

    fn say(&mut self, text: impl Into<SharedString>, failed: bool) {
        self.message = Some(Message {
            text: text.into(),
            failed,
            undo: None,
            leaving: None,
        });
    }

    /// Has a message about what went well leave after a while. One about a
    /// failure waits for the reader.
    fn let_message_go(&mut self, cx: &mut Context<Self>) {
        let Some(message) = &mut self.message else {
            return;
        };
        if message.failed || message.leaving.is_some() {
            return;
        }
        // Another message drops this task with the one it belongs to.
        message.leaving = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(MESSAGE_STAYS).await;
            // Fails only if the window has closed.
            let _ = this.update(cx, |this, cx| {
                this.message = None;
                cx.notify();
            });
        }));
    }

    pub(crate) fn check_out(&mut self, branch: &str, path: &Path, cx: &mut Context<Self>) {
        let Some(branches) = &self.branches else {
            return;
        };
        let tree = branches.trees.iter().find(|tree| tree.path == path);
        let node = branches.named(branch).map(|index| &branches.nodes[index]);
        let Some((tree, node)) = tree.zip(node) else {
            return;
        };
        if let Some(why) = self.refusal(branch, tree) {
            let text = format!("{} stays as it is. {why}.", tree.name);
            self.say(text, true);
            cx.notify();
            return;
        }
        let before = match (&tree.branch, &tree.head) {
            (Some(branch), _) => Some(Target::Branch(branch.clone())),
            (None, head) => head.as_ref().map(|head| Target::Commit(head.to_string())),
        };
        let target = self.target(node);
        let text = format!("{} is on {branch} now.", tree.name);
        self.selected = Some(branch.to_owned());
        self.sheet = Sheet::Closed;
        self.switch(path.to_owned(), target, text, before, cx);
    }

    fn switch(
        &mut self,
        path: PathBuf,
        target: Target,
        text: String,
        before: Option<Target>,
        cx: &mut Context<Self>,
    ) {
        let (tree, now) = (path.clone(), target.clone());
        let work = move |_: &doing::Steps| verso_worktree::check_out(&tree, &target);
        let name = match &now {
            Target::Branch(name) | Target::Remote { name, .. } => name.clone(),
            Target::Commit(commit) => commit.get(..8).unwrap_or(commit).to_owned(),
        };
        let what = what(format!("Switching to {}", short(&name)));
        self.change(
            what.to(&name).in_tree(Some(path.clone())),
            work,
            move |this, result, cx| {
                match result {
                    Ok(()) => {
                        this.note_checkout(&path, &now);
                        this.say(text, false);
                        cx.emit(MapEvent::Changed(path.clone()));
                        if let Some(message) = &mut this.message {
                            message.undo = before.map(|before| git::Undo::CheckOut(path, before));
                        }
                    }
                    Err(why) => this.say(why, true),
                };
            },
            cx,
        );
    }

    /// Asks for what a new worktree needs.
    pub(crate) fn start_tree(&mut self, branch: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.select(branch, self.part, cx);
        let taken = self
            .branches
            .as_ref()
            .is_some_and(|branches| branches.tree_with(branch).is_some());
        let folder = self.folder_for(if taken { "" } else { branch });
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("feat/name"));
        let folder = cx.new(|cx| InputState::new(window, cx).default_value(folder));
        let events = [
            cx.subscribe_in(&name, window, |this, name, event, window, cx| match event {
                InputEvent::Change => {
                    let suggestion = this.folder_for(&name.read(cx).value());
                    if let Sheet::New(new) = &this.sheet
                        && !new.own_folder
                    {
                        new.folder.clone().update(cx, |folder, cx| {
                            folder.set_value(suggestion, window, cx);
                        });
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.make_tree(cx),
                _ => {}
            }),
            cx.subscribe(&folder, |this, folder, event, cx| match event {
                InputEvent::Change if folder.read(cx).value().trim().is_empty() => cx.notify(),
                InputEvent::Focus => {
                    if let Sheet::New(new) = &mut this.sheet {
                        new.own_folder = true;
                    }
                }
                InputEvent::PressEnter { .. } => this.make_tree(cx),
                _ => {}
            }),
        ];
        let first = if taken { &name } else { &folder };
        first.update(cx, |input, cx| input.focus(window, cx));
        let tip = self.node().map(|(_, node)| node.tip.to_string());
        let root = self.repository.root().to_owned();
        let read = cx
            .background_executor()
            .spawn(async move { tip.map(|tip| verso_worktree::submodules_at(&root, &tip)) });
        let reading = cx.spawn(async move |this, cx| {
            let found = read.await.unwrap_or_default();
            // Fails only if the window has closed.
            let _ = this.update(cx, |this, cx| {
                if let Sheet::New(new) = &mut this.sheet {
                    new.submodules = found;
                    cx.notify();
                }
            });
        });
        self.sheet = Sheet::New(NewTree {
            // A branch can only be checked out once.
            branch: taken,
            name,
            folder,
            own_folder: false,
            submodules: Vec::new(),
            fill: true,
            _reading: reading,
            _events: events,
        });
        cx.notify();
    }

    /// Where new worktrees go: beside the first one.
    fn beside(&self) -> &Path {
        let first = self.branches.as_ref().and_then(|b| b.trees.first());
        let first = first.map_or(&*self.here, |tree| &*tree.path);
        first.parent().unwrap_or(first)
    }

    /// The name of a folder for a branch.
    fn folder_for(&self, branch: &str) -> String {
        let trees = self.branches.as_ref().map_or(&[][..], |b| &b.trees);
        let first = trees.first().map_or(&*self.here, |tree| &*tree.path);
        let name = first.file_name().unwrap_or_default().to_string_lossy();
        let part = |c: char| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c => c,
        };
        let end: String = short(branch.trim()).chars().map(part).collect();
        let end = if end.is_empty() { "new" } else { &end };
        format!("{name}-{end}")
    }

    pub(crate) fn make_tree(&mut self, cx: &mut Context<Self>) {
        let (Sheet::New(new), Some((_, node))) = (&self.sheet, self.node()) else {
            return;
        };
        let folder = new.folder.read(cx).value().trim().to_owned();
        let name = new.name.read(cx).value().trim().to_owned();
        if folder.is_empty() || new.branch && name.is_empty() {
            return;
        }
        let start = match new.branch {
            true => Start::New {
                name: name.clone(),
                commit: node.tip.to_string(),
            },
            false => Start::Existing(self.target(node)),
        };
        let shown = if new.branch { name } else { node.name.clone() };
        let root = self.repository.root().to_owned();
        // This leaves a full path as it is.
        let folder = self.beside().join(folder);
        let fill = new.fill;
        // The worktree is there even if a submodule cannot be had.
        let work = move |steps: &doing::Steps| {
            verso_worktree::add(&root, &folder, &start)?;
            let filled = fill.then(|| fill_tree(&folder, steps));
            Ok(filled.and_then(Result::err))
        };
        self.change(
            what("Making a worktree").to(&shown),
            work,
            move |this, result, _| match result {
                Ok(problem) => {
                    match problem {
                        None => this.say(format!("{shown} has a worktree now."), false),
                        Some(why) => this.say(
                            format!("{shown} has a worktree now, but not all submodules.\n{why}"),
                            true,
                        ),
                    }
                    this.selected = Some(shown);
                    this.sheet = Sheet::Closed;
                }
                Err(why) => this.say(why, true),
            },
            cx,
        );
    }

    /// Gets the submodules that a worktree does not have yet.
    fn get_submodules(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let tree = path.clone();
        self.change(
            what("Getting the submodules").in_tree(Some(path)),
            move |steps| fill_tree(&tree, steps),
            |this, result, _| match result {
                Ok(0) => this.say("No submodules are missing.", false),
                Ok(filled) => this.say(format!("Got {}.", count(filled, "submodule")), false),
                Err(why) => this.say(why, true),
            },
            cx,
        );
    }

    pub(crate) fn remove_tree(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let name = name.into_owned();
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Remove the worktree {name}?"),
            Some(&format!(
                "This deletes the folder {}, with everything in it that Git ignores, such as \
                 build output. Its branch and all commits stay.",
                path.display()
            )),
            &["Remove", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            // Fails only if the window has closed.
            let _ = this.update(cx, |this, cx| {
                if let Some(why) = this.occupied.get(&path) {
                    this.say(format!("{name} stays. {why}."), true);
                    cx.notify();
                    return;
                }
                // Git does not do it from inside the folder.
                let trees = this.branches.iter().flat_map(|b| &b.trees);
                let first = trees.into_iter().find(|tree| tree.first);
                let Some(root) = first.map(|tree| tree.path.clone()) else {
                    return;
                };
                let folder = path.clone();
                let work = move |_: &doing::Steps| verso_worktree::remove(&root, &folder);
                this.change(
                    what(format!("Removing {name}")).in_tree(Some(path.clone())),
                    work,
                    move |this, result, cx| match result {
                        Ok(()) => {
                            this.say(format!("{name} is gone."), false);
                            cx.emit(MapEvent::Removed(path));
                        }
                        Err(why) => this.say(why, true),
                    },
                    cx,
                );
            });
        })
        .detach();
    }

    /// Shows or hides the files of a commit.
    fn toggle_commit(&mut self, commit: &Commit, cx: &mut Context<Self>) {
        if self.commit.as_ref() == Some(&commit.oid) {
            self.commit = None;
        } else {
            self.commit = Some(commit.oid.clone());
            self.read_files(commit, cx);
        }
        cx.notify();
    }

    fn read_files(&mut self, commit: &Commit, cx: &mut Context<Self>) {
        if self.files.contains_key(&commit.oid) {
            return;
        }
        self.files.insert(commit.oid.clone(), None);
        let (repository, commit) = (self.repository.clone(), commit.clone());
        let oid = commit.oid.clone();
        let read = cx
            .background_executor()
            .spawn(async move { files_in(&repository, &commit) });
        cx.spawn(async move |this, cx| {
            let files = read.await;
            // Fails only if the window has closed.
            let _ = this.update(cx, |this, cx| {
                match files {
                    Ok(files) => drop(this.files.insert(oid, Some(files))),
                    Err(error) => {
                        this.files.remove(&oid);
                        this.commit = None;
                        this.say(error.to_string(), true);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Where the map begins, given the room there is for it.
    fn origin(&mut self, window: &Window) -> Point<Pixels> {
        let room = window.viewport_size();
        let room_x = room.width - ui(AROUND.0 + SIDE_WIDTH);
        let room_y = room.height - ui(AROUND.1 + TOP_HEIGHT + TILES_HEIGHT);
        let scale = f32::from(ui(100.)) / 100.;
        let (across, down) = (f32::from(room_x) / scale, f32::from(room_y) / scale);
        // Messages and what the signs mean are at the bottom.
        self.room = (across - 24., down - 60.);
        let zoom = self.zoom;
        let centre = |room: Pixels, size: f32, moved: &mut Pixels| {
            let size = theme::zoomed(size, zoom);
            let most = ((size + room) / 2. - ui(STAYS)).max(px(0.));
            *moved = (*moved).clamp(-most, most);
            (room - size) / 2. + *moved
        };
        point(
            centre(room_x, self.layout.width, &mut self.moved.x),
            centre(room_y, self.layout.height, &mut self.moved.y),
        )
    }

    /// Zooms so that what is under the mouse stays there.
    fn zoom_by(&mut self, factor: f32, mouse: Point<Pixels>, cx: &mut Context<Self>) {
        let zoom = (self.zoom * factor).clamp(*ZOOM.start(), *ZOOM.end());
        // Without having been moved, the middle of the map is that of the room.
        let (old, new) = (self.zoom, zoom);
        let mouse = mouse - self.corner.get();
        let scale = f32::from(ui(100.)) / 100.;
        // `room` leaves out what the signs at the bottom take.
        let middle = point(
            px((self.room.0 + 24.) * scale / 2.),
            px((self.room.1 + 60.) * scale / 2.),
        );
        let from_middle = mouse - middle - self.moved;
        self.moved += from_middle * (1. - new / old);
        self.zoom = zoom;
        cx.notify();
    }

    /// Which branches the text being looked for is about.
    fn found(&self, cx: &App) -> Option<HashSet<usize>> {
        let text = self.find.read(cx).value().trim().to_lowercase();
        let branches = self.branches.as_ref().filter(|_| !text.is_empty())?;
        let has = |part: &str| part.to_lowercase().contains(&text);
        let found = branches.nodes.iter().enumerate().filter(|(_, node)| {
            let tree = branches.tree_with(&node.name);
            has(&node.name)
                || self.pulls.of(&node.name).is_some_and(|pull| {
                    let number = format!("#{}", pull.number);
                    has(&pull.title) || has(&pull.author) || has(&number)
                })
                || node.commits.iter().any(|c| has(&c.title) || has(&c.author))
                || tree.is_some_and(|tree| {
                    has(&tree.name) || tree.files.iter().any(|(_, path)| has(&path.to_string()))
                })
        });
        Some(found.map(|(index, _)| index).collect())
    }

    /// The selected branch, what it builds on and what builds on it.
    fn line(&self) -> HashSet<usize> {
        let mut line = HashSet::new();
        let (Some(branches), Some((selected, _))) = (&self.branches, self.node()) else {
            return line;
        };
        let mut below = Some(selected);
        while let Some(index) = below {
            line.insert(index);
            below = branches.nodes[index].base;
        }
        if branches.nodes[selected].base.is_some() {
            // What builds on something comes after it.
            for (index, node) in branches.nodes.iter().enumerate().skip(selected) {
                if node
                    .base
                    .is_some_and(|b| b >= selected && line.contains(&b))
                {
                    line.insert(index);
                }
            }
        }
        line
    }

    fn top_bar(&self, branches: &Branches, cx: &mut Context<Self>) -> impl IntoElement {
        let here = branches.trees.iter().find(|tree| tree.path == self.here);
        let place = here.map(|tree| {
            let on = tree.branch.as_deref().map(|b| format!("on {b}"));
            div()
                .flex()
                .gap_2()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(tree.name.clone()),
                )
                .child(muted(on.unwrap_or("without a branch".into())))
        });
        let hidden = (branches.hidden > 0).then(|| format!("{} older hidden", branches.hidden));
        // Many repositories are simply somewhere else.
        let trouble = self.pulls.trouble.as_ref();
        let trouble = trouble.filter(|trouble| **trouble != verso_github::Trouble::Elsewhere);
        let trouble = trouble.map(|trouble| {
            let text = trouble.to_string();
            let first = text.lines().next().unwrap_or_default().to_owned();
            ellipsis(first).text_color(rgb(theme::MUTED))
        });
        let fetch = (!branches.remotes.is_empty()).then(|| {
            button("fetch", "Fetch", false)
                .h(ui(24.))
                .ml_2()
                .on_click(cx.listener(|this, _, _, cx| this.fetch(cx)))
        });
        let days = Input::new(&self.days)
            .h(ui(26.))
            .prefix(icon("clock", 14., theme::MUTED))
            .suffix(muted("days"));
        let days = div()
            .id("days")
            .w(ui(124.))
            .flex_none()
            .child(days)
            .tooltip(|window, cx| {
                Tooltip::new("Show other branches active in this many days").build(window, cx)
            });
        let find = Input::new(&self.find)
            .h(ui(26.))
            .prefix(icon("search", 14., theme::MUTED));
        div()
            .h(ui(TOP_HEIGHT))
            .flex_none()
            .px_4()
            .flex()
            .items_center()
            .gap_2()
            .bg(rgb(theme::PANEL))
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .children(place)
            .children(fetch)
            .children(self.fetched_note())
            .children(self.other_pulls(branches, cx))
            .children(
                self.pulls
                    .is_asking()
                    .then(|| muted("Asking GitHub\u{2026}")),
            )
            .children(trouble)
            .child(div().flex_1())
            .children(hidden.map(muted))
            .child(days)
            .child(div().w(ui(288.)).flex_none().child(find))
    }

    fn map(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let origin = self.origin(window);
        let (found, line) = (self.found(cx), self.line());
        let Some(branches) = &self.branches else {
            return div().into_any_element();
        };
        let spots = &self.layout.spots;
        let zoom = self.zoom;
        let zoomed = |length| theme::zoomed(length, zoom);
        let place = |spot: &Spot| point(origin.x + zoomed(spot.x), origin.y + zoomed(spot.y));
        let faded = |index| found.as_ref().is_some_and(|found| !found.contains(&index));
        let edges = branches
            .nodes
            .iter()
            .enumerate()
            .filter_map(|(index, node)| {
                let base = node.base?;
                let on = line.contains(&index) && line.contains(&base);
                let around = |index: usize| {
                    // A line ends at the frame of what is checked out.
                    let framed = branches.tree_with(&branches.nodes[index].name).is_some();
                    zoomed(spots[index].radius + if framed { 7. } else { 0. })
                };
                Some(Edge {
                    from: place(&spots[base]),
                    to: place(&spots[index]),
                    start: around(base),
                    end: around(index),
                    on,
                    clash: matches!(node.merge, Merge::Conflicts(_)),
                    faded: faded(index),
                    zoom,
                })
            });
        let spurs = self.layout.spurs.iter().map(|spur| {
            let place = |(x, y)| point(origin.x + zoomed(x), origin.y + zoomed(y));
            Edge {
                from: place(spur.from),
                to: place(spur.end()),
                start: px(0.),
                end: px(0.),
                on: false,
                clash: false,
                faded: faded(spur.index),
                zoom,
            }
        });
        let edges: Vec<_> = edges.chain(spurs).collect();
        let mut dots = Vec::new();
        for (index, node) in branches.nodes.iter().enumerate() {
            if let Some(base) = node.base {
                let ends = (&spots[base], &spots[index]);
                let on = line.contains(&index) && line.contains(&base);
                dots.extend(self.dots(node, ends, origin, on, faded(index), cx));
            }
        }
        for spur in &self.layout.spurs {
            dots.extend(self.spur(branches, spur, origin, faded(spur.index), cx));
        }
        let nodes: Vec<_> = (0..branches.nodes.len())
            .map(|index| self.branch(index, place(&spots[index]), faded(index), cx))
            .collect();
        let empty = branches.nodes.is_empty();
        let corner = self.corner.clone();
        div()
            .id("map")
            .flex_1()
            .min_h_0()
            .w_full()
            .relative()
            .overflow_hidden()
            .bg(rgb(theme::EDITOR))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    if event.click_count == 2 {
                        (this.zoom, this.moved) = (1., Point::default());
                        cx.notify();
                    }
                    this.moving = Some(event.position - this.moved);
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if let Some(start) = this.moving
                    && !cx.has_active_drag()
                {
                    if event.pressed_button == Some(MouseButton::Left) {
                        this.moved = event.position - start;
                        cx.notify();
                    } else {
                        this.moving = None;
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.moving = None),
            )
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                let delta = event.delta.pixel_delta(ui(18.));
                if delta.x.abs() > delta.y.abs() {
                    this.moved.x += delta.x;
                    cx.notify();
                } else {
                    // The same way back leads to the same size.
                    let factor = (f32::from(delta.y) * 0.004).exp();
                    this.zoom_by(factor, event.position, cx);
                }
            }))
            .on_pinch(cx.listener(|this, event: &PinchEvent, _, cx| {
                this.zoom_by((1. + event.delta).max(0.1), event.position, cx);
            }))
            .child(
                canvas(
                    move |bounds, _, _| corner.set(bounds.origin),
                    move |bounds, (), window, _| {
                        for edge in &edges {
                            edge.paint(bounds.origin, window);
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .children(dots)
            .children(nodes)
            .children(empty.then(|| notice("There are no branches yet")))
            .child(self.legend())
            .children(self.message(cx))
            .into_any_element()
    }

    /// What the shapes on the map mean, each beside a small one of its own.
    fn legend(&self) -> impl IntoElement {
        let dot = |size: f32, colour| {
            div()
                .size(ui(size))
                .flex_none()
                .rounded_full()
                .bg(rgb(colour))
        };
        let checked_out = div()
            .size(ui(16.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(ui(4.))
            .border(px(1.5))
            .border_color(rgb(theme::TEXT))
            .child(dot(8., theme::ACCENT));
        let commits = |colour| {
            let dots = (0..3).map(|_| dot(6., colour));
            div().flex().gap(ui(2.)).children(dots).into_any_element()
        };
        let line = |colour| div().w(ui(7.)).h(px(2.)).bg(rgb(colour));
        let bar = |colour| div().w(px(2.)).h(ui(12.)).bg(rgb(colour));
        let conflicts = div()
            .flex()
            .items_center()
            .child(line(theme::ACCENT))
            .child(bar(theme::ACCENT))
            .child(div().w(ui(5.)))
            .child(bar(theme::CONFLICT))
            .child(line(theme::CONFLICT));
        let row = |symbol: AnyElement, text: &'static str| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .w(ui(26.))
                        .flex_none()
                        .flex()
                        .justify_center()
                        .child(symbol),
                )
                .child(muted(text))
        };
        let branch = |(fill, line)| {
            let circle = div().size(ui(12.)).rounded_full().bg(rgb(fill));
            let circle = circle.border(px(1.5)).border_color(rgb(line));
            circle.into_any_element()
        };
        let incoming = (0..3).map(|_| hollow(div().size(ui(6.)).rounded_full()));
        let incoming = div().flex().gap(ui(2.)).children(incoming);
        div()
            .absolute()
            .left(ui(12.))
            .bottom(ui(12.))
            .px_2()
            .py_2()
            .flex()
            .flex_col()
            .gap_1()
            .rounded(px(5.))
            .bg(rgb(theme::PANEL))
            .border_1()
            .border_color(rgb(theme::ROW_LINE))
            .text_size(ui(11.5))
            .child(row(branch(OPEN), "Pull request"))
            .child(row(branch(DRAFT), "Draft pull request"))
            .child(row(branch(NO_PULL), "No pull request"))
            .child(row(checked_out.into_any_element(), "Checked out"))
            .child(row(commits(theme::ACCENT), "Pushed commits"))
            .child(row(commits(theme::PARTIAL), "Commits to push"))
            .child(row(incoming.into_any_element(), "Commits to pull"))
            .child(row(conflicts.into_any_element(), "Conflicts"))
    }

    fn message(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let (text, failed, undo) = match &self.message {
            _ if self.is_busy() => (self.busy_message().unwrap_or_default(), false, false),
            // It is said beside the button that was pressed.
            Some(message) if message.failed && self.has_button() => return None,
            Some(message) => (message.text.clone(), message.failed, message.undo.is_some()),
            None => return None,
        };
        let button = |label: &'static str| {
            div()
                .id(label)
                .flex_none()
                .cursor_pointer()
                .text_color(rgb(theme::LINK))
                .child(label)
        };
        let undo = undo.then(|| {
            button("Undo").on_click(cx.listener(|this, _, _, cx| {
                this.undo(cx);
            }))
        });
        let close = (!self.is_busy()).then(|| {
            button("Dismiss").on_click(cx.listener(|this, _, _, cx| {
                this.message = None;
                cx.notify();
            }))
        });
        let back = if failed {
            theme::CONFLICT_BACK
        } else {
            theme::HOVERED
        };
        let message = div()
            .max_w(ui(620.))
            .px_3()
            .py_2()
            .flex()
            .gap_4()
            .rounded(px(5.))
            .bg(rgb(back))
            .child(div().min_w_0().child(text))
            .children(undo)
            .children(close);
        let line = div()
            .absolute()
            .bottom(ui(12.))
            .w_full()
            .flex()
            .justify_center();
        Some(line.child(message.occlude()))
    }

    fn is_unpushed(&self, commit: &Commit) -> bool {
        let branches = self.branches.as_ref();
        branches.is_some_and(|branches| branches.is_unpushed(&commit.oid))
    }

    /// The commits on the line between a branch and its base.
    fn dots(
        &self,
        node: &Node,
        (base, tip): (&Spot, &Spot),
        origin: Point<Pixels>,
        on: bool,
        faded: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let (across, down) = (base.x - tip.x, base.y - tip.y);
        let length = across.hypot(down).max(1.);
        let (from, step, shown) = spread(length, tip.radius, node.commits.len());
        let commits = node.commits.iter().take(shown);
        let dots = commits.enumerate().map(|(index, commit)| {
            let far = from + step * index as f32;
            let middle = (tip.x + across / length * far, tip.y + down / length * far);
            let open = self.commit.as_ref() == Some(&commit.oid);
            let colour = match (open, on) {
                (true, _) => theme::TEXT,
                _ if self.is_unpushed(commit) => theme::PARTIAL,
                (_, true) => theme::LINK,
                _ => theme::ACCENT,
            };
            let dot = self.dot(node, commit, (origin, middle), faded, cx);
            dot.bg(rgb(colour)).into_any_element()
        });
        dots.collect()
    }

    /// The commits beside a branch that only one side has.
    fn spur(
        &self,
        branches: &Branches,
        spur: &Spur,
        origin: Point<Pixels>,
        faded: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let node = &branches.nodes[spur.index];
        let Some(apart) = &node.apart else {
            return Vec::new();
        };
        let commits: Vec<_> = match spur.incoming {
            true => apart.incoming.iter().collect(),
            false => {
                let own = node.commits.iter();
                own.filter(|c| apart.own.contains(&c.oid)).collect()
            }
        };
        let commits = commits.into_iter().take(spur.dots).enumerate();
        let dots = commits.map(|(index, commit)| {
            let dot = self.dot(node, commit, (origin, spur.dot(index)), faded, cx);
            let open = self.commit.as_ref() == Some(&commit.oid);
            let dot = match (open, spur.incoming) {
                (true, _) => dot.bg(rgb(theme::TEXT)),
                (_, true) => hollow(dot),
                _ => dot.bg(rgb(theme::PARTIAL)),
            };
            dot.into_any_element()
        });
        dots.collect()
    }

    /// A commit on the map, still without a colour.
    fn dot(
        &self,
        node: &Node,
        commit: &Commit,
        (origin, middle): (Point<Pixels>, (f32, f32)),
        faded: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let zoomed = |length| theme::zoomed(length, self.zoom);
        let (name, commit) = (node.name.clone(), commit.clone());
        let id = format!("dot-{name}-{}", commit.oid);
        let selector = id.clone();
        div()
            .id(SharedString::from(id))
            .debug_selector(move || selector)
            .absolute()
            .left(origin.x + zoomed(middle.0 - 3.5))
            .top(origin.y + zoomed(middle.1 - 3.5))
            .size(zoomed(7.))
            .rounded_full()
            .cursor_pointer()
            .when(faded, |dot| dot.opacity(0.2))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.select(&name, Part::Commits, cx);
                this.toggle_commit(&commit, cx);
            }))
    }

    /// A branch: its circle, a frame if it is checked out, and its name.
    fn branch(
        &self,
        index: usize,
        middle: Point<Pixels>,
        faded: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(branches) = &self.branches else {
            return div().into_any_element();
        };
        let (node, spot) = (&branches.nodes[index], &self.layout.spots[index]);
        let tree = branches.tree_with(&node.name);
        let here = tree.is_some_and(|tree| tree.path == self.here);
        let selected = self.selected.as_ref() == Some(&node.name);
        let pull = self.pulls.of(&node.name);
        let draft = pull.is_some_and(|pull| pull.state == verso_github::State::Draft);
        let open = pull.is_some() && !draft;
        let clash = matches!(node.merge, Merge::Conflicts(_));
        let (fill, line) = match node {
            _ if clash => (theme::CONFLICT, theme::CONFLICT),
            Node { default: true, .. } => (theme::ACCENT, theme::ACCENT),
            Node { main: true, .. } => (theme::SELECTED, theme::ACCENT),
            _ if open => OPEN,
            _ if draft => DRAFT,
            _ => NO_PULL,
        };
        let zoomed = |length| theme::zoomed(length, self.zoom);
        let radius = zoomed(spot.radius);
        let circle = div()
            .absolute()
            .left(middle.x - radius)
            .top(middle.y - radius)
            .size(radius * 2.)
            .rounded_full()
            .bg(rgb(fill))
            .border_2()
            .border_color(rgb(line));
        let reach = zoomed(spot.radius + 7.);
        let frame = (tree.is_some() || selected).then(|| {
            let colour = match (selected, here) {
                (true, _) | (_, true) => theme::TEXT,
                _ => theme::LINE_NUMBER,
            };
            div()
                .absolute()
                .left(middle.x - reach)
                .top(middle.y - reach)
                .size(reach * 2.)
                .rounded(if tree.is_some() { zoomed(7.) } else { reach })
                .border(px(if selected { 3. } else { 1.5 }))
                .border_color(rgb(colour))
        });
        let files = tree.map_or(0, |tree| tree.files.len());
        let badge = (files > 0).then(|| {
            div()
                .absolute()
                .left(middle.x + reach - zoomed(12.))
                .top(middle.y - reach - zoomed(6.))
                .px(zoomed(4.))
                .rounded(px(3.))
                .bg(rgb(theme::REMOVED))
                .text_color(rgb(theme::EDITOR))
                .text_size(zoomed(11.))
                .line_height(zoomed(16.))
                .font_weight(FontWeight::BOLD)
                .child(files.to_string())
        });
        let working = tree.and_then(|t| self.news.get(&t.path).or(self.occupied.get(&t.path)));
        let (name, note) = &self.labels[index];
        let doing = self.on_branch(&node.name);
        let changes = doing.is_some();
        let note = working.map_or(note.clone(), |why| (*why).to_owned());
        let note = doing.map_or(note, |doing| doing.to_string());
        let (width, away) = (
            zoomed(spot.label_width + 10.),
            zoomed(spot.label_distance()),
        );
        let half = zoomed(18.);
        let (left, top) = match spot.side {
            Side::Right => (middle.x + away, middle.y - half),
            Side::Left => (middle.x - away - width, middle.y - half),
            Side::Below => (middle.x - width / 2., middle.y + away - zoomed(4.)),
            Side::Above => (
                middle.x - width / 2.,
                middle.y - away - half * 2. + zoomed(4.),
            ),
        };
        let label = div()
            .absolute()
            .left(left)
            .top(top)
            .w(width)
            .flex()
            .flex_col()
            .map(|label| match spot.side {
                Side::Right => label.items_start(),
                Side::Left => label.items_end(),
                Side::Above | Side::Below => label.items_center(),
            })
            .whitespace_nowrap()
            .line_height(half)
            .child(
                div()
                    .font_family(theme::code_font())
                    .text_size(zoomed(12.5))
                    .text_color(rgb(if here { theme::LINK } else { theme::TEXT }))
                    .child(name.clone()),
            )
            .child(
                div()
                    .text_size(zoomed(11.5))
                    .text_color(rgb(match (working.is_some(), clash) {
                        _ if changes => theme::LINK,
                        (true, _) => theme::ADDED,
                        (_, true) => theme::CONFLICT,
                        _ if branches.to_push(node) > 0 => theme::PARTIAL,
                        _ if node.unpulled > 0 => theme::LINK,
                        _ => theme::MUTED,
                    }))
                    .child(note),
            );
        // One element for the mouse, over the circle and the name.
        let (clicked, dragged) = (node.name.clone(), node.name.clone());
        let view = cx.weak_entity();
        let handle = |id: &'static str| {
            let (clicked, dragged) = (clicked.clone(), dragged.clone());
            let view = view.clone();
            div()
                .id(SharedString::from(format!("{id}-{clicked}")))
                .absolute()
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.select(&clicked, Part::Pull, cx);
                }))
                .on_drag(Dragged(dragged), move |dragged, _, _, cx| {
                    let name = dragged.0.clone();
                    // Fails only if the window has closed.
                    let _ = view.update(cx, |this, cx| {
                        this.dragged = Some(name.clone());
                        this.message = None;
                        cx.notify();
                    });
                    cx.new(|_| DraggedLabel(name))
                })
        };
        let on_circle = handle("branch")
            .left(middle.x - reach)
            .top(middle.y - reach)
            .size(reach * 2.);
        let on_name = handle("name").left(left).top(top).w(width).h(half * 2.);
        let menu = self.branch_menu(node, true, cx);
        div()
            .when(faded, |branch| branch.opacity(0.2))
            .child(circle)
            .children(frame)
            .children(badge)
            .child(label)
            .child(on_circle.context_menu(menu.clone()))
            .child(on_name.context_menu(menu))
            .into_any_element()
    }

    fn tiles(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let trees = self.branches.iter().flat_map(|branches| &branches.trees);
        let tiles: Vec<_> = trees.map(|tree| self.tile(tree, cx)).collect();
        div()
            .id("tiles")
            .h(ui(TILES_HEIGHT))
            .flex_none()
            .w_full()
            .p_3()
            .flex()
            .gap_2()
            .overflow_x_scroll()
            .bg(rgb(theme::BORDER))
            .children(tiles)
            .children(self.new_tile(cx))
    }

    fn tile(&self, tree: &Tree, cx: &mut Context<Self>) -> AnyElement {
        let here = tree.path == self.here;
        let why = self.dragged.as_ref().map(|name| self.refusal(name, tree));
        let refused = matches!(why, Some(Some(_)));
        let node = tree.branch.as_ref().and_then(|name| {
            let branches = self.branches.as_ref()?;
            Some(&branches.nodes[branches.named(name)?])
        });
        let occupied = self.occupied.get(&tree.path).copied();
        // What an agent does has a line of its own, whatever else there is.
        let agent = self.news.get(&tree.path).copied();
        let agent = agent.or(occupied.filter(|why| *why == AGENT_WORKING));
        let unsaved = occupied.filter(|why| *why != AGENT_WORKING);
        let state = match (unsaved, tree.files.len()) {
            _ if tree.missing => "Its folder is gone".into(),
            _ if tree.problem.is_some() => tree.problem.clone().unwrap_or_default(),
            (Some(why), 0) => why.into(),
            (Some(why), files) => format!("{}, {}", uncommitted(files), lower(why)),
            (None, 0) => "Clean".into(),
            (None, files) => uncommitted(files),
        };
        let agent = agent.map(|what| {
            let colour = match what {
                AGENT_WORKING => theme::ACCENT,
                "Agent stopped" => theme::ADDED,
                _ => theme::CONFLICT,
            };
            div()
                .debug_selector(|| format!("agent-{}", tree.name))
                .flex()
                .items_center()
                .gap_2()
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(colour))
                .child(icon("sparkles", 14., colour))
                .child(what)
        });
        let state = match &why {
            None => state,
            Some(None) => "Drop to check it out".into(),
            Some(Some(why)) => why.clone(),
        };
        let (back, mark, mark_colour) = match tree.files.is_empty() {
            true => (theme::SELECTED, "circle-check", theme::ADDED),
            false => (theme::UNCOMMITTED, "file-pen", theme::REMOVED),
        };
        let (mark, mark_colour) = match (tree.missing || tree.problem.is_some(), &why) {
            (_, Some(None)) => ("arrow-down-to-line", theme::TEXT),
            (_, Some(Some(_))) => ("ban", theme::MUTED),
            (true, None) => ("triangle-alert", theme::CONFLICT),
            (false, None) => (mark, mark_colour),
        };
        let most = MOST_FILES - usize::from(agent.is_some());
        let more = tree.files.len().saturating_sub(most);
        let files = tree.files.iter().take(most).map(|(mark, path)| {
            let path = path.to_string();
            div()
                .flex()
                .gap_2()
                .font_family(theme::code_font())
                .text_size(ui(12.))
                .child(
                    div()
                        .w(ui(14.))
                        .flex_none()
                        .flex()
                        .justify_center()
                        .text_color(rgb(mark_color(*mark)))
                        .child(mark.to_string()),
                )
                .child(ellipsis(short(&path).to_owned()))
        });
        let clash = node.is_some_and(|node| matches!(node.merge, Merge::Conflicts(_)));
        let path = tree.path.clone();
        let (target, missing) = (path.clone(), tree.missing);
        let branch = node.map(|node| node.name.clone());
        let selected = branch.is_some() && branch == self.selected;
        let view = cx.weak_entity();
        let refuse = {
            let view = view.clone();
            let path = path.clone();
            move |dragged: &dyn std::any::Any, _: &mut Window, cx: &mut App| {
                let name = dragged.downcast_ref::<Dragged>();
                let view = view.upgrade();
                name.zip(view).is_some_and(|(name, view)| {
                    let view = view.read(cx);
                    let mut trees = view.branches.iter().flat_map(|b| &b.trees);
                    trees.any(|tree| tree.path == path && view.refusal(&name.0, tree).is_none())
                })
            }
        };
        let star = (!tree.missing).then(|| queue_panel::star(&tree.path, TILE, cx));
        let tile = div()
            .group(TILE)
            .id(SharedString::from(format!("tree-{}", tree.path.display())))
            .w(ui(232.))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(6.))
            .bg(rgb(theme::PANEL))
            .border_2()
            .border_color(rgb(match (here, selected) {
                (_, true) => theme::ACCENT,
                (true, false) => theme::TEXT,
                (false, false) => theme::CONTROL_LINE,
            }))
            .debug_selector(|| format!("tree-{}", tree.name))
            .when(refused, |tile| tile.opacity(0.45))
            .when(!missing || branch.is_some(), |tile| {
                tile.cursor_pointer()
                    .hover(|style| style.bg(rgb(theme::HOVERED)))
            })
            .can_drop(refuse)
            .drag_over::<Dragged>(|style, _, _, _| style.bg(rgb(theme::ACCENT)))
            .on_drop(cx.listener(move |this, dragged: &Dragged, _, cx| {
                this.dragged = None;
                this.check_out(&dragged.0, &target, cx);
            }))
            // Its colour says at a glance whether anything is uncommitted.
            .child(
                div()
                    .h(ui(30.))
                    .flex_none()
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .bg(rgb(back))
                    .child(icon("folder", 14., theme::TEXT))
                    .child(ellipsis(tree.name.clone()).font_weight(FontWeight::SEMIBOLD))
                    .children(here.then(|| {
                        div()
                            .flex_none()
                            .px(ui(6.))
                            .rounded_full()
                            .bg(rgb(theme::TEXT))
                            .text_color(rgb(theme::EDITOR))
                            .text_size(ui(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("here")
                    }))
                    .children(star),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .p_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(icon("git-branch", 14., theme::MUTED))
                            .child(
                                ellipsis(match (&tree.branch, &tree.head) {
                                    (Some(branch), _) => branch.clone(),
                                    (None, Some(head)) => {
                                        format!("Commit {}", &head.as_str()[..8])
                                    }
                                    (None, None) => "No commit yet".into(),
                                })
                                .font_family(theme::code_font()),
                            ),
                    )
                    .children(self.on_tree(&tree.path).map(|doing| {
                        div()
                            .flex()
                            .gap_2()
                            .text_color(rgb(theme::LINK))
                            .child(icon("loader", 14., theme::LINK).mt(ui(3.)))
                            .child(div().flex_1().min_w_0().child(doing))
                    }))
                    .children(agent)
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(icon(mark, 14., mark_colour).mt(ui(3.)))
                            .child(div().flex_1().min_w_0().child(state)),
                    )
                    .children(files)
                    .children((more > 0).then(|| {
                        muted(format!("and {more} more"))
                            .pl(ui(22.))
                            .text_size(ui(12.))
                    }))
                    .child(div().flex_1())
                    .children(clash.then(|| {
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_color(rgb(theme::CONFLICT))
                            .child(icon("triangle-alert", 14., theme::CONFLICT))
                            .child("Conflicts with its base")
                    })),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                match &branch {
                    // The panel beside the map tells more about it.
                    Some(branch) if event.click_count() < 2 => {
                        this.select(branch, Part::Pull, cx);
                    }
                    _ if missing => {}
                    _ => cx.emit(MapEvent::Go(path.clone(), None)),
                }
            }));
        self.tile_menu(tile, tree, cx)
    }

    fn tile_menu(&self, tile: Stateful<Div>, tree: &Tree, cx: &mut Context<Self>) -> AnyElement {
        let view = cx.weak_entity();
        let (path, branch) = (tree.path.clone(), tree.branch.clone());
        let stays = match tree {
            Tree { first: true, .. } => Some("it holds the repository".into()),
            _ if tree.path == self.here => Some("this window shows it".into()),
            Tree { locked: true, .. } => Some("it is locked".into()),
            // Git can still forget about it.
            Tree { missing: true, .. } => None,
            _ => self.in_use(tree).map(|why| lower(&why)),
        };
        let (gone, here) = (tree.missing, tree.path == self.here);
        let submodules = tree.submodules;
        tile.context_menu(move |menu, _, _| {
            let (go, copy, show, remove) = (path.clone(), path.clone(), path.clone(), path.clone());
            let menu = menu.item(
                on_view(&view, "Go to this worktree", move |_, _, cx| {
                    cx.emit(MapEvent::Go(go.clone(), None));
                })
                .disabled(gone || here),
            );
            let menu = match branch.clone() {
                Some(branch) => menu.item(on_view(&view, "Show its branch", {
                    move |this, _, cx| this.select(&branch, Part::Uncommitted, cx)
                })),
                None => menu,
            };
            let label = match &stays {
                None => "Remove this worktree\u{2026}".into(),
                Some(why) => format!("Remove this worktree ({why})"),
            };
            let fill = path.clone();
            let menu = menu.when(submodules, |menu| {
                let get = on_view(&view, "Get missing submodules", move |this, _, cx| {
                    this.get_submodules(fill.clone(), cx);
                });
                menu.item(get.disabled(gone))
            });
            menu.separator()
                .item(on_view(&view, "Copy path", move |_, _, cx| {
                    let text = copy.display().to_string();
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                }))
                .item(
                    on_view(&view, "Show in file manager", move |_, _, cx| {
                        cx.reveal_path(&show);
                    })
                    .disabled(gone),
                )
                .separator()
                .item(
                    on_view(&view, label, move |this, window, cx| {
                        this.remove_tree(remove.clone(), window, cx);
                    })
                    .disabled(stays.is_some()),
                )
        })
        .into_any_element()
    }

    fn new_tile(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        self.selected.as_ref()?;
        let note = self.dragged.is_some().then_some("Drop to name it");
        Some(
            div()
                .id("new-tree")
                .w(ui(148.))
                .flex_none()
                .h_full()
                .p_3()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .rounded(px(6.))
                .border_2()
                .border_dashed()
                .border_color(rgb(theme::CONTROL_LINE))
                .text_color(rgb(theme::MUTED))
                .cursor_pointer()
                .hover(|style| style.bg(rgb(theme::HOVERED)))
                .drag_over::<Dragged>(|style, _, _, _| style.bg(rgb(theme::ACCENT)))
                .on_drop(cx.listener(|this, dragged: &Dragged, window, cx| {
                    this.dragged = None;
                    this.start_tree(&dragged.0, window, cx);
                }))
                .child(icon("folder-plus", 28., theme::MUTED))
                .child("New worktree\u{2026}")
                .children(note.map(muted))
                .on_click(cx.listener(|this, _, window, cx| {
                    if let Some(name) = this.selected.clone() {
                        this.start_tree(&name, window, cx);
                    }
                })),
        )
    }

    fn side(&self, cx: &mut Context<Self>) -> AnyElement {
        let panel = div()
            .w(ui(SIDE_WIDTH))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(rgb(theme::PANEL))
            .border_l_1()
            .border_color(rgb(theme::BORDER));
        let (Some(branches), Some((index, node))) = (&self.branches, self.node()) else {
            return panel.children(self.first_commit(cx)).into_any_element();
        };
        let tree = branches.tree_with(&node.name);
        let base = node.base.map(|base| &branches.nodes[base]);
        let mut facts = vec![match tree {
            Some(tree) => format!("In {}", tree.name),
            None if node.local => "Not checked out".into(),
            None => format!("Only on {}", node.remote.as_deref().unwrap_or("a remote")),
        }];
        facts.extend(base.map(|base| match node.behind {
            0 => format!("Up to date with {}", short(&base.name)),
            behind => format!("{behind} behind {}", short(&base.name)),
        }));
        if node.local {
            let remotes = branches.nodes.iter().any(|node| node.remote.is_some());
            facts.extend((remotes && node.remote.is_none()).then(|| "Only here".into()));
        }
        let head = div()
            .px_5()
            .pt_5()
            .child(
                div()
                    .font_family(theme::code_font())
                    .font_weight(FontWeight::BOLD)
                    .text_size(ui(16.))
                    .line_height(ui(22.))
                    .child(node.name.clone()),
            )
            .child(
                div()
                    .mt_2()
                    .flex()
                    .flex_wrap()
                    .gap_x_4()
                    .children(facts.into_iter().map(muted)),
            );
        let files = tree.map_or(&[][..], |tree| &tree.files);
        let part = match files.is_empty() {
            true => Part::Commits,
            false if self.part == Part::Pull => Part::Uncommitted,
            false => self.part,
        };
        let pull = self.pulls.of(&node.name);
        let part = match pull {
            Some(_) if self.part == Part::Pull => Part::Pull,
            _ => part,
        };
        let tab = |label: String, this: Part, cx: &mut Context<Self>| {
            segment(label, part == this).on_click(cx.listener(move |view, _, _, cx| {
                view.part = this;
                cx.notify();
            }))
        };
        let commits = match node.main {
            true => "Latest commits".into(),
            false => format!("Commits {}", node.commits.len()),
        };
        let tabs = segments()
            .children(pull.map(|_| tab("Pull request".into(), Part::Pull, cx)))
            .children((!files.is_empty()).then(|| {
                tab(
                    format!("Uncommitted {}", files.len()),
                    Part::Uncommitted,
                    cx,
                )
            }))
            .child(tab(commits, Part::Commits, cx));
        let list: Vec<_> = match (part, tree) {
            (Part::Pull, _) => pull.map(|pull| self.pull_page(pull)).unwrap_or_default(),
            (Part::Uncommitted, Some(tree)) => tree
                .files
                .iter()
                .enumerate()
                .map(|(index, (mark, path))| self.file_row(index, *mark, path, tree, cx))
                .collect(),
            _ => {
                let mut rows = self.commit_rows(node, cx);
                let start = base.filter(|_| !rows.is_empty()).map(|base| {
                    let text = format!("Branched off from {}", base.name);
                    div()
                        .h(ui(28.))
                        .px_5()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(commit_dot(theme::MUTED, false, true))
                        .child(ellipsis(text).text_color(rgb(theme::MUTED)))
                        .into_any_element()
                });
                rows.extend(start);
                rows
            }
        };
        let nothing = list.is_empty().then(|| {
            let on = base.map_or("its base", |base| &base.name);
            div()
                .px_5()
                .child(muted(format!("It has nothing that {on} does not have.")))
        });
        panel
            .child(head)
            .children(self.stack(branches, index, cx))
            .children(merge_note(node, base))
            .children(self.left_over_note(node, cx))
            .children(self.rewritten_note(node, cx))
            .child(div().px_5().py_3().flex().child(tabs))
            .child(
                div()
                    .id("details")
                    .flex_1()
                    .min_h_0()
                    .pb_3()
                    .overflow_y_scroll()
                    .children(list)
                    .children(nothing),
            )
            .child(self.actions(node, tree, cx))
            .into_any_element()
    }

    /// What the branch builds on and what builds on it, one line each.
    fn stack(
        &self,
        branches: &Branches,
        selected: usize,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        branches.nodes[selected].base?;
        let line = self.line();
        if line.len() < 3 {
            return None;
        }
        let mut rows = Vec::new();
        let mut open: Vec<_> = line
            .iter()
            .copied()
            .filter(|&index| branches.nodes[index].base.is_none())
            .map(|index| (index, 0))
            .collect();
        while let Some((index, depth)) = open.pop() {
            let mut above: Vec<_> = branches.on(index).filter(|i| line.contains(i)).collect();
            above.reverse();
            open.extend(above.into_iter().map(|index| (index, depth + 1)));
            let node = &branches.nodes[index];
            let clash = matches!(node.merge, Merge::Conflicts(_));
            let name = node.name.clone();
            let row = div()
                .id(SharedString::from(format!("stack-{name}")))
                .h(ui(26.))
                .pl(ui(20. + 16. * depth as f32))
                .pr_5()
                .flex()
                .items_center()
                .gap_2()
                .cursor_pointer()
                .hover(|style| style.bg(rgb(theme::HOVERED)))
                .when(index == selected, |row| row.bg(rgb(theme::SELECTED)))
                .child(div().size(ui(9.)).flex_none().rounded_full().bg(rgb(
                    match (clash, node.main) {
                        (true, _) => theme::CONFLICT,
                        (_, true) => theme::ACCENT,
                        _ => theme::LINK,
                    },
                )))
                .child(ellipsis(short(&name).to_owned()).font_family(theme::code_font()))
                .child(
                    muted(self.labels[index].1.clone())
                        .when(clash, |note| note.text_color(rgb(theme::CONFLICT))),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.select(&name, Part::Commits, cx);
                }));
            rows.push(row);
        }
        Some(div().mt_4().children(rows))
    }

    fn file_row(
        &self,
        index: usize,
        mark: char,
        path: &RepoPath,
        tree: &Tree,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colour = mark_color(mark);
        let tick = self.tick(path, tree).map(|on| {
            let path = path.clone();
            Checkbox::new(("tick", index))
                .checked(on)
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_file(&path, cx)))
        });
        let (file, tree) = (path.clone(), tree.path.clone());
        div()
            .id(("uncommitted", index))
            .h(ui(24.))
            .px_5()
            .flex()
            .items_center()
            .gap_3()
            .font_family(theme::code_font())
            .text_size(ui(12.5))
            .children(tick)
            .child(
                div()
                    .w(ui(10.))
                    .flex_none()
                    .text_color(rgb(colour))
                    .child(mark.to_string()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis_start()
                    .child(path.to_string()),
            )
            .when(mark != 'D', |row| {
                row.cursor_pointer()
                    .hover(|style| style.bg(rgb(theme::HOVERED)))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(MapEvent::Go(tree.clone(), Some(file.clone())));
                    }))
            })
            .into_any_element()
    }

    /// The commits of a branch. If it is another one on the remote, those to
    /// pull, those to push and the others are apart.
    fn commit_rows(&self, node: &Node, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let title = |text: String| {
            div()
                .px_5()
                .pt_2()
                .pb_1()
                .child(muted(text).text_size(ui(12.)))
                .into_any_element()
        };
        let Some(apart) = &node.apart else {
            let commits = node.commits.iter().enumerate();
            let rows = commits.map(|(index, commit)| {
                let tag = (index == 0).then_some("Newest");
                self.commit_row(commit, index > 0, false, tag, cx)
            });
            return rows.collect();
        };
        let mut rows = Vec::new();
        let (own, both) = node
            .commits
            .iter()
            .partition::<Vec<_>, _>(|commit| apart.own.contains(&commit.oid));
        // Only the latest commits of a main branch are listed.
        let to_push = if node.main { node.unpushed } else { own.len() };
        for (name, count, commits, incoming) in [
            (
                "Incoming",
                node.unpulled,
                apart.incoming.iter().collect(),
                true,
            ),
            ("To push", to_push, own, false),
            ("On both sides", 0, both, false),
        ] {
            if commits.is_empty() {
                continue;
            }
            rows.push(title(match count {
                0 => name.to_owned(),
                _ => format!("{name} {count}"),
            }));
            let more = count.saturating_sub(commits.len());
            let commits = commits.into_iter().enumerate();
            rows.extend(
                commits
                    .map(|(index, commit)| self.commit_row(commit, index > 0, incoming, None, cx)),
            );
            if more > 0 {
                rows.push(title(format!("and {more} more")));
            }
        }
        rows
    }

    /// The newest one is on top, and a line leads down to those before it.
    fn commit_row(
        &self,
        commit: &Commit,
        above: bool,
        incoming: bool,
        note: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.commit.as_ref() == Some(&commit.oid);
        let files = open.then(|| self.files.get(&commit.oid)).flatten();
        let details = files.map(|files| {
            let lines = files.as_ref().map(|files| {
                files.iter().enumerate().map(|(index, (path, lines))| {
                    let target = (commit.clone(), path.clone());
                    let path = div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis_start()
                        .child(path.to_string());
                    let part = |count: usize, sign: &str, colour| {
                        (count > 0).then(|| {
                            div()
                                .flex_none()
                                .text_color(rgb(colour))
                                .child(format!("{sign}{count}"))
                        })
                    };
                    let (added, removed) = lines.unwrap_or_default();
                    div()
                        .id(("commit-file", index))
                        .px_1()
                        .flex()
                        .gap_2()
                        .rounded(px(3.))
                        .cursor_pointer()
                        .hover(|style| style.bg(rgb(theme::HOVERED)))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            let (commit, path) = target.clone();
                            cx.emit(MapEvent::Commit(commit, Some(path)));
                        }))
                        .child(path)
                        .children(part(added, "+", theme::ADDED))
                        .children(part(removed, "\u{2212}", theme::REMOVED))
                        .children(lines.is_none().then(|| muted("binary")))
                })
            });
            let about = format!("{} by {}", short_name(&commit.oid), commit.author);
            let target = commit.clone();
            let show = button("show-commit", "Show changes", true).h(ui(24.));
            let show = show.on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(MapEvent::Commit(target.clone(), None));
            }));
            div()
                .pl(ui(40.))
                .pr_5()
                .pb_2()
                .text_size(ui(12.))
                .child(
                    div()
                        .mb_1()
                        .flex()
                        .items_center()
                        .child(ellipsis(about).text_color(rgb(theme::MUTED)))
                        .child(show),
                )
                .children(files.is_none().then(|| muted("Reading")))
                .child(
                    div()
                        .font_family(theme::code_font())
                        .children(lines.into_iter().flatten()),
                )
        });
        let clicked = commit.clone();
        let row = div()
            .id(SharedString::from(format!("commit-{}", commit.oid)))
            .h(ui(28.))
            .px_5()
            .flex()
            .items_center()
            .gap_3()
            .cursor_pointer()
            .hover(|style| style.bg(rgb(theme::HOVERED)))
            .child(match open {
                true => commit_dot(theme::TEXT, above, false),
                false if incoming => incoming_dot(above),
                false if self.is_unpushed(commit) => commit_dot(theme::PARTIAL, above, false),
                false => commit_dot(theme::ACCENT, above, false),
            })
            .child(ellipsis(commit.title.clone()))
            .children(note.map(tag))
            .child(muted(ago(commit.time)).text_size(ui(12.)))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_commit(&clicked, cx)));
        div()
            .when(open, |entry| entry.bg(rgb(theme::CURRENT_CHANGE)))
            .child(row)
            .children(details)
            .into_any_element()
    }

    fn actions(&self, node: &Node, tree: Option<&Tree>, cx: &mut Context<Self>) -> Div {
        let bar = div()
            .flex_none()
            .px_5()
            .py_3()
            .bg(rgb(theme::CHROME))
            .border_t_1()
            .border_color(rgb(theme::BORDER));
        match &self.sheet {
            Sheet::Closed => {
                let first = match tree {
                    Some(tree) if tree.path == self.here => None,
                    Some(tree) => {
                        let path = tree.path.clone();
                        let go = button("go", format!("Go to {}", tree.name), true);
                        Some(go.on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(MapEvent::Go(path.clone(), None));
                        })))
                    }
                    None => Some(button("where", "Check out in\u{2026}", true).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.sheet = Sheet::Where;
                            cx.notify();
                        }),
                    )),
                };
                let named = |act: fn(&mut Self, &str, &mut Window, &mut Context<Self>)| {
                    let name = node.name.clone();
                    cx.listener(move |this, _, window, cx| act(this, &name, window, cx))
                };
                let commit = tree.filter(|tree| !tree.files.is_empty()).map(|_| {
                    let main = first.is_none();
                    button("commit", "Commit\u{2026}", main).on_click(named(Self::start_commit))
                });
                let pull = self.cannot_pull(node).is_none().then(|| {
                    button("pull", format!("Pull {}", node.unpulled), false)
                        .on_click(named(|this, name, _, cx| this.pull(name, cx)))
                });
                // A note above offers what is better then.
                let taken = node.apart.as_ref();
                let taken = taken.is_some_and(|apart| apart.rewritten == Rewritten::There);
                let combine = (Self::is_split(node) && !taken).then(|| {
                    button("combine", "Combine\u{2026}", false)
                        .debug_selector(|| "combine".into())
                        .on_click(named(|this, name, _, cx| this.start_combine(name, cx)))
                });
                let push = self.cannot_push(node).is_none().then(|| {
                    let label = match node.there {
                        None => "Publish".into(),
                        Some(_) => format!("Push {}", node.unpushed),
                    };
                    button("push", label, false).on_click(named(Self::push))
                });
                let review = self.can_review(node).then(|| {
                    button("review", "Review", false)
                        .on_click(named(|this, name, _, cx| this.review(name, cx)))
                });
                let hub = match self.pulls.of(&node.name) {
                    Some(pull) => self.cannot_merge(node, pull).is_none().then(|| {
                        button("merge", "Merge\u{2026}", false)
                            .on_click(named(|this, name, _, cx| this.start_merge(name, cx)))
                    }),
                    None => self.cannot_create(node).is_none().then(|| {
                        button("create-pull", "Pull request\u{2026}", false)
                            .on_click(named(Self::start_pull))
                    }),
                };
                let menu = self.branch_menu(node, false, cx);
                let more = Button::new("more")
                    .h(ui(28.))
                    .bg(rgb(theme::HOVERED))
                    .label("More")
                    .dropdown_caret(true)
                    .dropdown_menu_with_anchor(Anchor::BottomLeft, menu);
                bar.flex()
                    .flex_wrap()
                    .gap_2()
                    .children(first)
                    .children(commit)
                    .children(pull)
                    .children(push)
                    .children(combine)
                    .children(review)
                    .children(hub)
                    .child(more)
            }
            Sheet::Where => {
                let trees = self.branches.iter().flat_map(|branches| &branches.trees);
                let rows = trees.enumerate().map(|(index, tree)| {
                    let why = self.refusal(&node.name, tree);
                    let (name, path) = (node.name.clone(), tree.path.clone());
                    let on = tree.branch.as_deref().map_or("no branch", short);
                    let note = why.clone().unwrap_or(format!("Clean, on {on}"));
                    div()
                        .id(("where", index))
                        .h(ui(28.))
                        .px_2()
                        .flex()
                        .items_center()
                        .gap_3()
                        .rounded(px(4.))
                        .map(|row| match why {
                            Some(_) => row.opacity(0.6),
                            None => row
                                .cursor_pointer()
                                .hover(|style| style.bg(rgb(theme::PRESSED)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.check_out(&name, &path, cx);
                                })),
                        })
                        .child(ellipsis(tree.name.clone()))
                        .child(muted(note))
                });
                bar.child(div().pb_1().child(muted("In which worktree?")))
                    .children(rows.collect::<Vec<_>>())
                    .child(div().pt_2().flex().child(self.cancel(cx)))
            }
            Sheet::New(new) => bar.child(self.new_tree(node, new, tree.is_some(), cx)),
            Sheet::Branch(new) => bar.child(self.branch_sheet(node, new, cx)),
            Sheet::Combine => bar.child(self.combine_sheet(node, cx)),
            Sheet::Rename(sheet) => bar.child(self.rename_sheet(node, sheet, cx)),
            Sheet::Write(sheet) => bar.child(self.writing_sheet(node, sheet, cx)),
            Sheet::Merge(method) => bar.child(self.merge_sheet(node, *method, cx)),
            Sheet::Commit(new) => {
                bar.children(tree.map(|tree| self.commit_sheet(&node.name, tree, new, cx)))
            }
        }
    }

    fn cancel(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        button("cancel", "Cancel", false).on_click(cx.listener(|this, _, _, cx| {
            this.sheet = Sheet::Closed;
            cx.notify();
        }))
    }

    fn new_tree(
        &self,
        node: &Node,
        new: &NewTree,
        taken: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let choice = |label: String, branch: bool, cx: &mut Context<Self>| {
            segment(label, new.branch == branch).on_click(cx.listener(move |this, _, _, cx| {
                if let Sheet::New(new) = &mut this.sheet {
                    new.branch = branch;
                }
                cx.notify();
            }))
        };
        let same = (!taken).then(|| choice("This branch".into(), false, cx));
        let choices = segments()
            .children(same)
            .child(choice("A new branch".into(), true, cx));
        let field = |label: &'static str, input: &Entity<InputState>| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(muted(label).w(ui(56.)))
                .child(div().flex_1().min_w_0().child(Input::new(input).h(ui(26.))))
        };
        let start = match (new.branch, node.commits.first()) {
            (true, Some(commit)) => format!(
                "It starts from \u{201c}{}\u{201d}, the last commit of {}. ",
                commit.title,
                short(&node.name)
            ),
            (true, None) => format!("It starts where {} is. ", short(&node.name)),
            (false, _) => String::new(),
        };
        let files = self.branches.iter().flat_map(|branches| &branches.trees);
        let files = files.filter(|tree| !tree.files.is_empty()).count();
        let stay = match files {
            0 => "",
            _ => "Uncommitted files stay in the worktrees they are in.",
        };
        let fill = (!new.submodules.is_empty()).then(|| {
            let label = match &new.submodules[..] {
                [one] => format!("Also get its submodule {one}"),
                all => format!("Also get its {} submodules", all.len()),
            };
            Checkbox::new("submodules")
                .label(label)
                .checked(new.fill)
                .on_click(cx.listener(|this, on: &bool, _, cx| {
                    if let Sheet::New(new) = &mut this.sheet {
                        new.fill = *on;
                    }
                    cx.notify();
                }))
        });
        let ready = !new.folder.read(cx).value().trim().is_empty()
            && (!new.branch || !new.name.read(cx).value().trim().is_empty());
        let create = button("create", "Create", true)
            .when(!ready, |button| button.opacity(0.5))
            .on_click(cx.listener(|this, _, _, cx| this.make_tree(cx)));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().flex().child(choices))
            .children(new.branch.then(|| field("Branch", &new.name)))
            .child(field("Folder", &new.folder))
            .child(muted(format!("In {}", self.beside().display())))
            .children(fill)
            .children(
                (!start.is_empty() || !stay.is_empty()).then(|| muted(format!("{start}{stay}"))),
            )
            .child(div().flex().gap_2().child(create).child(self.cancel(cx)))
    }
}

#[cfg(test)]
impl MapView {
    /// The message on the map, how far it is zoomed, and where the first branch
    /// is in the window.
    pub fn shown(&mut self, window: &Window) -> (Option<String>, f32, Point<Pixels>) {
        let spot = self.layout.spots[0];
        let zoomed = |length| theme::zoomed(length, self.zoom);
        let from_origin = point(zoomed(spot.x), zoomed(spot.y));
        let message = self.message.as_ref().map(|m| m.text.to_string());
        let corner = self.corner.get();
        (
            message,
            self.zoom,
            corner + self.origin(window) + from_origin,
        )
    }

    pub fn say_for_test(&mut self, failed: bool, cx: &mut Context<Self>) {
        self.say("said", failed);
        cx.notify();
    }
}

/// A line from a branch to what it builds on.
struct Edge {
    from: Point<Pixels>,
    to: Point<Pixels>,
    start: Pixels,
    end: Pixels,
    on: bool,
    clash: bool,
    faded: bool,
    zoom: f32,
}

impl Edge {
    fn paint(&self, origin: Point<Pixels>, window: &mut Window) {
        let (from, to) = (origin + self.from, origin + self.to);
        let (across, down) = (f32::from(to.x - from.x), f32::from(to.y - from.y));
        let length = across.hypot(down).max(1.);
        let (across, down) = (across / length, down / length);
        let at = |far: Pixels, aside: Pixels| {
            point(
                from.x + far * across - aside * down,
                from.y + far * down + aside * across,
            )
        };
        let mut line = |a: Point<Pixels>, b: Point<Pixels>, colour: theme::Color| {
            let mut path = PathBuilder::stroke(px(if self.on { 3.5 } else { 2. }));
            path.move_to(a);
            path.line_to(b);
            if let Ok(path) = path.build() {
                let mut colour = rgb(colour);
                if self.faded {
                    colour.a = 0.2;
                }
                window.paint_path(path, colour);
            }
        };
        let end = px(length) - self.end;
        let plain = if self.on { theme::TEXT } else { theme::PRESSED };
        if !self.clash {
            line(at(self.start, px(0.)), at(end, px(0.)), plain);
            return;
        }
        // It ends short of the base, at two bars that do not meet.
        let zoomed = |length| theme::zoomed(length, self.zoom);
        let (stop, go) = (self.start + zoomed(10.), self.start + zoomed(20.));
        let bar = zoomed(8.);
        line(at(self.start, px(0.)), at(stop, px(0.)), theme::ACCENT);
        line(at(stop, -bar), at(stop, bar), theme::ACCENT);
        line(at(go, -bar), at(go, bar), theme::CONFLICT);
        line(at(go, px(0.)), at(end, px(0.)), theme::CONFLICT);
    }
}

/// Gets the submodules of a worktree, and says which one it is at.
fn fill_tree(tree: &Path, steps: &doing::Steps) -> Result<usize, String> {
    verso_worktree::fill(tree, &|path| {
        steps.say(format!("Getting the submodule {path}"));
    })
}

/// The colour of the letter that says what happened to a file.
fn mark_color(mark: char) -> theme::Color {
    match mark {
        '+' => theme::ADDED,
        '!' => theme::CONFLICT,
        'D' => theme::REMOVED,
        _ => theme::MUTED,
    }
}

fn lower(text: &str) -> String {
    let mut text = text.to_owned();
    if let Some(first) = text.get_mut(..1) {
        first.make_ascii_lowercase();
    }
    text
}

fn uncommitted(files: usize) -> String {
    count(files, "uncommitted file")
}

fn on_view(
    view: &WeakEntity<MapView>,
    label: impl Into<SharedString>,
    act: impl Fn(&mut MapView, &mut Window, &mut Context<MapView>) + 'static,
) -> PopupMenuItem {
    let view = view.clone();
    PopupMenuItem::new(label).on_click(move |_, window, cx| {
        // Fails only if the window has closed.
        let _ = view.update(cx, |view, cx| act(view, window, cx));
    })
}

/// A commit on the line that leads down from the newest one.
pub(crate) fn commit_dot(colour: theme::Color, above: bool, last: bool) -> Div {
    on_line(div().bg(rgb(colour)), above, last)
}

/// The same for one that is only on the remote.
pub(crate) fn incoming_dot(above: bool) -> Div {
    on_line(hollow(div()), above, false)
}

/// How a commit looks that is there, but not here yet.
fn hollow<T: Styled>(dot: T) -> T {
    dot.bg(rgb(theme::EDITOR))
        .border(px(1.5))
        .border_color(rgb(theme::LINK))
}

fn on_line(dot: Div, above: bool, last: bool) -> Div {
    let line = || div().w(px(2.)).flex_1().bg(rgb(theme::CONTROL_LINE));
    div()
        .h_full()
        .w(ui(8.))
        .flex_none()
        .flex()
        .flex_col()
        .items_center()
        .child(line().when(!above && !last, |line| line.opacity(0.)))
        .child(dot.size(ui(8.)).flex_none().rounded_full())
        .child(line().when(last, |line| line.opacity(0.)))
}

/// A word that tells one row from the others.
pub(crate) fn tag(text: &'static str) -> Div {
    div()
        .flex_none()
        .px(ui(6.))
        .rounded_full()
        .bg(rgb(theme::PRESSED))
        .text_size(ui(11.))
        .child(text)
}

fn button(id: &'static str, label: impl Into<SharedString>, main: bool) -> Stateful<Div> {
    let back = if main { theme::PRESSED } else { theme::HOVERED };
    div()
        .id(id)
        .h(ui(28.))
        .px_3()
        .flex()
        .flex_none()
        .items_center()
        .rounded(px(4.))
        .cursor_pointer()
        .bg(rgb(back))
        .hover(|style| style.bg(rgb(theme::SELECTED)))
        .child(label.into())
}

/// Says what merging the branch into its base would do.
fn merge_note(node: &Node, base: Option<&Node>) -> Option<Div> {
    let base = short(&base?.name);
    if node.commits.is_empty() {
        return None;
    }
    let (back, title, files) = match &node.merge {
        Merge::Clean => (
            theme::CURRENT_CHANGE,
            format!("Merges cleanly into {base}"),
            &[][..],
        ),
        Merge::Conflicts(files) => (
            theme::CONFLICT_BACK,
            format!("Conflicts with {base} in {}", count(files.len(), "file")),
            &files[..],
        ),
        Merge::Unknown(_) => (
            theme::CURRENT_CHANGE,
            format!("Git could not tell whether it conflicts with {base}"),
            &[][..],
        ),
    };
    let more = files.len().saturating_sub(6);
    let names = files.iter().take(6).map(|path| {
        div()
            .font_family(theme::code_font())
            .text_size(ui(12.))
            .truncate()
            .child(path.to_string())
    });
    Some(
        div()
            .mx_5()
            .mt_4()
            .px_3()
            .py_2()
            .rounded(px(4.))
            .bg(rgb(back))
            .child(title)
            .children(names)
            .children((more > 0).then(|| muted(format!("and {more} more")))),
    )
}

/// The two lines beside a branch.
fn label(branches: &Branches, index: usize) -> (String, String) {
    let node = &branches.nodes[index];
    let name = short(&node.name);
    let name = match name.chars().count() > MOST_LETTERS {
        true => name
            .chars()
            .take(MOST_LETTERS - 1)
            .chain(['\u{2026}'])
            .collect(),
        false => name.to_owned(),
    };
    let arrows = branches.arrows(node);
    let note = match (node, arrows) {
        (_, arrows) if matches!(node.merge, Merge::Conflicts(_)) => match arrows {
            Some(arrows) => format!("conflicts {arrows}"),
            None => "conflicts".into(),
        },
        (_, Some(arrows)) => arrows,
        (Node { default: true, .. }, _) => "default branch".into(),
        (Node { main: true, .. }, _) => match branches.on(index).count() {
            0 => ago(node.time),
            1 => "1 branch".into(),
            branches => format!("{branches} branches"),
        },
        _ => ago(node.time),
    };
    (name, note)
}

fn files_in(repository: &Repository, commit: &Commit) -> verso_git::Result<Vec<FileLines>> {
    let changes = repository.changes_in(commit)?;
    let files = changes.files.into_iter().filter_map(|file| {
        let path = file.after.as_ref().or(file.before.as_ref())?.path.clone();
        let lines = match file.body {
            Body::Binary => None,
            Body::Text(hunks) => {
                let lines = hunks.iter().flat_map(|hunk| &hunk.lines);
                Some(
                    lines.fold((0, 0), |(added, removed), line| match line.origin {
                        LineOrigin::Added { .. } => (added + 1, removed),
                        LineOrigin::Removed { .. } => (added, removed + 1),
                        LineOrigin::Context { .. } => (added, removed),
                    }),
                )
            }
        };
        Some((path, lines))
    });
    Ok(files.collect())
}

impl Render for MapView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.drawn = true;
        // The branches are placed for the room there is.
        self.origin(window);
        if self.asleep {
            self.follow(cx);
        }
        if !cx.has_active_drag() {
            self.dragged = None;
        }
        if let Some(command) = self.ready.take() {
            cx.defer_in(window, move |this, window, cx| {
                this.run_now(command, window, cx);
            });
        }
        let page = div().size_full().flex().bg(rgb(theme::EDITOR));
        if let Some(why) = &self.no_git {
            let make = cx.listener(|_, _, _, cx| cx.emit(MapEvent::MakeRepository));
            return page.child(no_git::offer(why, make));
        }
        if let Some(problem) = &self.problem {
            return page.child(notice(problem.clone()));
        }
        let Some(branches) = &self.branches else {
            return page.child(notice("Reading the branches"));
        };
        let top = self.top_bar(branches, cx).into_any_element();
        if !self.is_busy() {
            self.let_message_go(cx);
        }
        let map = self.map(window, cx);
        page.flex_col().child(top).child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .flex()
                        .flex_col()
                        .child(map)
                        .child(self.tiles(cx)),
                )
                .child(self.side(cx)),
        )
    }
}
