//! The worktrees open in one window. Each has its own files, edits and chats,
//! and goes on working while another one is shown.

mod calls;
mod guests;
mod phone;

pub(crate) use calls::agent_called;
pub(crate) use guests::Resident;

use crate::agent::News;
use crate::builds;
use crate::command::Command;
use crate::jobs;
use crate::map::{MapEvent, MapView};
use crate::queue_panel::{self, Need, Who};
use crate::recent;
use crate::remote;
use crate::settings;
use crate::vers;
use crate::window::{Place, VersoWindow, WindowEvent, title, warn};
use gpui::{
    App, Context, Entity, EntityId, SharedString, Subscription, SystemNotification, Task, Window,
    prelude::*,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use verso_agent::{READER, Step};
use verso_core::RepoPath;
use verso_git::Repository;

/// Language servers take a lot of memory, so those of a worktree that has been
/// out of view for this long are ended.
const REST: Duration = Duration::from_secs(3 * 60);

pub struct Workspaces {
    /// Never empty.
    open: Vec<Workspace>,
    current: usize,
    /// Of the repository they all belong to.
    map: Entity<MapView>,
    _map_events: Subscription,
    _activation: Subscription,
    /// Follows the queue of heavy commands.
    _queue: Task<()>,
    /// Follows what paired phones want.
    _phones: Task<()>,
    going: Task<()>,
}

struct Workspace {
    root: PathBuf,
    view: Entity<VersoWindow>,
    resting: Task<()>,
    _events: [Subscription; 2],
}

impl Workspace {
    /// As the map calls it.
    fn name(&self) -> String {
        let name = self.root.file_name().unwrap_or(self.root.as_os_str());
        name.to_string_lossy().into_owned()
    }
}

/// Names the notification about a chat. Several Versos can run at once.
fn tag(chat: EntityId) -> String {
    format!("{}-{}", std::process::id(), chat.as_u64())
}

/// The title of a chat as the text of a notification.
fn body(title: &str) -> String {
    let title: String = title.chars().take(120).collect();
    if cfg!(any(windows, target_os = "macos")) {
        return title;
    }
    // Others read it as markup.
    title.replace('&', "&amp;").replace('<', "&lt;")
}

/// What to look at in a worktree.
enum What {
    Nothing,
    File(RepoPath),
    /// All changes since the branch left another one.
    Changes,
    Chat(EntityId),
    /// The agent, with this in the message to it.
    Ask(String),
    /// What the reader runs there.
    Output,
}

impl What {
    fn show(self, view: &Entity<VersoWindow>, window: &mut Window, cx: &mut Context<Workspaces>) {
        view.clone().update(cx, |view, cx| match self {
            Self::Nothing => {}
            Self::Output => view.show_output(true, cx),
            Self::Ask(text) => {
                view.show_agent(cx);
                let agent = view.agent().clone();
                agent.update(cx, |agent, cx| agent.add_to_message(&text, window, cx));
            }
            Self::File(file) => view.open_soon(file, cx),
            Self::Changes => view.review(cx),
            Self::Chat(chat) => {
                // It may have been closed since.
                if let Some(index) = view.chats.index_of(chat) {
                    view.show_chat(index, window, cx);
                }
            }
        });
    }
}

/// What to do once no edits or running agents are in the way.
type Then = Box<dyn FnOnce(&mut Workspaces, &mut Window, &mut Context<Workspaces>)>;

impl Workspaces {
    pub fn new(repository: Repository, window: &mut Window, cx: &mut Context<Self>) -> Self {
        recent::add(repository.root(), cx);
        let (map, events) = Self::new_map(&repository, window, cx);
        let first = Self::workspace(repository, &map, window, cx);
        let this = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            let Some(this) = this.upgrade() else {
                return true;
            };
            let free = |open: &Workspace| open.view.read(cx).can_leave(cx);
            if this.read(cx).open.iter().all(free) {
                this.update(cx, |this, cx| this.save(cx));
                return true;
            }
            this.update(cx, |this, cx| {
                let close: Then = Box::new(|this, window, cx| {
                    this.save(cx);
                    window.remove_window();
                });
                this.before_leaving(0, close, window, cx);
            });
            false
        });
        vers::note_window(cx.weak_entity(), window, cx);
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            this.compare(window, cx);
        });
        let (this, handle) = (cx.weak_entity(), window.window_handle());
        cx.on_system_notification_response(move |response, cx| {
            // Fails only if the window has closed.
            let _ = handle.update(cx, |_, window, cx| {
                this.update(cx, |this, cx| this.answer(&response.tag, window, cx))
            });
        });
        Self {
            open: vec![first],
            current: 0,
            map,
            _map_events: events,
            _activation: activation,
            _queue: builds::follow(window, cx, Self::note_queue),
            _phones: remote::follow(window, cx, Self::phone_called),
            going: Task::ready(()),
        }
    }

    /// Writes what would be written soon, as closing the window ends that.
    fn save(&self, cx: &mut App) {
        for open in &self.open {
            open.view.update(cx, |view, cx| {
                view.chats.save(cx);
                view.kept_frame.save();
                view.leave_shells();
            });
        }
    }

    /// The worktree that is shown.
    pub fn current(&self) -> &Entity<VersoWindow> {
        &self.open[self.current].view
    }

    fn new_map(
        repository: &Repository,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<MapView>, Subscription) {
        let repository = Arc::new(repository.clone());
        let map = cx.new(|cx| MapView::new(repository, window, cx));
        let events = cx.subscribe_in(&map, window, |this, _, event, window, cx| match event {
            MapEvent::Go(path, file) => {
                let what = file.clone().map_or(What::Nothing, What::File);
                this.go(path, what, window, cx);
            }
            MapEvent::Review(path) => this.go(path, What::Changes, window, cx),
            MapEvent::Look(branch) => {
                this.current().clone().update(cx, |view, cx| {
                    view.show_branch(branch.clone(), None, window, cx);
                });
            }
            MapEvent::Commit(commit, file) => {
                // Every worktree has all commits.
                this.current().clone().update(cx, |view, cx| {
                    view.show_commit(commit.clone(), file.clone(), window, cx);
                });
            }
            MapEvent::Ask(path, text) => this.go(path, What::Ask(text.clone()), window, cx),
            MapEvent::MakeRepository => {
                this.current().clone().update(cx, |view, cx| {
                    view.run(Command::MakeRepository, window, cx);
                });
            }
            MapEvent::Changed(path) => {
                // It need not wait until it looks by itself.
                if let Some(open) = this.open.iter().find(|open| open.root == *path) {
                    open.view.update(cx, |view, cx| view.watch(cx));
                }
            }
            MapEvent::Removed(path) => this.forget(path, window, cx),
        });
        (map, events)
    }

    fn workspace(
        repository: Repository,
        map: &Entity<MapView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Workspace {
        window.set_window_title(&title(&repository));
        let root = repository.root().to_owned();
        let view = cx.new(|cx| VersoWindow::new(repository, window, cx));
        view.update(cx, |view, cx| view.set_map(map.clone(), cx));
        let events = [
            cx.observe_in(&view, window, |this, _, window, cx| {
                this.compare(window, cx)
            }),
            cx.subscribe_in(&view, window, |this, _, event, window, cx| match event {
                WindowEvent::GoToAgent(session, step) => {
                    this.go_to_agent(*session, step, window, cx);
                }
                WindowEvent::Stop(step) => this.stop(step, cx),
                WindowEvent::GoToAddress(address) => this.go_to_address(address, window, cx),
                WindowEvent::Call(chat, call) => this.call(*chat, (**call).clone(), window, cx),
                WindowEvent::Report(chat, to, text) => this.report(*chat, to, text, cx),
                WindowEvent::GoToOutput(root) => this.go(root, What::Output, window, cx),
                WindowEvent::Go(path, chat) => this.go(path, What::Chat(*chat), window, cx),
                WindowEvent::Walk(root, back) => this.walk(root, *back, window, cx),
                WindowEvent::Open(repository) => this.open_folder(repository, window, cx),
                WindowEvent::Quit => {
                    let quit: Then = Box::new(|_, _, cx| cx.quit());
                    this.before_leaving(0, quit, window, cx);
                }
            }),
        ];
        Workspace {
            root,
            view,
            resting: Task::ready(()),
            _events: events,
        }
    }

    /// Tells the chats whether their agents wait.
    fn note_queue(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let entries = builds::queue(cx).entries();
        for open in &self.open {
            let chats = &open.view.read(cx).chats;
            let panes = (0..chats.len()).map(|index| chats.pane(index).clone());
            for pane in panes.collect::<Vec<_>>() {
                pane.update(cx, |pane, cx| pane.note_queue(&entries, cx));
            }
        }
        jobs::look(cx);
        // The status bar shows what runs.
        self.current().update(cx, |_, cx| cx.notify());
    }

    /// Stops the agent or the run that a command belongs to.
    fn stop(&self, step: &Step, cx: &mut Context<Self>) {
        for open in &self.open {
            if step.session == READER {
                if open.root == step.root {
                    open.view
                        .update(cx, |view, cx| view.stop_queued(&step.id, cx));
                }
                continue;
            }
            let chats = &open.view.read(cx).chats;
            let mut panes = (0..chats.len()).map(|index| chats.pane(index).clone());
            let pane = panes.find(|pane| pane.read(cx).session() == Some(step.session));
            if let Some(pane) = pane.filter(|pane| pane.read(cx).is_working()) {
                pane.update(cx, |pane, cx| pane.stop(cx));
            }
        }
    }

    /// Shows the chat of an agent at one of its steps.
    fn go_to_agent(
        &mut self,
        session: u64,
        step: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let found = self.open.iter().find_map(|open| {
            let chats = &open.view.read(cx).chats;
            let index = chats.panes(cx).position(|p| p.session() == Some(session))?;
            Some((open.root.clone(), chats.pane(index).clone()))
        });
        if let Some((root, chat)) = found {
            self.go(&root, What::Chat(chat.entity_id()), window, cx);
            chat.update(cx, |chat, cx| chat.show_step(step, cx));
        }
    }

    /// Tells the map which worktrees are in use, and the one on screen what
    /// agents in the others want.
    fn compare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tell_news(window, cx);
        self.note_agents(cx);
        remote::changed(cx);
        let occupied = self.open.iter().filter_map(|open| {
            let why = open.view.read(cx).is_occupied(cx)?;
            Some((open.root.clone(), why))
        });
        let occupied: HashMap<_, _> = occupied.collect();
        let here = self.open[self.current].root.clone();
        let news = self.open.iter().filter_map(|open| {
            let news = open.view.read(cx).chats.panes(cx).filter_map(|p| p.news());
            let what = match news.max_by_key(|news| *news == News::Asks)? {
                News::Stopped => "Agent stopped",
                News::Failed => "Agent failed",
                News::Asks => "Agent asks",
            };
            Some((open.root.clone(), what))
        });
        let news: HashMap<_, _> = news.collect();
        self.map.update(cx, |map, cx| {
            map.set_here(here, occupied, cx);
            map.set_news(news, cx);
        });
        let others = self.open.iter().enumerate();
        let mut others: Vec<_> = others.filter(|(index, _)| *index != self.current).collect();
        // What is over matters more than what goes on.
        others.sort_by_key(|(_, open)| {
            let chats = &open.view.read(cx).chats;
            !chats.panes(cx).any(|pane| pane.news().is_some())
        });
        let wants = others.into_iter().find_map(|(_, open)| {
            let chats = &open.view.read(cx).chats;
            let (chat, state) = chats.state(cx)?;
            let state = SharedString::from(format!("{}: {state}", open.name()));
            Some((open.root.clone(), chats.pane(chat).entity_id(), state))
        });
        let changed = self.note_desk(cx);
        let current = self.current().clone();
        current.update(cx, |view, cx| {
            view.set_elsewhere(wants, cx);
            if changed {
                cx.notify();
            }
        });
    }

    /// Tells the list of the queue who the agents are and which need the reader.
    fn note_desk(&self, cx: &mut Context<Self>) -> bool {
        let (mut agents, mut needs) = (HashMap::new(), Vec::new());
        for open in &self.open {
            let chats = &open.view.read(cx).chats;
            for index in 0..chats.len() {
                let pane = chats.pane(index);
                let (id, pane) = (pane.entity_id(), pane.read(cx));
                let title = pane.talk.title().unwrap_or("New chat").to_owned();
                let need = match pane.news() {
                    _ if pane.talk.ask().is_some() => Some(Need::Answer),
                    Some(News::Asks) => Some(Need::Answer),
                    Some(News::Failed) => Some(Need::Failed),
                    Some(News::Stopped) => Some(Need::Stopped),
                    None => None,
                };
                if let Some(need) = need {
                    needs.push(((open.root.clone(), id, title.clone().into()), need));
                }
                if let Some(session) = pane.session() {
                    let works = pane.is_working();
                    agents.insert(session, Who { title, works });
                }
            }
        }
        // Those that cannot go on come first.
        needs.sort_by_key(|(_, need)| *need as u8);
        queue_panel::note(agents, needs, cx)
    }

    /// Tells the reader which agents stopped or ask, unless they can see it.
    fn tell_news(&self, window: &Window, cx: &mut Context<Self>) {
        for (place, open) in self.open.iter().enumerate() {
            let view = open.view.read(cx);
            let here = place == self.current && window.is_window_active();
            let chats = (0..view.chats.len()).map(|index| {
                let seen = here && view.shows_chat(index);
                (view.chats.pane(index).clone(), seen)
            });
            for (pane, seen) in chats.collect::<Vec<_>>() {
                if pane.read(cx).news().is_none() {
                    continue;
                }
                let tag = tag(pane.entity_id());
                if seen {
                    pane.update(cx, |pane, cx| pane.seen(cx));
                    cx.dismiss_system_notification(&tag).detach();
                    continue;
                }
                let news = pane.update(cx, |pane, _| pane.tell());
                let Some(news) = news.filter(|_| settings::get(cx).notify) else {
                    continue;
                };
                let what = match news {
                    News::Stopped => "Agent stopped in",
                    News::Failed => "Agent failed in",
                    News::Asks => "Agent asks for an answer in",
                };
                let title = pane.read(cx).talk.title().unwrap_or("New chat");
                cx.show_system_notification(SystemNotification {
                    tag: tag.into(),
                    title: format!("{what} {}", open.name()).into(),
                    body: body(title).into(),
                    actions: Vec::new(),
                });
            }
        }
    }

    /// Shows the chat that a notification was about.
    fn answer(&mut self, answered: &str, window: &mut Window, cx: &mut Context<Self>) {
        let found = self.open.iter().find_map(|open| {
            let chats = &open.view.read(cx).chats;
            let mut ids = (0..chats.len()).map(|index| chats.pane(index).entity_id());
            Some((open.root.clone(), ids.find(|id| tag(*id) == answered)?))
        });
        window.activate_window();
        if let Some((root, chat)) = found {
            self.go(&root, What::Chat(chat), window, cx);
        }
    }

    /// Shows a worktree, and remembers there which one the reader came from.
    fn show(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index != self.current {
            let here = self.open[self.current].root.clone();
            self.current()
                .update(cx, |view, _| view.places_ahead.clear());
            self.open[index].view.update(cx, |view, _| {
                view.places_ahead.clear();
                view.places_behind.push(Place::Worktree(here));
            });
        }
        self.put_on_screen(index, window, cx);
    }

    /// Goes back, or else forward, to a worktree as the reader left it.
    fn walk(&mut self, root: &Path, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.open.iter().position(|open| open.root == root) else {
            // It was removed since, so what came before it is next.
            let view = self.current().clone();
            view.update(cx, |view, cx| view.walk_places(back, window, cx));
            return;
        };
        let here = Place::Worktree(self.open[self.current].root.clone());
        self.open[index].view.update(cx, |view, _| match back {
            true => view.places_ahead.push(here),
            false => view.places_behind.push(here),
        });
        self.put_on_screen(index, window, cx);
    }

    fn put_on_screen(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.current;
        self.current = index;
        for (place, open) in self.open.iter_mut().enumerate() {
            if place == index {
                open.resting = Task::ready(());
            } else if place == before {
                let view = open.view.downgrade();
                open.resting = cx.spawn(async move |_, cx| {
                    cx.background_executor().timer(REST).await;
                    // Fails only if the worktree was closed.
                    let _ = view.update(cx, |view, cx| view.rest_languages(cx));
                });
            }
            open.view
                .update(cx, |view, cx| view.set_active(place == index, cx));
        }
        window.set_window_title(&title(&self.current().read(cx).repository));
        self.compare(window, cx);
        cx.notify();
    }

    /// Shows a worktree, and something in it.
    fn go(&mut self, path: &Path, what: What, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.open.iter().position(|open| open.root == path) {
            if index == self.current
                && let What::Chat(chat) = what
            {
                self.current().update(cx, |view, _| {
                    if view.chats.current().entity_id() != chat {
                        view.remember_chat();
                    }
                });
            }
            self.show(index, window, cx);
            what.show(self.current(), window, cx);
            return;
        }
        let path = path.to_owned();
        let opening = Some(path.clone());
        self.map.update(cx, |map, cx| map.set_opening(opening, cx));
        self.going = cx.spawn_in(window, async move |this, cx| {
            let found = path.clone();
            let found = cx
                .background_executor()
                .spawn(async move { Repository::discover(&found) });
            let found = found.await;
            // Fails only if the window has closed.
            let _ = this.update_in(cx, |this, window, cx| {
                this.map.update(cx, |map, cx| map.set_opening(None, cx));
                match found {
                    Ok(repository) => {
                        // An agent may have opened it in the meantime.
                        let mut open = this.open.iter();
                        if let Some(index) = open.position(|open| open.root == repository.root()) {
                            this.show(index, window, cx);
                            what.show(this.current(), window, cx);
                            return;
                        }
                        let map = this.map.clone();
                        let new = Self::workspace(repository, &map, window, cx);
                        what.show(&new.view, window, cx);
                        this.open.push(new);
                        this.show(this.open.len() - 1, window, cx);
                    }
                    Err(error) => warn(
                        "This worktree could not be opened",
                        &error.to_string(),
                        window,
                        cx,
                    ),
                }
            });
        });
    }

    /// Shows a folder. One of another repository replaces everything here.
    fn open_folder(
        &mut self,
        repository: &Repository,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = repository.root().to_owned();
        let known = self.open.iter().any(|open| open.root == root);
        if known || self.map.read(cx).has_tree(&root) {
            recent::add(&root, cx);
            self.go(&root, What::Nothing, window, cx);
            return;
        }
        let repository = repository.clone();
        let replace: Then = Box::new(move |this, window, cx| {
            this.save(cx);
            for open in &this.open {
                open.view.update(cx, |view, cx| view.chats.close(cx));
            }
            recent::add(repository.root(), cx);
            // It would open a worktree of the repository that is left.
            this.going = Task::ready(());
            let (map, events) = Self::new_map(&repository, window, cx);
            this.open = vec![Self::workspace(repository, &map, window, cx)];
            this.map = map;
            this._map_events = events;
            this.put_on_screen(0, window, cx);
        });
        self.before_leaving(0, replace, window, cx);
    }

    /// Closes a worktree that is gone.
    fn forget(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        queue_panel::set_star(path, false, cx);
        let index = self.open.iter().position(|open| open.root == path);
        // The one on screen cannot be removed.
        if let Some(index) = index.filter(|&index| index != self.current) {
            let view = self.open[index].view.clone();
            view.update(cx, |view, cx| {
                view.chats.close(cx);
                view.forget_shells();
            });
            self.open.remove(index);
            if index < self.current {
                self.current -= 1;
            }
            self.compare(window, cx);
        }
    }

    /// Asks about unsaved edits, working agents and what runs, one worktree after the
    /// other, and goes on unless the reader wants to stay.
    fn before_leaving(
        &mut self,
        from: usize,
        then: Then,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let occupied = |index: &usize| !self.open[*index].view.read(cx).can_leave(cx);
        let Some(index) = (from..self.open.len()).find(occupied) else {
            then(self, window, cx);
            return;
        };
        if index != self.current {
            self.show(index, window, cx);
        }
        let this = cx.weak_entity();
        self.current().clone().update(cx, |view, cx| {
            view.before_leaving(window, cx, move |_, window, cx| {
                window.defer(cx, move |window, cx| {
                    // Fails only if the window has closed.
                    let _ = this.update(cx, |this, cx| {
                        this.before_leaving(index + 1, then, window, cx);
                    });
                });
            });
        });
    }
}

impl Render for Workspaces {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.current().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::branches::tests::sample;
    use crate::code::tests::{git, settle};
    use gpui::{TestAppContext, VisualTestContext};

    /// The map of the sample, whose second worktree has `feat/one`.
    fn open<'a>(
        directory: &Path,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Workspaces>, &'a mut VisualTestContext) {
        let root = sample(directory);
        cx.update(|cx| crate::init(None, cx));
        let repository = Repository::discover(&root).unwrap();
        let (this, cx) = cx.add_window_view(|window, cx| Workspaces::new(repository, window, cx));
        this.update_in(cx, |this, window, cx| {
            let view = this.current().clone();
            view.update(cx, |view, cx| {
                view.run(crate::Command::ShowBranches, window, cx);
            });
        });
        settle(cx);
        settle(cx);
        (this, cx)
    }

    fn go(this: &Entity<Workspaces>, path: &Path, cx: &mut VisualTestContext) {
        this.update_in(cx, |this, window, cx| {
            this.go(path, What::Nothing, window, cx)
        });
        settle(cx);
        settle(cx);
    }

    /// The branch that a worktree is on.
    fn head(tree: &Path) -> String {
        let trees = Repository::discover(tree).unwrap().worktrees().unwrap();
        let tree = trees.into_iter().find(|other| other.path == tree);
        tree.and_then(|tree| tree.branch).unwrap_or_default()
    }

    fn check_out(this: &Entity<Workspaces>, branch: &str, tree: &Path, cx: &mut VisualTestContext) {
        this.update(cx, |this, cx| {
            this.map
                .update(cx, |map, cx| map.check_out(branch, tree, cx));
        });
        settle(cx);
        settle(cx);
    }

    #[gpui::test]
    fn the_map_says_at_once_what_is_being_done(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (this, cx) = open(directory.path(), cx);
        let first = this.read_with(cx, |this, _| this.open[0].root.clone());
        let map = this.read_with(cx, |this, _| this.map.clone());
        let second = first.with_file_name("second");
        map.update(cx, |map, cx| {
            map.check_out("fix/four", &second, cx);
            assert_eq!(map.progress().unwrap(), "Switching to four\u{2026}");
            // Another one has to wait, and is told so.
            map.check_out("feat/two", &second, cx);
            let message = map.busy_message().unwrap();
            assert!(message.contains("Please wait"), "{message}");
        });
        settle(cx);
        settle(cx);
        assert_eq!(head(&second), "fix/four");
        map.read_with(cx, |map, _| {
            assert!(map.progress().is_none() && map.is_settled());
        });
    }

    #[gpui::test]
    fn the_map_zooms_where_the_mouse_is_and_messages_leave(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (this, cx) = open(directory.path(), cx);
        let map = this.read_with(cx, |this, _| this.map.clone());
        let shown =
            |cx: &mut VisualTestContext| map.update_in(cx, |map, window, _| map.shown(window));
        let (_, _, branch) = shown(cx);
        for (scrolled, larger) in [(60., true), (-150., false)] {
            cx.simulate_event(gpui::ScrollEvent {
                position: branch,
                delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(scrolled))),
                ..Default::default()
            });
            settle(cx);
            let (_, zoom, now) = shown(cx);
            assert_eq!(zoom > 1., larger);
            assert!(
                (now - branch).magnitude() < 1.,
                "{branch:?} moved to {now:?}"
            );
        }

        // What went wrong stays until the reader has seen it.
        for (failed, left) in [(false, None), (true, Some("said"))] {
            map.update(cx, |map, cx| map.say_for_test(failed, cx));
            settle(cx);
            cx.executor()
                .advance_clock(std::time::Duration::from_secs(20));
            settle(cx);
            assert_eq!(shown(cx).0.as_deref(), Some("said"));
            cx.executor()
                .advance_clock(std::time::Duration::from_secs(11));
            settle(cx);
            assert_eq!(shown(cx).0.as_deref(), left);
        }
    }

    #[gpui::test]
    fn a_click_on_a_worktree_stays_on_the_map(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (this, cx) = open(directory.path(), cx);
        let second = this.read_with(cx, |this, _| this.open[0].root.with_file_name("second"));
        let tile = cx.debug_bounds("tree-second").unwrap().center();
        cx.simulate_click(tile, gpui::Modifiers::default());
        settle(cx);
        let state = |cx: &mut VisualTestContext| {
            this.read_with(cx, |this, cx| {
                let selected = this.map.read(cx).selected().map(str::to_owned);
                let map = this.current().read(cx).map_open;
                (selected, map, this.open[this.current].root == second)
            })
        };
        assert_eq!(state(cx), (Some("feat/one".into()), true, false));
        cx.simulate_event(gpui::MouseDownEvent {
            position: tile,
            click_count: 2,
            ..Default::default()
        });
        cx.simulate_event(gpui::MouseUpEvent {
            position: tile,
            click_count: 2,
            ..Default::default()
        });
        settle(cx);
        settle(cx);
        let (_, map, there) = state(cx);
        assert!(!map && there);
    }

    #[gpui::test]
    fn edits_stay_with_their_worktree(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (this, cx) = open(directory.path(), cx);
        let first = this.read_with(cx, |this, _| this.open[0].root.clone());
        let second = first.with_file_name("second");
        go(&this, &second, cx);
        this.update(cx, |this, cx| {
            assert_eq!(this.open[this.current].root, second);
            let view = this.current().clone();
            view.update(cx, |view, cx| view.open_path(&RepoPath::new("a.txt"), cx));
        });
        settle(cx);
        cx.simulate_input("x");
        let unsaved = |this: &Entity<Workspaces>, cx: &mut VisualTestContext| {
            this.read_with(cx, |this, cx| this.current().read(cx).unsaved().len())
        };
        assert_eq!(unsaved(&this, cx), 1);

        go(&this, &first, cx);
        assert_eq!(unsaved(&this, cx), 0);
        // The edits would no longer fit the files of another branch.
        check_out(&this, "fix/four", &second, cx);
        assert_eq!(head(&second), "feat/one");

        // Leaving asks about the worktree that is out of view, and shows it.
        let left = std::rc::Rc::new(std::cell::Cell::new(false));
        let leave = |cx: &mut VisualTestContext| {
            let left = left.clone();
            this.update_in(cx, |this, window, cx| {
                let then: Then = Box::new(move |_, _, _| left.set(true));
                this.before_leaving(0, then, window, cx);
            });
            settle(cx);
        };
        leave(cx);
        assert!(cx.has_pending_prompt() && !left.get());
        cx.simulate_prompt_answer("Cancel");
        settle(cx);
        assert!(!left.get());
        this.read_with(cx, |this, _| assert_eq!(this.current, 1));
        assert_eq!(unsaved(&this, cx), 1);
    }

    #[gpui::test]
    fn recent_folders_can_be_opened_again(cx: &mut TestAppContext) {
        use crate::command::OpenRecent;
        let directory = tempfile::tempdir().unwrap();
        let (this, cx) = open(directory.path(), cx);
        let root = |cx: &mut VisualTestContext| {
            this.read_with(cx, |this, _| this.open[this.current].root.clone())
        };
        let known = |cx: &mut VisualTestContext| cx.update(|_, cx| recent::folders(cx).to_vec());
        let first = root(cx);
        assert_eq!(known(cx), std::slice::from_ref(&first));

        let other = tempfile::tempdir().unwrap();
        let repository = Repository::open(other.path()).unwrap();
        let second = repository.root().to_owned();
        this.update_in(cx, |this, window, cx| {
            this.open_folder(&repository, window, cx);
        });
        settle(cx);
        assert_eq!(root(cx), second);
        assert_eq!(known(cx), [second.clone(), first.clone()]);

        // The folder on screen is not in the menu, so this is the first one.
        cx.simulate_click(
            gpui::point(gpui::px(24.), gpui::px(18.)),
            gpui::Modifiers::default(),
        );
        settle(cx);
        cx.simulate_keystrokes("down down right");
        settle(cx);
        cx.simulate_keystrokes("enter");
        settle(cx);
        settle(cx);
        assert_eq!(root(cx), first);
        assert_eq!(known(cx), [first.clone(), second.clone()]);

        // One that is gone leaves the list.
        drop(other);
        cx.dispatch_action(OpenRecent(second));
        settle(cx);
        settle(cx);
        assert!(cx.has_pending_prompt());
        assert_eq!((root(cx), known(cx)), (first.clone(), vec![first]));
    }

    #[gpui::test]
    fn the_mouse_goes_back_to_where_the_reader_was(cx: &mut TestAppContext) {
        use gpui::{Modifiers, MouseButton, NavigationDirection, point, px};
        let directory = tempfile::tempdir().unwrap();
        let (this, cx) = open(directory.path(), cx);
        let first = this.read_with(cx, |this, _| this.open[0].root.clone());
        let second = first.with_file_name("second");
        let press = |direction, cx: &mut VisualTestContext| {
            let place = point(px(300.), px(300.));
            let button = MouseButton::Navigate(direction);
            cx.simulate_mouse_down(place, button, Modifiers::default());
            cx.simulate_mouse_up(place, button, Modifiers::default());
            settle(cx);
            this.read_with(cx, |this, _| this.current)
        };
        let (back, forward) = (NavigationDirection::Back, NavigationDirection::Forward);
        go(&this, &second, cx);
        assert_eq!(press(back, cx), 0);
        assert_eq!(press(back, cx), 0);
        assert_eq!(press(forward, cx), 1);
        assert_eq!(press(forward, cx), 1);

        // A notification can also be about another chat in the same worktree.
        let chats = |cx: &mut VisualTestContext| {
            this.read_with(cx, |this, cx| {
                let view = this.current().read(cx);
                (view.chats.current_index(), view.layout)
            })
        };
        let view = this.read_with(cx, |this, _| this.current().clone());
        let old = view.read_with(cx, |view, _| view.chats.pane(0).entity_id());
        view.update_in(cx, |view, window, cx| {
            view.agent()
                .clone()
                .update(cx, |pane, cx| pane.send_text("First".into(), cx));
            view.run(crate::Command::NewConversation, window, cx);
            view.set_layout(crate::window::Layout::Code, cx);
        });
        settle(cx);
        let before = chats(cx);
        this.update_in(cx, |this, window, cx| {
            this.answer(&tag(old), window, cx);
        });
        settle(cx);
        assert_eq!(chats(cx), (0, crate::window::Layout::Both));
        assert_eq!(press(back, cx), 1);
        assert_eq!(chats(cx), before);
        assert_eq!(press(back, cx), 0);

        // One that is gone is passed over.
        this.update_in(cx, |this, window, cx| this.forget(&second, window, cx));
        assert_eq!(press(forward, cx), 0);
    }

    #[gpui::test]
    fn branches_are_checked_out_only_where_nothing_is_lost(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (this, cx) = open(directory.path(), cx);
        let first = this.read_with(cx, |this, _| this.open[0].root.clone());
        let second = first.with_file_name("second");
        check_out(&this, "fix/four", &second, cx);
        assert_eq!(head(&second), "fix/four");
        this.update(cx, |this, cx| this.map.update(cx, |map, cx| map.undo(cx)));
        settle(cx);
        settle(cx);
        assert_eq!(head(&second), "feat/one");

        // Another worktree has it.
        check_out(&this, "main", &second, cx);
        assert_eq!(head(&second), "feat/one");

        // The map has not noticed this file yet, but Git is asked again.
        std::fs::write(second.join("a.txt"), "mine\n").unwrap();
        check_out(&this, "fix/four", &second, cx);
        assert_eq!(head(&second), "feat/one");
        let text = std::fs::read_to_string(second.join("a.txt")).unwrap();
        assert_eq!(text, "mine\n");
    }

    #[gpui::test]
    fn worktrees_are_made_and_removed(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (this, cx) = open(directory.path(), cx);
        let first = this.read_with(cx, |this, _| this.open[0].root.clone());
        let second = first.with_file_name("second");
        let map = this.read_with(cx, |this, _| this.map.clone());
        map.update_in(cx, |map, window, cx| map.start_tree("fix/four", window, cx));
        map.update(cx, |map, cx| map.make_tree(cx));
        settle(cx);
        settle(cx);
        assert_eq!(head(&first.with_file_name("project-four")), "fix/four");

        go(&this, &second, cx);
        go(&this, &first, cx);
        let remove = |answer: &str, cx: &mut VisualTestContext| {
            map.update_in(cx, |map, window, cx| {
                map.remove_tree(second.clone(), window, cx);
            });
            cx.simulate_prompt_answer(answer);
            settle(cx);
            settle(cx);
        };
        remove("Cancel", cx);
        assert!(second.exists());
        std::fs::write(second.join("new.txt"), "mine\n").unwrap();
        remove("Remove", cx);
        assert!(second.join("new.txt").exists());
        std::fs::remove_file(second.join("new.txt")).unwrap();
        remove("Remove", cx);
        assert!(!second.exists());
        this.read_with(cx, |this, _| assert_eq!(this.open.len(), 1));
        // Its branch is still there.
        git(&first, &["rev-parse", "--verify", "-q", "feat/one"]);
    }

    /// What a branch or another name stands for.
    fn commit_of(tree: &Path, name: &str) -> String {
        let args = ["rev-parse", "--verify", "-q", name];
        let output = verso_core::git_command(tree).args(args).output().unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn set_name(tree: &Path) {
        git(tree, &["config", "user.name", "Test"]);
        git(tree, &["config", "user.email", "test@example.invalid"]);
        git(tree, &["config", "commit.gpgsign", "false"]);
    }

    #[gpui::test]
    fn work_goes_from_a_new_branch_to_a_remote(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (this, cx) = open(directory.path(), cx);
        let first = this.read_with(cx, |this, _| this.open[0].root.clone());
        let map = this.read_with(cx, |this, _| this.map.clone());
        set_name(&first);
        let origin = directory.path().join("origin.git");
        git(
            directory.path(),
            &["init", "-q", "--bare", origin.to_str().unwrap()],
        );
        git(
            &first,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        std::fs::write(first.join("a.txt"), "edited\n").unwrap();
        std::fs::write(first.join("b.txt"), "new\n").unwrap();
        let run = |command, cx: &mut VisualTestContext| {
            this.update_in(cx, |this, window, cx| {
                let view = this.current().clone();
                view.update(cx, |view, cx| view.run(command, window, cx));
            });
            settle(cx);
            settle(cx);
        };

        // With work going on, enter only makes the branch.
        let start = head(&first);
        run(crate::Command::NewBranch, cx);
        cx.simulate_input("other");
        cx.simulate_keystrokes("enter");
        settle(cx);
        settle(cx);
        assert_eq!(head(&first), start);
        assert_eq!(commit_of(&first, "other"), commit_of(&first, "HEAD"));

        // Edits come along to a branch made from what is checked out.
        run(crate::Command::NewBranch, cx);
        map.update(cx, |map, cx| map.choose_go(true, cx));
        cx.simulate_input("feat/new");
        cx.simulate_keystrokes("enter");
        settle(cx);
        settle(cx);
        assert_eq!(head(&first), "feat/new");
        assert_eq!(
            std::fs::read_to_string(first.join("a.txt")).unwrap(),
            "edited\n"
        );

        let before = commit_of(&first, "HEAD");
        run(crate::Command::Commit, cx);
        cx.simulate_input("Two files");
        map.update(cx, |map, cx| {
            map.toggle_file(&RepoPath::new("b.txt"), cx);
            map.commit_files(cx);
        });
        settle(cx);
        settle(cx);
        assert_eq!(commit_of(&first, "HEAD~1"), before);
        assert_eq!(commit_of(&first, "HEAD:b.txt"), "");
        assert!(first.join("b.txt").exists());
        map.update(cx, |map, cx| map.undo(cx));
        settle(cx);
        settle(cx);
        assert_eq!(commit_of(&first, "HEAD"), before);

        run(crate::Command::Push, cx);
        assert_eq!(commit_of(&origin, "feat/new"), before);
        // One that others start from asks first.
        git(&first, &["stash", "-qu"]);
        git(&first, &["switch", "-q", "main"]);
        run(crate::Command::Push, cx);
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        settle(cx);
        assert_eq!(commit_of(&origin, "main"), "");
    }

    #[gpui::test]
    fn both_sides_of_a_branch_can_be_combined(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (this, cx) = open(directory.path(), cx);
        let first = this.read_with(cx, |this, _| this.open[0].root.clone());
        let map = this.read_with(cx, |this, _| this.map.clone());
        set_name(&first);
        git(
            directory.path(),
            &["init", "-q", "--bare", "-b", "main", "origin"],
        );
        git(&first, &["remote", "add", "origin", "../origin"]);
        // Commits `file` as someone else would, and then one here.
        let split = |theirs: &str, mine: &str| {
            for (file, last) in [(theirs, false), (mine, true)] {
                if last {
                    git(&first, &["push", "-qf", "origin", "main"]);
                    git(&first, &["reset", "-q", "--hard", "HEAD~1"]);
                }
                std::fs::write(first.join(file), format!("{last}\n")).unwrap();
                git(&first, &["add", "."]);
                git(&first, &["commit", "-qm", file]);
            }
            // As if the commit of the other one had never been here.
            git(&first, &["reflog", "expire", "--expire=all", "--all"]);
        };
        let run = |command, cx: &mut VisualTestContext| {
            map.update(cx, |map, cx| map.run(command, cx));
            for _ in 0..3 {
                settle(cx);
            }
        };
        let click = |what: &'static str, cx: &mut VisualTestContext| {
            let place = cx.debug_bounds(what).expect(what).center();
            cx.simulate_click(place, gpui::Modifiers::default());
            for _ in 0..3 {
                settle(cx);
            }
        };
        split("theirs.txt", "mine.txt");
        let mine = commit_of(&first, "main");
        run(crate::Command::ShowBranches, cx);
        click("combine", cx);
        click("way-rebase", cx);
        assert_eq!(
            commit_of(&first, "main~1"),
            commit_of(&first, "origin/main")
        );
        assert!(!cx.has_pending_prompt());
        assert!(first.join("mine.txt").exists() && first.join("theirs.txt").exists());
        map.update(cx, |map, cx| map.undo(cx));
        settle(cx);
        settle(cx);
        assert_eq!(commit_of(&first, "main"), mine);

        // Pulling leads to the same choice. With a conflict it is for an agent.
        split("same.txt", "same.txt");
        run(crate::Command::Pull, cx);
        assert!(cx.debug_bounds("way-rebase").is_none());
        click("way-ask-agent", cx);
        let draft = this.read_with(cx, |this, cx| {
            let view = this.current().read(cx);
            view.agent().read(cx).talk.draft.clone()
        });
        assert!(draft.contains("- `same.txt`"), "{draft}");

        // The same change under another name.
        git(
            &first,
            &["commit", "-q", "--amend", "-m", "Reworded", "--allow-empty"],
        );
        git(&first, &["push", "-qf", "origin", "main"]);
        let there = commit_of(&first, "main");
        git(&first, &["commit", "-q", "--amend", "-m", "As it was"]);
        git(&first, &["reflog", "expire", "--expire=all", "--all"]);
        let here = commit_of(&first, "main");
        run(crate::Command::ShowBranches, cx);
        this.update_in(cx, |this, window, cx| {
            let view = this.current().clone();
            view.update(cx, |view, cx| {
                view.run(crate::Command::ShowBranches, window, cx);
            });
        });
        settle(cx);
        settle(cx);
        click("take-remote", cx);
        assert_eq!(commit_of(&first, "main"), there);
        map.update(cx, |map, cx| map.undo(cx));
        settle(cx);
        settle(cx);
        assert_eq!(commit_of(&first, "main"), here);
    }

    #[gpui::test]
    fn joining_and_deleting_can_be_undone(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (this, cx) = open(directory.path(), cx);
        let first = this.read_with(cx, |this, _| this.open[0].root.clone());
        let map = this.read_with(cx, |this, _| this.map.clone());
        set_name(&first);
        let wait = |cx: &mut VisualTestContext| {
            settle(cx);
            settle(cx);
        };
        let two = commit_of(&first, "feat/two");
        let delete = |answer: &str, cx: &mut VisualTestContext| {
            map.update_in(cx, |map, window, cx| map.delete("feat/two", window, cx));
            wait(cx);
            cx.simulate_prompt_answer(answer);
            wait(cx);
        };
        delete("Cancel", cx);
        assert_eq!(commit_of(&first, "feat/two"), two);
        delete("Delete", cx);
        assert_eq!(commit_of(&first, "feat/two"), "");
        map.update(cx, |map, cx| map.undo(cx));
        wait(cx);
        assert_eq!(commit_of(&first, "feat/two"), two);

        // `feat/one` conflicts with it, `docs` does not.
        let main = commit_of(&first, "main");
        git(&first, &["switch", "-qc", "docs"]);
        std::fs::write(first.join("docs.txt"), "docs\n").unwrap();
        git(&first, &["add", "."]);
        git(&first, &["commit", "-qm", "Docs"]);
        git(&first, &["switch", "-q", "main"]);
        map.update(cx, |map, cx| map.run(crate::Command::ShowBranches, cx));
        wait(cx);
        let merge = |name: &'static str, cx: &mut VisualTestContext| {
            map.update_in(cx, |map, window, cx| map.merge_into_base(name, window, cx));
            wait(cx);
            cx.simulate_prompt_answer("Merge");
            wait(cx);
        };
        merge("feat/one", cx);
        assert_eq!(commit_of(&first, "main"), main);
        merge("docs", cx);
        assert_eq!(commit_of(&first, "main"), commit_of(&first, "docs"));
        map.update(cx, |map, cx| map.undo(cx));
        wait(cx);
        assert_eq!(commit_of(&first, "main"), main);
        assert!(!first.join("docs.txt").exists());
    }

    #[gpui::test]
    fn agents_out_of_view_say_when_they_stop(cx: &mut TestAppContext) {
        use verso_agent::{Ask, Event};
        let directory = tempfile::tempdir().unwrap();
        let (this, cx) = open(directory.path(), cx);
        let first = this.read_with(cx, |this, _| this.open[0].root.clone());
        let second = first.with_file_name("second");
        cx.update(|window, _| window.activate_window());
        go(&this, &second, cx);
        let pane = |index: usize, cx: &mut VisualTestContext| {
            this.read_with(cx, |this, cx| {
                this.open[index].view.read(cx).chats.current().clone()
            })
        };
        let show = |index: usize, cx: &mut VisualTestContext| {
            this.update_in(cx, |this, window, cx| {
                let view = this.open[index].view.clone();
                view.update(cx, |view, cx| view.show_chat(0, window, cx));
            });
            settle(cx);
        };
        let ask = |cx: &mut VisualTestContext, index: usize| {
            let pane = pane(index, cx);
            pane.update_in(cx, |pane, window, cx| {
                pane.set_message("Fix <T>".into(), window, cx);
                pane.send(window, cx);
            });
            settle(cx);
        };
        let ends = |cx: &mut VisualTestContext, index: usize, error: Option<&str>| {
            let event = Event::Ended {
                error: error.map(str::to_owned),
                result: "Done".into(),
                cost: None,
                window: None,
            };
            let pane = pane(index, cx);
            pane.update(cx, |pane, cx| pane.apply(vec![event], cx));
            settle(cx);
        };
        let titles = |cx: &mut VisualTestContext| {
            let shown = cx.shown_system_notifications();
            let titles = shown.iter().map(|shown| shown.title.to_string());
            titles.collect::<Vec<_>>()
        };

        // The reader sees this one stop.
        show(1, cx);
        ask(cx, 1);
        ends(cx, 1, None);
        assert_eq!(titles(cx), [""; 0]);

        go(&this, &first, cx);
        ask(cx, 1);
        ends(cx, 1, None);
        assert_eq!(titles(cx), ["Agent stopped in second"]);
        let elsewhere = |cx: &mut VisualTestContext| {
            this.read_with(cx, |this, cx| {
                let elsewhere = this.current().read(cx).elsewhere.clone();
                elsewhere.map(|(_, _, what)| what.to_string())
            })
        };
        let what = elsewhere(cx);
        assert_eq!(what.as_deref(), Some("second: The agent has stopped"));

        // The notification leads there, and then it is no longer news.
        let shown = cx.shown_system_notifications().remove(0);
        cx.simulate_system_notification_response(gpui::SystemNotificationResponse {
            tag: shown.tag,
            action_id: None,
        });
        settle(cx);
        this.read_with(cx, |this, cx| {
            assert_eq!(this.current, 1);
            assert!(this.current().read(cx).shows_chat(0));
        });
        assert_eq!(pane(1, cx).read_with(cx, |pane, _| pane.state()), None);
        go(&this, &first, cx);
        assert_eq!(elsewhere(cx), None);

        // Stopping it oneself is no news, a question and a failure are.
        ask(cx, 1);
        pane(1, cx).update(cx, |pane, cx| pane.stop(cx));
        ends(cx, 1, None);
        assert_eq!(titles(cx).len(), 1);
        ask(cx, 1);
        let mut question = Ask::default();
        question.id = "1".into();
        pane(1, cx).update(cx, |pane, cx| pane.apply(vec![Event::Ask(question)], cx));
        settle(cx);
        ends(cx, 1, Some("broken"));
        let new = titles(cx).split_off(1);
        assert_eq!(
            new,
            [
                "Agent asks for an answer in second",
                "Agent failed in second"
            ]
        );

        // The chat is in view here, but the window is not.
        show(0, cx);
        ask(cx, 0);
        cx.deactivate_window();
        ends(cx, 0, None);
        assert_eq!(titles(cx).pop().unwrap(), "Agent stopped in project");
        cx.update(|window, _| window.activate_window());
        settle(cx);
        assert!(pane(0, cx).read_with(cx, |pane, _| pane.news().is_none()));

        cx.update(|_, cx| settings::set(None, "notifications", Some("off".into()), cx));
        let before = titles(cx).len();
        cx.deactivate_window();
        ask(cx, 0);
        ends(cx, 0, None);
        assert_eq!(titles(cx).len(), before);
    }

    /// Takes the place of `gh`: writes down each call, and answers with what is
    /// in the file for it.
    #[cfg(unix)]
    fn stand_in(directory: &Path) -> verso_github::Hub {
        use std::os::unix::fs::PermissionsExt;
        let folder = directory.join("hub");
        std::fs::create_dir(&folder).unwrap();
        let program = folder.join("gh");
        let script = "#!/bin/sh\ncd \"$(dirname \"$0\")\"\necho \"$@\" >> asked\n\
                      cat > input\ncase \"$1 $2 $3\" in\n\
                      'pr list --state=merged') cat merged;;\n'pr list '*) cat open;;\n\
                      'repo view '*) cat rules;;\n'pr create '*) echo https://x.invalid/9;;\n\
                      'pr view '*) cat details;;\nesac\n";
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let details = r#"{"body":"Text","mergeStateStatus":"CLEAN","comments":[],"reviews":[],
            "reviewRequests":[],"statusCheckRollup":[]}"#;
        let rules = r#"{"mergeCommitAllowed":true,"squashMergeAllowed":true,
            "rebaseMergeAllowed":false,"deleteBranchOnMerge":false,"viewerPermission":"ADMIN",
            "viewerDefaultMergeMethod":"SQUASH"}"#;
        for (name, text) in [
            ("open", "[]"),
            ("merged", "[]"),
            ("details", details),
            ("rules", rules),
        ] {
            std::fs::write(folder.join(name), text).unwrap();
        }
        verso_github::Hub::with_program(program, folder)
    }

    #[cfg(unix)]
    fn pull(number: u64, head: &str, base: &str, commit: &str) -> String {
        format!(
            r#"{{"number":{number},"title":"Title","state":"OPEN","isDraft":false,
            "headRefName":"{head}","headRefOid":"{commit}","baseRefName":"{base}",
            "isCrossRepository":false,"author":{{"login":"a"}},"url":"https://x.invalid/{number}",
            "reviewDecision":"","mergeable":"MERGEABLE"}}"#
        )
    }

    #[cfg(unix)]
    #[gpui::test]
    fn pull_requests_are_made_merged_and_reviewed(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (this, cx) = open(directory.path(), cx);
        cx.executor().allow_parking();
        let first = this.read_with(cx, |this, _| this.open[0].root.clone());
        let map = this.read_with(cx, |this, _| this.map.clone());
        set_name(&first);
        // `docs` and `more` form a stack without conflicts.
        for name in ["docs", "more"] {
            git(&first, &["switch", "-qc", name]);
            std::fs::write(first.join(name), "text\n").unwrap();
            git(&first, &["add", "."]);
            git(&first, &["commit", "-qm", name]);
        }
        let origin = directory.path().join("origin.git");
        git(
            directory.path(),
            &["init", "-q", "--bare", origin.to_str().unwrap()],
        );
        git(
            &first,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        git(&first, &["push", "-q", "origin", "main", "docs"]);
        let docs = commit_of(&first, "docs");
        let hub = stand_in(directory.path());
        let folder = directory.path().join("hub");
        let asked = || std::fs::read_to_string(folder.join("asked")).unwrap_or_default();
        let wait = |cx: &mut VisualTestContext| {
            for _ in 0..4 {
                settle(cx);
            }
        };
        let write = |name: &str, pulls: &[String]| {
            std::fs::write(folder.join(name), format!("[{}]", pulls.join(","))).unwrap();
        };
        write("open", &[pull(7, "docs", "main", &docs)]);
        map.update(cx, |map, cx| {
            map.pulls.hub = Some(hub);
            map.run(crate::Command::ShowBranches, cx);
        });
        wait(cx);
        map.read_with(cx, |map, _| {
            assert_eq!(map.pulls.of("docs").map(|pull| pull.number), Some(7));
            assert!(map.pulls.trouble.is_none(), "{:?}", map.pulls.trouble);
        });

        // One for the upper branch is pushed first and goes into the lower one.
        map.update_in(cx, |map, window, cx| {
            map.start_pull("more", window, cx);
            map.send(cx);
        });
        wait(cx);
        assert!(asked().contains("pr create --head=more --base=docs --title=more"));
        let more = commit_of(&first, "more");
        assert_eq!(commit_of(&origin, "more"), more);

        let both = [
            pull(8, "more", "docs", &more),
            pull(7, "docs", "main", &docs),
        ];
        write("open", &both);
        map.update(cx, |map, cx| map.ask_hub(true, cx));
        wait(cx);
        map.update(cx, |map, cx| map.start_merge("docs", cx));
        settle(cx);
        // One of the choices above the button has the same name.
        let button = cx.debug_bounds("act").unwrap().center();
        cx.simulate_click(button, gpui::Modifiers::default());
        // GitHub squashes, and Git learns about it from the remote.
        wait(cx);
        let asked = asked();
        let merge = format!("pr merge 7 --squash --match-head-commit={docs}");
        assert!(asked.contains(&merge), "{asked}");
        assert!(asked.contains("pr edit 8 --base=main"), "{asked}");

        // Afterwards the upper one still has the old commit.
        git(&first, &["switch", "-q", "main"]);
        git(&first, &["merge", "-q", "--squash", "docs"]);
        git(&first, &["commit", "-qm", "docs (#7)"]);
        git(&first, &["push", "-q", "origin", "main"]);
        git(&first, &["switch", "-q", "more"]);
        write("open", &[pull(8, "more", "main", &more)]);
        write("merged", &[pull(7, "docs", "main", &docs)]);
        map.update(cx, |map, cx| map.ask_hub(true, cx));
        wait(cx);
        map.read_with(cx, |map, _| {
            let node = map.named("more").unwrap();
            assert_eq!(node.commits.len(), 2);
            assert_eq!(map.left_over(&node).map(|pull| pull.number), Some(7));
            // It adds only its own file to what is there.
            assert_eq!(node.merge, crate::branches::Merge::Clean);
        });

        // Reviewing shows the changes since it left its base.
        map.update(cx, |map, cx| map.review("more", cx));
        wait(cx);
        this.read_with(cx, |this, cx| {
            let view = this.current().read(cx);
            let snapshot = view.snapshot.as_ref().unwrap();
            assert_eq!(snapshot.base, crate::project::Base::Branch);
            let fork = snapshot.fork.as_ref().unwrap();
            assert_eq!((fork.base.as_str(), fork.pull), ("main", Some(8)));
        });
    }
}
