//! The chats with the agent, each in its own tab. They all go on working,
//! whichever is shown.

use crate::agent::{AgentEvent, AgentPane};
use crate::command::Command;
use crate::letters;
use crate::reviewed::Fingerprint;
use crate::search::repo_path;
use crate::settings;
use crate::theme::{self, rgb, ui};
use crate::window::{
    Layout, TabStrip, VersoWindow, WindowEvent, close_button, command_icon, icon, tab, warn,
};
use gpui::{
    AnyElement, App, ClickEvent, Context, ElementId, Entity, EntityId, FocusHandle, MouseButton,
    PromptLevel, Subscription, Task, Window, div, img, prelude::*, svg,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{ContextMenuExt, DropdownMenu, PopupMenuItem};
use gpui_component::tooltip::Tooltip;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use verso_agent::{Agent, Chat, Conversation, Letter};

pub(crate) const CLAUDE_ICON: &str = "icons/claude.svg";
/// It has colours of its own, which are not to be changed.
pub(crate) const CODEX_ICON: &str = "icons/codex.png";
const SIDE_ICON: &str = "icons/git-fork.svg";
const HELPER_ICON: &str = "icons/bot.svg";

/// The mark of an agent's maker.
pub(crate) fn agent_mark(agent: Agent, size: f32) -> AnyElement {
    match agent {
        Agent::Claude => svg()
            .path(CLAUDE_ICON)
            .flex_none()
            .size(ui(size))
            .text_color(rgb(theme::AGENT))
            .into_any_element(),
        Agent::Codex => img(CODEX_ICON)
            .flex_none()
            .size(ui(size))
            .into_any_element(),
    }
}

pub(crate) struct Chats {
    /// Never empty.
    tabs: Vec<ChatTab>,
    current: usize,
    /// The one that commands are about. It differs while a subagent is shown.
    main: usize,
    folder: Option<Folder>,
    /// Around everything that belongs to the chats.
    pub focus: FocusHandle,
    /// Whether commands for tabs are about chats and not files.
    pub focused: bool,
    strip: TabStrip,
    /// The tab that was clicked for its menu, until the mouse leaves it. What
    /// it says about itself would cover the menu.
    menu_on: Option<usize>,
    /// Reads an earlier chat.
    opening: Task<()>,
}

struct ChatTab {
    pane: Entity<AgentPane>,
    _events: [Subscription; 2],
}

impl ChatTab {
    fn new(pane: Entity<AgentPane>, window: &mut Window, cx: &mut Context<VersoWindow>) -> Self {
        let events = [
            cx.observe(&pane, |_, _, cx| cx.notify()),
            cx.subscribe_in(&pane, window, |this, pane, event, window, cx| {
                this.follow_agent(pane, event, window, cx);
            }),
        ];
        Self {
            pane,
            _events: events,
        }
    }
}

/// Where the chats of one repository are kept, each in a file of its own.
#[derive(Clone)]
struct Folder {
    path: PathBuf,
    /// Starts the names of all files for this repository.
    name: String,
}

impl Folder {
    /// The files of the open chats, oldest first.
    fn files(&self) -> Vec<PathBuf> {
        let entries = std::fs::read_dir(&self.path).into_iter().flatten();
        let files = entries.filter_map(|entry| {
            let path = entry.ok()?.path();
            Some((self.number(&path)?, path))
        });
        let mut files: Vec<_> = files.collect();
        files.sort();
        files.into_iter().map(|(_, path)| path).collect()
    }

    fn new_file(&self) -> PathBuf {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        self.numbered(now.map_or(0, |now| now.as_nanos()))
    }

    fn numbered(&self, number: u128) -> PathBuf {
        self.path.join(format!("{}-{number}.json", self.name))
    }

    /// The number that says where a chat belongs in the order.
    fn number(&self, path: &Path) -> Option<u128> {
        let name = path.file_name()?.to_str()?;
        let number = name.strip_prefix(&self.name)?.strip_suffix(".json")?;
        match number.strip_prefix('-') {
            Some(number) => number.parse().ok(),
            // From before there could be several.
            None => number.is_empty().then_some(0),
        }
    }

    /// Names the file of the chat that was shown last.
    fn current(&self) -> PathBuf {
        self.path.join(format!("{}.current", self.name))
    }
}

/// Reads the chats that were open, and which of them was shown.
fn restore(folder: &Folder) -> (Vec<(PathBuf, Conversation)>, usize) {
    let files = folder.files();
    let mut chats: Vec<_> = std::thread::scope(|scope| {
        let read = files.into_iter().map(|file| {
            scope.spawn(move || {
                let talk = crate::agent::read(&file)?;
                Some((file, talk.restored()))
            })
        });
        let read: Vec<_> = read.collect();
        let read = read.into_iter();
        read.filter_map(|chat| chat.join().ok().flatten()).collect()
    });
    // One is enough to begin a chat with.
    let mut spare = chats.iter().all(|(_, talk)| talk.is_blank());
    chats.retain(|(file, talk)| {
        let keep = !talk.is_blank() || std::mem::take(&mut spare);
        if !keep {
            // It only comes back once more if this fails.
            let _ = std::fs::remove_file(file);
        }
        keep
    });
    let current = std::fs::read_to_string(folder.current()).unwrap_or_default();
    let shown = |(file, _): &(PathBuf, _)| file.file_name() == Path::new(&current).file_name();
    let index = chats.iter().position(shown);
    let index = index.unwrap_or(chats.len().saturating_sub(1));
    (chats, index)
}

impl Chats {
    pub fn open(root: &Path, window: &mut Window, cx: &mut Context<VersoWindow>) -> Self {
        let name = Fingerprint::new([root.as_os_str().as_encoded_bytes()]).to_string();
        // Tests keep no conversations.
        let path = settings::path(cx).and(dirs::data_local_dir());
        let folder = path.map(|path| Folder {
            path: path.join("verso").join("conversations"),
            name,
        });
        let (kept, current) = folder.as_ref().map(restore).unwrap_or_default();
        let mut chats = Self {
            tabs: Vec::new(),
            current,
            main: current,
            folder,
            focus: cx.focus_handle(),
            focused: false,
            strip: TabStrip::default(),
            menu_on: None,
            opening: Task::ready(()),
        };
        for (file, talk) in kept {
            chats.insert(chats.len(), root, Some(file), talk, window, cx);
        }
        if chats.tabs.is_empty() {
            chats.add(root, Conversation::default(), window, cx);
            (chats.current, chats.main) = (0, 0);
        }
        chats
    }

    fn add(
        &mut self,
        root: &Path,
        talk: Conversation,
        window: &mut Window,
        cx: &mut Context<VersoWindow>,
    ) {
        let file = self.folder.as_ref().map(Folder::new_file);
        self.insert(self.len(), root, file, talk, window, cx);
    }

    /// Adds a chat right of another and those that were added there before.
    /// It has the same place after a restart. Returns its index.
    fn add_beside(
        &mut self,
        index: usize,
        root: &Path,
        talk: Conversation,
        window: &mut Window,
        cx: &mut Context<VersoWindow>,
    ) -> usize {
        let mut place = index + 1;
        let number = |index: usize, cx: &App| {
            let folder = self.folder.as_ref()?;
            folder.number(self.tabs.get(index)?.pane.read(cx).file()?)
        };
        // Its subagents stay next to it.
        let helps = |tab: &ChatTab| tab.pane.read(cx).helper_of().is_some();
        // Chats begun on their own are far more than one apart.
        let next = number(index, cx).map(|mut next| {
            next += 1;
            loop {
                if number(place, cx) == Some(next) {
                    next += 1;
                } else if !self.tabs.get(place).is_some_and(helps) {
                    break;
                }
                place += 1;
            }
            // Two chats must never share a file, wherever their tabs are.
            while (0..self.tabs.len()).any(|index| number(index, cx) == Some(next)) {
                next += 1;
            }
            next
        });
        let file = self.folder.as_ref().zip(next);
        let file = file.map(|(folder, next)| folder.numbered(next));
        self.insert(place, root, file, talk, window, cx);
        place
    }

    fn insert(
        &mut self,
        index: usize,
        root: &Path,
        file: Option<PathBuf>,
        talk: Conversation,
        window: &mut Window,
        cx: &mut Context<VersoWindow>,
    ) {
        let pane = cx.new(|cx| AgentPane::new(root.to_owned(), file, talk, window, cx));
        self.tabs.insert(index, ChatTab::new(pane, window, cx));
    }

    /// The chat that is shown.
    pub fn current(&self) -> &Entity<AgentPane> {
        &self.tabs[self.current].pane
    }

    pub fn current_index(&self) -> usize {
        self.current
    }

    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    pub fn panes<'a>(&'a self, cx: &'a App) -> impl Iterator<Item = &'a AgentPane> {
        self.tabs.iter().map(|tab| tab.pane.read(cx))
    }

    /// Tells all of them which branch is checked out.
    pub fn on_branch(&self, branch: Option<&str>, cx: &mut App) {
        for tab in &self.tabs {
            tab.pane.update(cx, |pane, _| pane.on_branch(branch));
        }
    }

    pub fn save(&self, cx: &App) {
        for pane in self.panes(cx) {
            pane.save();
        }
    }

    pub fn are_working(&self, cx: &App) -> bool {
        self.panes(cx).any(AgentPane::is_working)
    }

    /// The chat that commands are about: the one shown, or the one whose
    /// subagent is shown.
    fn main_index(&self, cx: &App) -> usize {
        let shown = self.current().read(cx);
        let parent = shown.helper_of().map(|(parent, _)| parent.entity_id());
        let parent = parent.and_then(|parent| self.index_of(parent));
        parent.unwrap_or(self.current)
    }

    /// Whether closing the current one would change anything.
    pub fn can_close(&self, cx: &App) -> bool {
        self.tabs.len() > 1 || !self.current().read(cx).talk.is_blank()
    }

    /// Which one it is, if it is still open.
    pub fn index_of(&self, chat: EntityId) -> Option<usize> {
        let mut tabs = self.tabs.iter();
        tabs.position(|tab| tab.pane.entity_id() == chat)
    }

    pub fn pane(&self, index: usize) -> &Entity<AgentPane> {
        &self.tabs[index].pane
    }

    /// What the reader should know about the chats, and which one it is about.
    pub fn state(&self, cx: &App) -> Option<(usize, &'static str)> {
        let asks = self.panes(cx).position(|pane| pane.talk.ask().is_some());
        let news = self.panes(cx).position(|pane| pane.news().is_some());
        let order = asks
            .into_iter()
            .chain(news)
            .chain([self.current])
            .chain(0..self.len());
        let mut states = order.filter_map(|index| {
            let state = self.tabs[index].pane.read(cx).state()?;
            Some((index, state))
        });
        states.next()
    }
}

impl VersoWindow {
    /// The chat that commands are about.
    pub(crate) fn agent(&self) -> &Entity<AgentPane> {
        &self.chats.tabs[self.chats.main].pane
    }

    /// Shows the chat again whose subagent is shown.
    pub(crate) fn leave_helper(&mut self) {
        self.chats.current = self.chats.main;
    }

    fn follow_agent(
        &mut self,
        pane: &Entity<AgentPane>,
        event: &AgentEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let chat = pane.entity_id();
        match event {
            AgentEvent::Open(path) => {
                let (path, outside) = repo_path(self.repository.root(), path);
                self.go_to_file(path, outside, cx);
            }
            AgentEvent::GoTo(address) => cx.emit(WindowEvent::GoToAddress(address.clone())),
            AgentEvent::Helper(step) => self.open_helper(pane, step, window, cx),
            AgentEvent::Call(call) => cx.emit(WindowEvent::Call(chat, call.clone())),
            AgentEvent::Report(to, text) => {
                cx.emit(WindowEvent::Report(chat, to.clone(), text.clone()));
            }
        }
    }

    /// Shows what a subagent does, in a tab beside its chat.
    fn open_helper(
        &mut self,
        pane: &Entity<AgentPane>,
        step: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let parent = pane.read(cx).helper_of().map(|(parent, _)| parent.clone());
        let parent = parent.unwrap_or_else(|| pane.clone());
        let same = |tab: &ChatTab| {
            let of = tab.pane.read(cx).helper_of();
            of.is_some_and(|(of, known)| *of == parent && known == step)
        };
        let index = self.chats.tabs.iter().position(same).or_else(|| {
            let mut index = self.chats.index_of(parent.entity_id())? + 1;
            let mut after = self.chats.tabs[index..].iter();
            index += after
                .position(|tab| tab.pane.read(cx).helper_of().is_none())
                .unwrap_or(self.chats.len() - index);
            let root = self.repository.root().to_owned();
            let pane = cx.new(|cx| AgentPane::beside(root, &parent, step, window, cx));
            let tab = ChatTab::new(pane, window, cx);
            self.chats.tabs.insert(index, tab);
            Some(index)
        });
        if let Some(index) = index {
            self.show_chat(index, window, cx);
        }
    }

    /// Adds a chat that begins with a message from another agent, and leaves
    /// on screen what is there.
    pub(crate) fn start_chat(
        &mut self,
        talk: Conversation,
        letter: Letter,
        alone: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<AgentPane> {
        self.chats.add(self.repository.root(), talk, window, cx);
        let index = self.chats.len() - 1;
        let pane = self.chats.pane(index).clone();
        pane.update(cx, |pane, cx| pane.receive(letter, alone, cx));
        if !self.is_active() && self.agent().read(cx).talk.is_blank() {
            // Whoever comes here wants to see this and not an empty chat.
            (self.chats.current, self.chats.main) = (index, index);
        }
        cx.notify();
        pane
    }

    /// Whether commands for tabs are about the chats.
    pub(crate) fn in_chats(&self) -> bool {
        match self.layout {
            Layout::Code => false,
            Layout::Both => self.chats.focused,
            Layout::Agent => true,
        }
    }

    /// Whether a chat can be read now, if the window can.
    pub(crate) fn shows_chat(&self, index: usize) -> bool {
        !self.map_open && self.layout != Layout::Code && index == self.chats.current
    }

    pub(crate) fn show_chat(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.show_agent(cx);
        self.chats.current = index;
        self.chats.main = self.chats.main_index(cx);
        self.chats.current().clone().update(cx, |pane, cx| {
            pane.focus(window, cx);
            pane.save_soon(cx);
        });
        if let Some(folder) = self.chats.folder.clone()
            && let Some(file) = self.chats.current().read(cx).file()
        {
            let name = file.file_name().unwrap_or_default().to_owned();
            // Without it, the newest chat is shown after a restart.
            let write = move || drop(std::fs::write(folder.current(), name.as_encoded_bytes()));
            cx.background_executor()
                .spawn(async move { write() })
                .detach();
        }
        cx.notify();
    }

    pub(crate) fn turn_chat(&mut self, by: usize, window: &mut Window, cx: &mut Context<Self>) {
        let index = (self.chats.current + by) % self.chats.len();
        self.show_chat(index, window, cx);
    }

    /// Shows an empty chat, which is a new one if there is none. It is with the
    /// same agent as the current one unless another is given.
    pub(crate) fn new_chat(
        &mut self,
        agent: Option<Agent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let empty = self.chats.panes(cx).position(AgentPane::is_empty);
        let index = empty.unwrap_or_else(|| {
            let talk = self.agent().read(cx).talk.with_same_choices();
            self.chats.add(self.repository.root(), talk, window, cx);
            self.chats.len() - 1
        });
        self.show_chat(index, window, cx);
        if let Some(agent) = agent {
            let pane = self.chats.pane(index).clone();
            pane.update(cx, |pane, cx| pane.switch_to(agent, window, cx));
        }
    }

    /// Offers the agents that a new chat can be with.
    fn new_chat_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let view = cx.weak_entity();
        Button::new("new-chat")
            .ghost()
            .h(ui(24.))
            .px(ui(8.))
            .child(icon("plus", 16., theme::MUTED))
            .tooltip(Command::NewConversation.name())
            .dropdown_menu(move |menu, _, _| {
                Agent::ALL.into_iter().fold(menu, |menu, agent| {
                    let view = view.clone();
                    let item = PopupMenuItem::element(move |_, _| {
                        let row = div().flex().items_center().gap(ui(8.));
                        row.child(agent_mark(agent, 14.)).child(agent.name())
                    });
                    menu.item(item.on_click(move |_, window, cx| {
                        // Fails only if the window has closed.
                        let _ = view.update(cx, |this, cx| this.new_chat(Some(agent), window, cx));
                    }))
                })
            })
    }

    /// Opens a side chat that knows what has been said in this one.
    pub(crate) fn fork_chat(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.chats.tabs.get(index) else {
            return;
        };
        let Some(talk) = tab.pane.read(cx).talk.forked() else {
            return;
        };
        let root = self.repository.root();
        let index = self.chats.add_beside(index, root, talk, window, cx);
        // The copy is made when the program starts, so what it knows does not
        // depend on when the first question is asked.
        self.chats.tabs[index]
            .pane
            .update(cx, |pane, cx| pane.prepare(cx));
        self.show_chat(index, window, cx);
    }

    fn tab_with(&self, chat: &Chat, cx: &App) -> Option<usize> {
        let mut panes = self.chats.panes(cx);
        panes.position(|pane| pane.chat() == Some(&chat.id))
    }

    /// Goes on with an earlier chat once it has been read.
    pub(crate) fn open_chat(&mut self, chat: Chat, window: &mut Window, cx: &mut Context<Self>) {
        self.show_agent(cx);
        if let Some(index) = self.tab_with(&chat, cx) {
            self.show_chat(index, window, cx);
            return;
        }
        let root = self.repository.root().to_owned();
        let command = settings::get(cx).program(chat.agent).command.clone();
        let read = cx.background_executor().spawn(async move {
            let talk = verso_agent::open_chat(&chat, &command, &root);
            (talk, chat)
        });
        self.chats.opening = cx.spawn_in(window, async move |this, cx| {
            let (talk, chat) = read.await;
            // Fails only if the window has closed.
            let _ = this.update_in(cx, |this, window, cx| {
                let index = match (this.tab_with(&chat, cx), talk) {
                    (Some(index), _) => index,
                    (None, Ok(talk)) => {
                        // An empty chat makes room for it.
                        if !this.agent().read(cx).is_empty() {
                            let blank = Conversation::default();
                            this.chats.add(this.repository.root(), blank, window, cx);
                            this.chats.current = this.chats.len() - 1;
                            this.chats.main = this.chats.current;
                        }
                        let pane = this.agent().clone();
                        pane.update(cx, |pane, cx| pane.show(talk, window, cx));
                        this.chats.main
                    }
                    (None, Err(error)) => {
                        warn("The chat could not be read", &error.to_string(), window, cx);
                        return;
                    }
                };
                this.show_chat(index, window, cx);
            });
        });
    }

    /// Closes a chat, after asking if that would lose something.
    pub(crate) fn close_chat(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.chats.tabs.get(index) else {
            return;
        };
        let pane = tab.pane.clone();
        let Some(loss) = pane.read(cx).loss() else {
            self.remove_chat(&pane, window, cx);
            return;
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            "Close this chat?",
            Some(&loss),
            &["Close it", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await == Ok(0) {
                // Fails only if the window has closed.
                let _ = this.update_in(cx, |this, window, cx| {
                    this.remove_chat(&pane, window, cx);
                });
            }
        })
        .detach();
    }

    fn remove_chat(
        &mut self,
        pane: &Entity<AgentPane>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shown = self.chats.current().clone();
        // What it started goes with it.
        self.chats.tabs.retain(|tab| {
            let of = tab.pane.read(cx).helper_of();
            of.is_none_or(|(of, _)| of != pane)
        });
        let helper_of = pane.read(cx).helper_of().map(|(of, _)| of.clone());
        let Some(index) = self.chats.index_of(pane.entity_id()) else {
            return;
        };
        if self.chats.len() == 1 {
            let talk = pane.read(cx).talk.with_same_choices();
            self.chats.add(self.repository.root(), talk, window, cx);
        }
        self.chats.tabs.remove(index);
        // A side chat leads back to what it was opened beside.
        let side = pane.read(cx).talk.side.is_some();
        let mut before = self.chats.tabs[..index].iter();
        let origin = before
            .rposition(|tab| tab.pane.read(cx).talk.side.is_none())
            .filter(|_| side);
        let origin = match helper_of {
            Some(of) => self.chats.index_of(of.entity_id()),
            None => origin,
        };
        pane.update(cx, |pane, cx| pane.discard(cx));
        match self.chats.index_of(shown.entity_id()) {
            Some(shown) => {
                self.chats.current = shown;
                self.chats.main = self.chats.main_index(cx);
            }
            None => {
                let next = origin.unwrap_or(index.min(self.chats.len() - 1));
                self.chats.current = next;
                self.chats.main = next;
                self.show_chat(next, window, cx);
            }
        }
        cx.notify();
    }

    /// The tabs of the chats, and buttons to begin or find others.
    pub(crate) fn chat_strip(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut tabs = Vec::new();
        for (index, chat) in self.chats.tabs.iter().enumerate() {
            let pane = chat.pane.read(cx);
            let title = pane.talk.title().unwrap_or("New chat").to_owned();
            let state = match pane.is_helping(cx) {
                true => Some("The subagent is working"),
                false => pane.state(),
            };
            let hint = match state {
                Some(state) => format!("{title}\n{state}"),
                None => title.clone(),
            };
            let colour = match pane.is_working() || pane.is_helping(cx) {
                _ if pane.talk.ask().is_some() => theme::PARTIAL,
                true => theme::ACCENT,
                false => theme::LINE_NUMBER,
            };
            let dot = state.map(|_| {
                div()
                    .flex_none()
                    .ml_2()
                    .size(ui(7.))
                    .rounded_full()
                    .bg(rgb(colour))
            });
            let side = pane.talk.side.is_some();
            let agent = pane.agent(cx);
            let other = |path| {
                svg()
                    .path(path)
                    .flex_none()
                    .size(ui(14.))
                    .text_color(rgb(letters::colour(agent.maker())))
                    .into_any_element()
            };
            let icon = match pane.helper_of() {
                Some(_) => other(HELPER_ICON),
                None if side => other(SIDE_ICON),
                None => agent_mark(agent, 14.),
            };
            let icon = div().flex_none().mr(ui(6.)).child(icon);
            let can_close = self.chats.len() > 1 || !pane.talk.is_blank();
            let close = can_close.then(|| {
                close_button(index == self.chats.current, false).on_click(cx.listener(
                    move |this, _: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        this.close_chat(index, window, cx);
                    },
                ))
            });
            let id = ElementId::NamedInteger("chat".into(), index as u64);
            let title = div().max_w(ui(220.)).truncate().child(title);
            let tab = tab(id, title, icon, index == self.chats.current)
                .children(dot)
                .children(close)
                .when(self.chats.menu_on != Some(index), |tab| {
                    tab.tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
                })
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, _, _, cx| {
                        this.chats.menu_on = Some(index);
                        cx.notify();
                    }),
                )
                .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                    if !over && this.chats.menu_on.take().is_some() {
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.show_chat(index, window, cx);
                }))
                .on_aux_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if event.is_middle_click() && can_close {
                        this.close_chat(index, window, cx);
                    }
                }));
            let can_fork = pane.chat().is_some();
            tabs.push(self.chat_menu(tab, index, can_fork, can_close, cx));
        }
        let current = (self.chats.current, self.chats.len());
        self.chats
            .strip
            .draw("chats", current, self.room, tabs)
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .px_1()
                    .child(self.new_chat_button(cx))
                    .child(command_icon("list-clock", Command::OpenChat, false, cx)),
            )
    }

    fn chat_menu(
        &self,
        tab: gpui::Stateful<gpui::Div>,
        index: usize,
        can_fork: bool,
        can_close: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let this = cx.weak_entity();
        tab.context_menu(move |menu, _, _| {
            let (this, forked) = (this.clone(), this.clone());
            let fork = PopupMenuItem::new("Fork to ask on the side").disabled(!can_fork);
            let menu = menu.item(fork.on_click(move |_, window, cx| {
                // Fails only if the window has closed.
                let _ = forked.update(cx, |this, cx| this.fork_chat(index, window, cx));
            }));
            let close = PopupMenuItem::new("Close").disabled(!can_close);
            menu.item(close.on_click(move |_, window, cx| {
                // Fails only if the window has closed.
                let _ = this.update(cx, |this, cx| this.close_chat(index, window, cx));
            }))
        })
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::tests::{open, settle};
    use gpui::{TestAppContext, VisualTestContext};
    use verso_agent::Event;

    fn drafts(view: &VersoWindow, cx: &App) -> Vec<String> {
        let panes = view.chats.panes(cx);
        panes.map(|pane| pane.talk.draft.clone()).collect()
    }

    #[gpui::test]
    fn chats_have_tabs_apart_from_the_files(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (view, cx) = open(directory.path(), ["a\n", "b\n"], cx);
        let run = |command, cx: &mut VisualTestContext| {
            view.update_in(cx, |view, window, cx| view.run(command, window, cx));
            settle(cx);
        };
        cx.simulate_keystrokes("ctrl-i");
        cx.simulate_input("first");
        cx.simulate_keystrokes("enter");
        settle(cx);
        // The first one goes on while another is shown.
        run(Command::NewConversation, cx);
        cx.simulate_input("second");
        let first = view.read_with(cx, |view, _| view.chats.tabs[0].pane.clone());
        first.update(cx, |pane, cx| {
            pane.apply(vec![Event::TextDone("answer".into())], cx);
        });
        settle(cx);
        view.read_with(cx, |view, cx| {
            assert_eq!(drafts(view, cx), ["", "second"]);
            assert_eq!(view.chats.state(cx), Some((0, "The agent is working")));
            assert_eq!(first.read(cx).talk.items().len(), 2);
        });
        cx.simulate_keystrokes("ctrl-tab");
        settle(cx);
        view.read_with(cx, |view, _| assert_eq!(view.chats.current, 0));
        cx.simulate_keystrokes("ctrl-tab");
        settle(cx);

        // Closing asks before it loses something, and spares the files.
        cx.simulate_keystrokes("ctrl-w");
        cx.simulate_prompt_answer("Cancel");
        settle(cx);
        view.read_with(cx, |view, cx| assert_eq!(drafts(view, cx).len(), 2));
        cx.simulate_keystrokes("ctrl-w");
        cx.simulate_prompt_answer("Close it");
        settle(cx);
        cx.simulate_keystrokes("ctrl-w");
        cx.simulate_prompt_answer("Close it");
        settle(cx);
        view.read_with(cx, |view, cx| {
            // An empty one takes the place of the last.
            assert_eq!(drafts(view, cx), [""]);
            assert!(!view.chats.can_close(cx));
            assert_eq!(view.tabs.len(), 1);
        });
        // The same key is about files again once they have the focus.
        view.update(cx, |view, cx| {
            view.focus_code();
            cx.notify();
        });
        settle(cx);
        cx.simulate_keystrokes("ctrl-w");
        settle(cx);
        view.read_with(cx, |view, _| assert!(view.tabs.is_empty()));
    }

    #[gpui::test]
    fn a_side_chat_opens_beside_its_original_and_closes_at_once(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (view, cx) = open(directory.path(), ["a\n", "b\n"], cx);
        let run = |command, cx: &mut VisualTestContext| {
            view.update_in(cx, |view, window, cx| {
                assert!(view.can_run(command, cx));
                view.run(command, window, cx);
            });
            settle(cx);
        };
        let titles = |cx: &mut VisualTestContext| {
            view.read_with(cx, |view, cx| {
                let panes = view.chats.panes(cx);
                let titles = panes.map(|pane| pane.talk.title().unwrap_or("").to_owned());
                (titles.collect::<Vec<_>>(), view.chats.current)
            })
        };
        cx.simulate_keystrokes("ctrl-i");
        cx.simulate_input("first");
        cx.simulate_keystrokes("enter");
        settle(cx);
        view.read_with(cx, |view, cx| {
            assert!(!view.can_run(Command::ForkChat, cx));
        });
        let main = view.read_with(cx, |view, _| view.agent().clone());
        main.update(cx, |pane, cx| {
            let started = Event::Started {
                session: "s".into(),
                model: "m".into(),
                mode: "default".into(),
            };
            pane.apply(vec![started, Event::TextDone("answer".into())], cx);
        });
        run(Command::NewConversation, cx);
        run(Command::PreviousTab, cx);
        let before = main.read_with(cx, |pane, _| pane.talk.items().len());
        run(Command::ForkChat, cx);
        cx.simulate_input("why?");
        cx.simulate_keystrokes("enter");
        settle(cx);
        assert_eq!(titles(cx).0, ["first", "why?", ""]);
        view.read_with(cx, |view, cx| {
            assert!(!view.can_run(Command::NextPermissions, cx));
            assert_eq!(main.read(cx).talk.items().len(), before);
        });

        // Even while it is answering.
        cx.simulate_keystrokes("ctrl-w");
        settle(cx);
        assert_eq!(titles(cx), (["first", ""].map(String::from).to_vec(), 0));

        run(Command::ForkChat, cx);
        let side = view.read_with(cx, |view, _| view.agent().clone());
        side.update_in(cx, |pane, window, cx| pane.make_ordinary(window, cx));
        settle(cx);
        assert_eq!(titles(cx).0[1], "Copy of first");
        view.read_with(cx, |view, cx| {
            assert!(view.can_run(Command::NextPermissions, cx));
            assert!(side.read(cx).loss().is_some());
        });
    }

    #[gpui::test]
    fn side_chats_never_share_a_file(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let kept = tempfile::tempdir().unwrap();
        let (view, cx) = open(directory.path(), ["a\n", "b\n"], cx);
        view.update_in(cx, |view, window, cx| {
            // An empty one would be used again.
            let first = view.agent().clone();
            first.update(cx, |pane, cx| pane.send_text("First".into(), cx));
            view.chats.folder = Some(Folder {
                path: kept.path().into(),
                name: "abc".into(),
            });
            view.run(Command::NewConversation, window, cx);
            let main = view.agent().clone();
            let started = Event::Started {
                session: "s".into(),
                model: "m".into(),
                mode: "default".into(),
            };
            let within = Event::Helper {
                step: "look".into(),
                event: Box::new(Event::TextDone("Found".into())),
            };
            main.update(cx, |pane, cx| {
                pane.send_text("Hello".into(), cx);
                pane.apply(vec![started, Event::TextDone("Hi".into()), within], cx);
            });
            let place = |view: &VersoWindow| view.chats.index_of(main.entity_id()).unwrap();
            for _ in 0..3 {
                view.show_chat(place(view), window, cx);
                view.run(Command::ForkChat, window, cx);
                view.show_chat(place(view), window, cx);
                view.open_helper(&main, "look", window, cx);
            }
            let files = view.chats.panes(cx).filter_map(|pane| pane.file().cloned());
            let files: Vec<_> = files.collect();
            let different: std::collections::HashSet<_> = files.iter().collect();
            assert_eq!((files.len(), different.len()), (4, 4), "{files:?}");

            // A task that waits for the reader is not lost to another chat.
            view.run(Command::NewConversation, window, cx);
            let letter = verso_agent::Letter {
                from: verso_agent::Sender::default(),
                text: "Fix it".into(),
            };
            view.agent().clone().update(cx, |pane, cx| {
                assert!(pane.is_empty());
                pane.receive(letter, 1000, cx);
                assert!(!pane.is_empty() && !pane.is_working());
            });
        });
        settle(cx);
    }

    #[test]
    fn open_chats_are_found_again() {
        let directory = tempfile::tempdir().unwrap();
        let folder = Folder {
            path: directory.path().into(),
            name: "abc".into(),
        };
        let keep = |file: &Path, text: &str| {
            let mut talk = Conversation::default();
            talk.draft = text.into();
            std::fs::write(file, serde_json::to_vec(&talk).unwrap()).unwrap();
        };
        let new = folder.new_file();
        keep(&new, "newest");
        keep(&directory.path().join("abc-5.json"), "");
        keep(&directory.path().join("abc-7.json"), "newer");
        keep(&directory.path().join("abc.json"), "oldest");
        keep(&directory.path().join("abcd.json"), "other repository");
        let found = || {
            let (chats, current) = restore(&folder);
            let drafts = chats.into_iter().map(|(_, talk)| talk.draft);
            (drafts.collect::<Vec<_>>(), current)
        };
        let all = ["oldest", "newer", "newest"].map(String::from).to_vec();
        assert_eq!(found(), (all.clone(), 2));
        std::fs::write(folder.current(), "abc-7.json").unwrap();
        assert_eq!(found(), (all, 1));
        assert!(!directory.path().join("abc-5.json").exists());
    }
}
