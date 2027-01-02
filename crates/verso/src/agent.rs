//! The conversation with the agent, beside the code.

use crate::builds::{self, Spot};
use crate::chat_files::Held;
use crate::choices::Choices;
use crate::command::Command;
use crate::explain::Explaining;
use crate::images::{self, mark_names};
use crate::markdown;
use crate::queue_panel::running_bar;
use crate::rendered::follow_link;
use crate::reviewed::Fingerprint;
use crate::settings;
use crate::theme::{self, rgb, ui};
use crate::times;
use crate::tree::Folder;
use crate::window::{count, ellipsis, fold_icon, hint, icon, muted, segment};
use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, ExternalPaths, FocusHandle, FollowMode,
    FontWeight, ListAlignment, ListState, RenderImage, SharedString, Subscription, Task, Window,
    div, list, prelude::*, px,
};
use gpui_base::SelectableText;
use gpui_component::input::{Enter, InputEvent, Paste, Textarea, TextareaState};
use gpui_component::scroll::ScrollableElement;
use gpui_component::tooltip::Tooltip;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use verso_agent::{
    Agent, Ask, Call, Conversation, Entry, Event, Helper, Item, Launch, Letter, Question, Queued,
    Received, Reply, Session, Tool, ToolState, Turn,
};

/// Reports that arrive together are shown together.
const MAX_BATCH: usize = 512;
/// A draft is saved this long after the last change.
const SAVE_DELAY: Duration = Duration::from_secs(1);
/// While changes go on without a pause, the chat is saved this often.
const LONGEST_UNSAVED: Duration = Duration::from_secs(10);
/// Items above and below the visible ones that are kept laid out.
const OVERDRAW: f32 = 600.;
/// How many steps an agent names at once at most, more or less.
const MOST_AT_ONCE: usize = 50;
/// Lines of an answer longer than this are hard to follow, however wide the
/// window is. Everything else takes the room there is.
const LONGEST_LINE: f32 = 1100.;
const LINE: f32 = 22.;
/// Begins anew, as in the terminal. Agents do not know it when they are run by
/// another program.
pub(crate) const CLEAR: &str = "/clear";
/// The icon of a step and the space after it. What belongs to the step lines
/// up with its name.
const STEP_ICON: f32 = 14.;
const STEP_GAP: f32 = 8.;
/// The row under the mouse shows what can be done with its step.
const STEP: &str = "step-row";

pub(crate) struct AgentPane {
    pub(crate) root: PathBuf,
    pub(crate) choices: Choices,
    /// The files of the project, to find them by name.
    pub(crate) files: Option<Arc<Folder>>,
    /// Where the conversation is kept. `None` in tests.
    file: Option<PathBuf>,
    /// How many chats about this folder another Verso has open, as this one
    /// began without them.
    pub(crate) elsewhere: usize,
    pub(crate) talk: Conversation,
    pub(crate) session: Option<Session>,
    /// Where pictures are kept.
    pub(crate) images: PathBuf,
    /// How many times pictures are being added.
    pub(crate) adding: usize,
    pub(crate) send_when_added: bool,
    /// Receives what the agent reports. Replacing it drops late reports.
    reports: Task<()>,
    list: ListState,
    /// Steps whose details are shown.
    pub(crate) unfolded: HashSet<usize>,
    /// Steps that a model is explaining, or could not explain.
    pub(crate) explaining: HashMap<String, Explaining>,
    /// Small versions of the pictures that the agent looked at, by step. `None`
    /// if there is none, or not yet.
    pub(crate) looked_at: HashMap<String, Option<Arc<RenderImage>>>,
    pub(crate) message: Entity<TextareaState>,
    pub(crate) editing: Option<(u64, Entity<TextareaState>, Subscription)>,
    /// The options chosen so far for each question asked.
    chosen: Vec<Vec<String>>,
    news: Option<News>,
    /// Whether a notification was shown for them.
    told: bool,
    /// Whether a command of its agent waits in the queue.
    waits: bool,
    since: Instant,
    clock: Task<()>,
    saving: Task<()>,
    /// When the first and the last change was made that is not saved yet.
    unsaved: Option<(Instant, Instant)>,
    /// Whether `saving` still goes on.
    is_saving: bool,
    /// Set if it shows a subagent, which nobody can write to.
    helper: Option<Beside>,
    /// Has the focus where there is no message to write.
    reading: FocusHandle,
    _events: [Subscription; 2],
}

/// The subagent that a tab shows.
struct Beside {
    parent: Entity<AgentPane>,
    step: String,
    version: Option<u64>,
    _follows: Subscription,
}

pub(crate) enum AgentEvent {
    Open(PathBuf),
    /// Show the chat with this address.
    GoTo(String),
    /// Show the subagent that a step has started.
    Helper(String),
    Call(Box<Call>),
    /// The task that the agent with this address gave is over.
    Report(String, String),
}

/// A short name that no other chat has.
fn new_address() -> String {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.unwrap_or_default().as_nanos().to_le_bytes();
    let count = COUNT.fetch_add(1, Ordering::Relaxed).to_le_bytes();
    let name = Fingerprint::new([&now[..], &count, &std::process::id().to_le_bytes()]);
    name.to_string()[..6].to_owned()
}

impl EventEmitter<AgentEvent> for AgentPane {}

/// What the reader has not seen yet because the chat was out of view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum News {
    Stopped,
    Failed,
    Asks,
}

pub(crate) fn read(file: &PathBuf) -> Option<Conversation> {
    serde_json::from_slice(&std::fs::read(file).ok()?).ok()
}

fn write(file: &PathBuf, talk: &Conversation) -> std::io::Result<()> {
    if let Some(directory) = file.parent() {
        std::fs::create_dir_all(directory)?;
    }
    let temporary = file.with_extension("new");
    std::fs::write(&temporary, serde_json::to_vec(talk)?)?;
    std::fs::rename(temporary, file)
}

impl AgentPane {
    pub fn new(
        root: PathBuf,
        file: Option<PathBuf>,
        mut talk: Conversation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        if talk.address.is_empty() {
            talk.address = new_address();
        }
        let message = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 12)
                .submit_on_enter(true)
                .placeholder("Message the agent. @ finds files, / skills")
                .default_value(talk.draft.clone())
        });
        let events = [
            cx.subscribe_in(&message, window, |this, message, event, window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.talk.draft = message.read(cx).value().to_string();
                    let images = this.talk.images();
                    message.update(cx, |message, cx| mark_names(message, images, cx));
                    this.save_soon(cx);
                }
                let enter = matches!(event, InputEvent::PressEnter { shift: false, .. });
                if this.follow_message(event, window, cx) && enter {
                    this.send(window, cx);
                }
            }),
            cx.on_app_quit(|this, cx| {
                this.save();
                // This stops the turn, for which the program must be told.
                this.session = None;
                cx.background_executor().timer(Duration::from_millis(50))
            }),
        ];
        let list = ListState::new(talk.items().len(), ListAlignment::Top, px(OVERDRAW));
        list.set_follow_mode(FollowMode::Tail);
        message.update(cx, |message, cx| mark_names(message, talk.images(), cx));
        let images = match &file {
            Some(file) => file.with_extension("images"),
            None => std::env::temp_dir().join("verso-images"),
        };
        cx.on_release(|this, cx| {
            for picture in this.looked_at.drain().filter_map(|(_, picture)| picture) {
                cx.drop_image(picture, None);
            }
        })
        .detach();
        let (folder, kept) = (images.clone(), talk.images().to_vec());
        cx.background_executor()
            .spawn(async move { images::tidy(&folder, &kept) })
            .detach();
        Self {
            images,
            adding: 0,
            send_when_added: false,
            root,
            choices: Choices::default(),
            files: None,
            file,
            elsewhere: 0,
            talk,
            session: None,
            reports: Task::ready(()),
            list,
            unfolded: HashSet::new(),
            explaining: HashMap::new(),
            looked_at: HashMap::new(),
            message,
            editing: None,
            chosen: Vec::new(),
            news: None,
            told: false,
            waits: false,
            since: Instant::now(),
            clock: Task::ready(()),
            saving: Task::ready(()),
            unsaved: None,
            is_saving: false,
            helper: None,
            reading: cx.focus_handle(),
            _events: events,
        }
    }

    /// Shows what a subagent of another chat does.
    pub fn beside(
        root: PathBuf,
        parent: &Entity<Self>,
        step: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self::new(root, None, Conversation::default(), window, cx);
        this.helper = Some(Beside {
            parent: parent.clone(),
            step: step.to_owned(),
            version: None,
            _follows: cx.observe(parent, |this, _, cx| this.follow_helper(cx)),
        });
        this.follow_helper(cx);
        this
    }

    fn follow_helper(&mut self, cx: &mut Context<Self>) {
        let Some(beside) = &mut self.helper else {
            return;
        };
        let Some(helper) = beside.parent.read(cx).talk.helper(&beside.step) else {
            return;
        };
        if beside.version == Some(helper.version) {
            return;
        }
        beside.version = Some(helper.version);
        let old = self.list.item_count();
        let changed = self.talk.follow(helper).min(old);
        self.list
            .splice(changed..old, self.talk.items().len() - changed);
        cx.notify();
    }

    /// The chat whose subagent it shows, and the step that started that.
    pub fn helper_of(&self) -> Option<(&Entity<Self>, &str)> {
        let beside = self.helper.as_ref()?;
        Some((&beside.parent, &beside.step))
    }

    /// Whether it shows a subagent that works.
    pub fn is_helping(&self, cx: &App) -> bool {
        let shown = self.helper_of();
        let helper = shown.and_then(|(parent, step)| parent.read(cx).talk.helper(step));
        helper.is_some_and(Helper::is_running)
    }

    /// Answers what its agent asked Verso to do.
    pub fn answer_call(&self, call: &Call, outcome: Result<String, String>) {
        if let Some(session) = &self.session {
            session.answer(call, outcome.as_deref().map_err(String::as_str));
        }
    }

    /// Takes a message from another agent.
    pub fn receive(&mut self, letter: Letter, alone: u32, cx: &mut Context<Self>) -> Received {
        let most = settings::get(cx).agent_turns;
        let received = self.talk.receive(letter, alone, most);
        if let Received::Now(text) = &received {
            self.deliver(text, cx);
        }
        self.save_soon(cx);
        cx.notify();
        received
    }

    pub fn save(&self) {
        if let Some(file) = &self.file {
            // Without a place to save, the conversation still goes on.
            let _ = write(file, &self.talk);
        }
    }

    pub(crate) fn save_soon(&mut self, cx: &mut Context<Self>) {
        let Some(file) = self.file.clone() else {
            return;
        };
        let now = cx.background_executor().now();
        let first = self.unsaved.map_or(now, |(first, _)| first);
        self.unsaved = Some((first, now));
        // Only one task writes, so nothing old can replace what is newer.
        if std::mem::replace(&mut self.is_saving, true) {
            return;
        }
        self.saving = cx.spawn(async move |this, cx| {
            let executor = cx.background_executor().clone();
            // Fails only if the chat has closed.
            while let Ok(Some(due)) = this.update(cx, |this, _| this.save_due()) {
                let wait = due.saturating_duration_since(executor.now());
                if !wait.is_zero() {
                    executor.timer(wait).await;
                    // There may have been changes since.
                    continue;
                }
                let talk = this.update(cx, |this, _| {
                    this.unsaved = None;
                    this.talk.clone()
                });
                let Ok(talk) = talk else {
                    return;
                };
                let file = file.clone();
                // Without a place to save, the conversation still goes on.
                let _ = executor.spawn(async move { write(&file, &talk) }).await;
            }
        });
    }

    /// When to save, or `None` if everything is saved.
    fn save_due(&mut self) -> Option<Instant> {
        let due = self.unsaved.map(|(first, last)| {
            let quiet = last + SAVE_DELAY;
            quiet.min(first + LONGEST_UNSAVED)
        });
        self.is_saving = due.is_some();
        due
    }

    pub fn is_working(&self) -> bool {
        self.talk.is_working()
    }

    pub fn is_empty(&self) -> bool {
        let talk = &self.talk;
        talk.items().is_empty() && talk.queue().is_empty() && self.helper.is_none()
    }

    pub fn file(&self) -> Option<&PathBuf> {
        self.file.as_ref()
    }

    /// The conversation shown, as the agent knows it.
    pub fn chat(&self) -> Option<&str> {
        self.talk.session.as_deref()
    }

    /// Notes which branch is checked out in its folder.
    pub fn on_branch(&mut self, branch: Option<&str>) {
        self.talk.on_branch(branch);
    }

    /// What to tell a reader who is looking at something else.
    pub fn state(&self) -> Option<&'static str> {
        match self.talk.turn() {
            _ if self.talk.ask().is_some() => Some("The agent asks for an answer"),
            Turn::Idle if self.news == Some(News::Failed) => Some("The agent failed"),
            Turn::Idle if self.news.is_some() => Some("The agent has stopped"),
            Turn::Idle if self.talk.is_paused() => Some("Queued messages are waiting"),
            Turn::Idle => None,
            Turn::Stopping => Some("The agent is stopping"),
            _ if self.waits => Some("The agent waits for its turn"),
            _ => Some("The agent is working"),
        }
    }

    /// The number that the queue knows its agent by.
    pub(crate) fn session(&self) -> Option<u64> {
        self.session.as_ref().map(Session::id)
    }

    /// Notes whether commands of its agent wait in the queue.
    pub(crate) fn note_queue(&mut self, entries: &[Entry], cx: &mut Context<Self>) {
        let session = self.session();
        let mut own = entries.iter().filter(|e| Some(e.step.session) == session);
        let waits = own.any(|entry| !entry.runs);
        if self.waits != waits {
            self.waits = waits;
            cx.notify();
        }
    }

    /// When its turn began.
    pub(crate) fn since(&self) -> Instant {
        self.since
    }

    pub(crate) fn waits(&self) -> bool {
        self.waits
    }

    /// Where one of its steps is in the queue.
    fn spot(&self, step: &str, cx: &App) -> Option<Spot> {
        let session = match &self.helper {
            Some(beside) => beside.parent.read(cx).session(),
            None => self.session(),
        };
        builds::spot(session?, step, cx)
    }

    /// Whether a command waits for one that its agent named before it.
    fn comes_later(&self, index: usize, tool: &Tool, cx: &App) -> bool {
        let is_command = |tool: &Tool| {
            tool.state == ToolState::Running && matches!(&*tool.name, "Bash" | "PowerShell")
        };
        let Some(session) = self.session().filter(|_| is_command(tool)) else {
            return false;
        };
        let queue = builds::queue(cx);
        let before = self.talk.items()[..index].iter().rev().take(MOST_AT_ONCE);
        let mut before = before.filter_map(|item| match item {
            Item::Tool(tool) => Some(tool),
            _ => None,
        });
        !queue.has_begun(session, &tool.id)
            && before.any(|tool| is_command(tool) && queue.has_begun(session, &tool.id))
    }

    /// Scrolls to a step.
    pub(crate) fn show_step(&mut self, step: &str, cx: &mut Context<Self>) {
        let is_it = |item: &Item| matches!(item, Item::Tool(tool) if tool.id == step);
        if let Some(index) = self.talk.items().iter().rposition(is_it) {
            self.list.scroll_to_reveal_item(index);
            cx.notify();
        }
    }

    /// What its commands wait for, and a way not to.
    fn turn_in_queue(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let session = self.session()?;
        let entries = builds::queue(cx).entries();
        let own = entries
            .iter()
            .find(|e| e.step.session == session && !e.runs)?;
        let before = match entries.first().filter(|entry| entry.runs) {
            Some(first) => builds::called(first, cx),
            None => "another Verso".into(),
        };
        let spot = builds::spot(session, &own.step.id, cx)?;
        let text = format!(
            "Waiting {}, {} behind {before}",
            times::clock(own.since.elapsed().as_secs()),
            spot.in_line(),
        );
        let now = framed(segment("Run now", false)).on_click(cx.listener(move |_, _, _, cx| {
            builds::queue(cx).clone().run_now(session);
        }));
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(ellipsis(text))
                .child(now),
        )
    }

    pub(crate) fn news(&self) -> Option<News> {
        self.news
    }

    /// News that nobody was told about yet. They are returned once.
    pub(crate) fn tell(&mut self) -> Option<News> {
        let told = std::mem::replace(&mut self.told, true);
        self.news.filter(|_| !told)
    }

    /// Notes that the reader looks at the chat.
    pub(crate) fn seen(&mut self, cx: &mut Context<Self>) {
        if self.news.take().is_some() {
            cx.notify();
        }
    }

    fn set_news(&mut self, news: Option<News>) {
        self.news = news;
        self.told = false;
    }

    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.helper.is_some() {
            self.reading.focus(window, cx);
            return;
        }
        self.message
            .update(cx, |message, cx| message.focus(window, cx));
    }

    /// Adds text to the message being written.
    pub fn add_to_message(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let draft = &self.talk.draft;
        let apart = draft.is_empty() || draft.ends_with(char::is_whitespace);
        let text = format!("{}{text} ", if apart { "" } else { " " });
        self.message
            .update(cx, |message, cx| message.insert(text, window, cx));
        self.focus(window, cx);
    }

    pub(crate) fn set_message(
        &mut self,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.talk.draft.clone_from(&text);
        self.message.update(cx, |message, cx| {
            message.set_value(text, window, cx);
            mark_names(message, self.talk.images(), cx);
        });
        self.save_soon(cx);
    }

    pub(crate) fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.adding > 0 {
            self.send_when_added = true;
            return;
        }
        let text = self.talk.draft.trim().to_owned();
        if text.is_empty() {
            return;
        }
        if text == CLEAR {
            self.clear(window, cx);
            return;
        }
        self.set_message(String::new(), window, cx);
        if let Some(text) = self.talk.submit(text) {
            self.deliver(&text, cx);
        }
        self.list.set_follow_mode(FollowMode::Tail);
        cx.notify();
    }

    /// Sends something other than the message being written.
    pub(crate) fn send_text(&mut self, text: String, cx: &mut Context<Self>) {
        if let Some(text) = self.talk.submit(text) {
            self.deliver(&text, cx);
        }
        self.save_soon(cx);
        self.list.set_follow_mode(FollowMode::Tail);
        cx.notify();
    }

    /// Goes on with the queue after it was paused.
    pub(crate) fn resume(&mut self, cx: &mut Context<Self>) {
        self.talk.resume();
        self.go_on(cx);
    }

    pub(crate) fn unqueue(&mut self, id: u64, cx: &mut Context<Self>) {
        self.talk.remove(id);
        self.save_soon(cx);
        cx.notify();
    }

    /// Sends the next queued message if it is time for it.
    fn go_on(&mut self, cx: &mut Context<Self>) {
        let edited = self.editing.as_ref().map(|(id, ..)| *id);
        if let Some(text) = self.talk.next(edited) {
            self.deliver(&text, cx);
        }
        self.save_soon(cx);
        cx.notify();
    }

    fn deliver(&mut self, text: &str, cx: &mut Context<Self>) {
        self.set_news(None);
        let old = self.list.item_count();
        let new = self.talk.items().len();
        self.list.splice(old..old, new.saturating_sub(old));
        self.since = Instant::now();
        self.clock = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let working = this.update(cx, |this, cx| {
                    cx.notify();
                    this.is_working()
                });
                if !working.unwrap_or(false) {
                    return;
                }
            }
        });
        self.prepare(cx);
        if let Some(session) = &self.session {
            // Another agent does not mean the pictures of this chat.
            let images = match Letter::open(text) {
                Some(_) => Vec::new(),
                None => self.talk.images_in(text),
            };
            session.send(text, images, self.talk.notice.clone());
        }
    }

    /// Whether another agent can take this chat over, as nothing was said yet.
    pub(crate) fn can_switch(&self) -> bool {
        self.is_empty() && self.talk.side.is_none()
    }

    pub(crate) fn switch_to(&mut self, agent: Agent, window: &mut Window, cx: &mut Context<Self>) {
        self.change_agent(agent, cx);
        self.focus(window, cx);
    }

    pub(crate) fn change_agent(&mut self, agent: Agent, cx: &mut Context<Self>) {
        if self.can_switch() && agent != self.talk.agent {
            self.reports = Task::ready(());
            self.session = None;
            self.talk.switch(agent);
            self.forget_offer();
            self.prepare(cx);
            self.save_soon(cx);
        }
        cx.notify();
    }

    /// The agent of this chat, or the one whose subagent it shows.
    pub(crate) fn agent(&self, cx: &App) -> Agent {
        match self.helper_of() {
            Some((parent, _)) => parent.read(cx).talk.agent,
            None => self.talk.agent,
        }
    }

    /// Starts the agent if it is not running, without sending anything. It is
    /// then ready sooner, and says what it offers.
    pub(crate) fn prepare(&mut self, cx: &mut Context<Self>) {
        // Tests must not talk to a real agent.
        if self.session.is_some() || cfg!(test) {
            return;
        }
        let settings = settings::get(cx);
        let program = settings.program(self.talk.agent);
        let launch = Launch {
            agent: self.talk.agent,
            command: program.command.clone(),
            arguments: program.arguments.clone(),
            relay: relay_program(),
            root: self.root.clone(),
            resume: self.talk.session.clone().or(self.talk.fork_of.clone()),
            fork: self.talk.session.is_none() && self.talk.fork_of.is_some(),
            read_only: self.talk.side.is_some(),
            picks: self.talk.picks.clone(),
        };
        let (sender, reports) = mpsc::unbounded();
        // Fails once nobody listens any more.
        let report = move |event| drop(sender.unbounded_send(event));
        self.session = Some(Session::start(launch, builds::queue(cx).clone(), report));
        let mut reports = reports.ready_chunks(MAX_BATCH);
        self.reports = cx.spawn(async move |this, cx| {
            while let Some(events) = reports.next().await {
                if this.update(cx, |this, cx| this.apply(events, cx)).is_err() {
                    return;
                }
            }
        });
    }

    pub(crate) fn apply(&mut self, events: Vec<Event>, cx: &mut Context<Self>) {
        let (before, asked) = (self.talk.turn(), self.talk.ask().map(|ask| ask.id.clone()));
        let old = self.list.item_count();
        let mut changed = old;
        for event in events {
            if let Event::Exited(error) = &event {
                self.session = None;
                let gone = error.as_ref();
                if gone.is_some_and(|error| error.contains("No conversation found")) {
                    // It was deleted, so the next message starts a new one.
                    self.talk.session = None;
                }
            }
            if let Event::Call(call) = &event {
                cx.emit(AgentEvent::Call(Box::new(call.clone())));
            }
            self.note_offer(&event);
            let asked = self.talk.ask().map(|ask| ask.id.clone());
            let using = matches!(event, Event::Offer(_) | Event::Using { .. });
            changed = changed.min(self.talk.apply(event));
            if using {
                self.select_current();
            }
            self.note_question(asked);
        }
        let new = self.talk.items().len();
        let changed = changed.min(new);
        if changed < new || new < old {
            self.list.splice(changed..old, new - changed);
        }
        self.unfolded.retain(|index| *index < new);
        // Also if nobody sees it now, as the file may be another one later.
        for index in changed..new {
            self.look_at(index, cx);
        }
        if let Some((to, text)) = self.talk.take_report() {
            cx.emit(AgentEvent::Report(to, text));
        }
        self.go_on(cx);
        let ask = self.talk.ask().map(|ask| &ask.id);
        if ask.is_some() && ask != asked.as_ref() {
            self.set_news(Some(News::Asks));
        } else if self.is_working() {
            // It also goes on by itself with a queued message.
            if ask.is_none() && self.news.is_some() {
                self.set_news(None);
            }
        } else if !matches!(before, Turn::Idle | Turn::Stopping) {
            let failed = matches!(self.talk.items().last(), Some(Item::Error(_)));
            let news = if failed { News::Failed } else { News::Stopped };
            self.set_news(Some(news));
        } else if before == Turn::Stopping {
            // The reader did that.
            self.set_news(None);
        }
    }

    /// Prepares for answering if there is another question than before.
    fn note_question(&mut self, before: Option<String>) {
        let ask = self.talk.ask();
        if ask.map(|ask| &ask.id) != before.as_ref() {
            self.chosen = vec![Vec::new(); ask.map_or(0, |ask| ask.questions.len())];
        }
    }

    fn answer(&mut self, id: &str, reply: Reply, window: &mut Window, cx: &mut Context<Self>) {
        self.reply(id, reply, cx);
        self.focus(window, cx);
    }

    /// Answers a question of the agent, unless that has happened already.
    pub(crate) fn reply(&mut self, id: &str, reply: Reply, cx: &mut Context<Self>) {
        if let Some(ask) = self.talk.answered(id) {
            if let Some(session) = &self.session {
                session.reply(&ask, &reply);
            }
            self.note_question(Some(ask.id));
        }
        cx.notify();
    }

    fn choose(&mut self, question: usize, option: &str, several: bool, cx: &mut Context<Self>) {
        if let Some(chosen) = self.chosen.get_mut(question) {
            let before = chosen.iter().position(|chosen| chosen == option);
            match before {
                Some(index) => drop(chosen.remove(index)),
                None => {
                    if !several {
                        chosen.clear();
                    }
                    chosen.push(option.to_owned());
                }
            }
        }
        cx.notify();
    }

    /// Ends the turn. Asking twice ends the program.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &self.session {
            if self.talk.turn() == Turn::Stopping {
                session.kill();
            } else {
                session.interrupt();
            }
        }
        self.talk.stopping();
        cx.notify();
    }

    /// Saves the chat for the last time.
    pub fn leave(&mut self) {
        self.saving = Task::ready(());
        self.save();
        self.file = None;
    }

    /// Ends the chat and deletes what was kept of it here. Nobody else may use
    /// its file until then, for which `held` is kept.
    pub fn discard(&mut self, held: Option<Held>, cx: &mut Context<Self>) {
        self.reports = Task::ready(());
        self.session = None;
        self.saving = Task::ready(());
        self.is_saving = false;
        if let Some(file) = self.file.take() {
            let images = self.images.clone();
            let delete = move || {
                // What is left if this fails does no harm.
                let _ = std::fs::remove_file(file);
                let _ = std::fs::remove_dir_all(images);
                drop(held);
            };
            cx.background_executor()
                .spawn(async move { delete() })
                .detach();
        }
    }

    /// What closing the chat would lose, if anything.
    pub fn loss(&self) -> Option<String> {
        if self.helper.is_some() {
            return None;
        }
        let talk = &self.talk;
        // Closing a side chat is not worth a question, unless something was
        // written that would be gone.
        let side = talk.side.is_some();
        let losses = [
            (self.is_working() && !side, "The agent stops."),
            (!talk.queue().is_empty(), "Queued messages are dropped."),
            (
                !talk.draft.trim().is_empty() || self.adding > 0,
                "The message you have not sent is lost.",
            ),
            (
                !self.is_empty() && talk.session.is_none() && !side,
                "The chat cannot be opened again.",
            ),
        ];
        let losses = losses.into_iter().filter(|(lost, _)| *lost);
        let losses: Vec<_> = losses.map(|(_, what)| what).collect();
        (!losses.is_empty()).then(|| losses.join(" "))
    }

    /// Lets a side chat change things like any other.
    pub fn make_ordinary(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let old = self.list.item_count();
        self.talk.make_ordinary();
        self.list
            .splice(old..old, self.talk.items().len().saturating_sub(old));
        if let Some(session) = &self.session {
            session.allow_changes();
        }
        self.focus(window, cx);
        self.save_soon(cx);
        cx.notify();
    }

    /// Says what this is beside, above the message.
    fn side(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let side = self.talk.side.as_ref()?;
        let what = match &side.of {
            Some(of) => format!("Beside \u{201c}{of}\u{201d}"),
            None => "Side chat".into(),
        };
        let button = framed(segment("Allow changes", false))
            .tooltip(|window, cx| {
                let about = "Makes this an ordinary chat, which works in the same folder";
                Tooltip::new(about).build(window, cx)
            })
            .on_click(cx.listener(|this, _, window, cx| this.make_ordinary(window, cx)));
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_size(ui(12.))
                .text_color(rgb(theme::MUTED))
                .child(ellipsis(what))
                .child(muted("Only reads"))
                .child(button),
        )
    }

    /// Shows another conversation, but keeps the message being written.
    pub fn show(&mut self, talk: Conversation, window: &mut Window, cx: &mut Context<Self>) {
        self.reports = Task::ready(());
        self.session = None;
        let mut old = std::mem::replace(&mut self.talk, talk);
        if self.talk.address.is_empty() {
            self.talk.address = new_address();
        }
        self.talk.take_draft(&mut old);
        self.set_message(self.talk.draft.clone(), window, cx);
        self.editing = None;
        self.chosen.clear();
        self.unfolded.clear();
        self.list.reset(self.talk.items().len());
        self.list.set_follow_mode(FollowMode::Tail);
        self.focus(window, cx);
        self.prepare(cx);
        self.save_soon(cx);
        cx.notify();
    }

    /// Begins anew in the same tab. What was said is among the earlier chats.
    fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_working() && self.talk.queue().is_empty() {
            self.begin_anew(window, cx);
            return;
        }
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            "Begin anew in this tab?",
            Some("The agent stops, and queued messages are dropped."),
            &["Begin anew", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await == Ok(0) {
                // Fails only if the chat has closed.
                let _ = this.update_in(cx, |this, window, cx| this.begin_anew(window, cx));
            }
        })
        .detach();
    }

    fn begin_anew(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_message(String::new(), window, cx);
        self.talk.draft.clear();
        let mut talk = self.talk.with_same_choices();
        // Other agents still reach it.
        talk.address.clone_from(&self.talk.address);
        self.explaining.clear();
        self.set_news(None);
        self.show(talk, window, cx);
    }

    fn edit_queued(&mut self, queued: &Queued, window: &mut Window, cx: &mut Context<Self>) {
        let id = queued.id;
        let text = queued.text.clone();
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 8)
                .submit_on_enter(true)
                .default_value(text)
        });
        input.update(cx, |input, cx| mark_names(input, self.talk.images(), cx));
        let events = cx.subscribe_in(&input, window, |this, input, event, window, cx| {
            if matches!(event, InputEvent::Change) {
                let images = this.talk.images();
                input.update(cx, |input, cx| mark_names(input, images, cx));
            }
            if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                this.finish_editing(window, cx);
            }
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        self.editing = Some((id, input, events));
        cx.notify();
    }

    fn finish_editing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((id, input, _)) = self.editing.take() {
            let text = input.read(cx).value().trim().to_owned();
            if text.is_empty() {
                self.talk.remove(id);
            } else {
                self.talk.edit(id, text);
            }
        }
        self.focus(window, cx);
        // The queue may have been waiting for this.
        self.go_on(cx);
    }

    fn item(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        self.look_at(index, cx);
        let Some(item) = self.talk.items().get(index) else {
            return div().into_any_element();
        };
        let above = index
            .checked_sub(1)
            .and_then(|above| self.talk.items().get(above));
        let row = div().w_full();
        // Beside the text it would make the layout ask how narrow the text
        // can be, which is slow if that is long.
        let time = |item: gpui::Div, right: f32| match times::stamp(index, self.talk.time(index)) {
            Some((stamp, space)) => item.relative().pr(ui(right + space)).child(
                stamp
                    .absolute()
                    .top(ui(if right > 0. { 10.5 } else { 0.5 }))
                    .right(ui(right)),
            ),
            None => item,
        };
        let item = match item {
            Item::User(text) => row
                .child(
                    time(div().px_3(), 12.)
                        .py(ui(10.))
                        .rounded(px(8.))
                        .bg(rgb(theme::CHROME))
                        .child(selectable(("user-text", index), text.clone()))
                        .children(self.sent_images(index, text)),
                )
                .into_any_element(),
            Item::Agent(text) => {
                let text = self.markdown(index, text, cx);
                let text = div().w_full().max_w(ui(LONGEST_LINE)).child(text);
                time(row, 0.).child(text).into_any_element()
            }
            Item::From(letter) => self.letter(index, letter, cx),
            Item::Tool(tool) => match &tool.sends {
                Some(sends) => self.sent(index, tool, sends, cx),
                None => self.tool(index, tool, window, cx),
            },
            Item::Note(text) => row
                .text_size(ui(12.5))
                .text_color(rgb(theme::MUTED))
                .child(SharedString::from(text.clone()))
                .into_any_element(),
            Item::Error(text) => row
                .child(
                    div()
                        .pl_3()
                        .border_l_2()
                        .border_color(rgb(theme::REMOVED))
                        .child(SharedString::from(text.clone())),
                )
                .into_any_element(),
        };
        inset(item)
            // Otherwise its buttons take the clicks for those with the same
            // name in other items.
            .id(("item", index))
            .pt(ui(space_above(above, &self.talk.items()[index])))
            .into_any_element()
    }

    /// The text of an agent, with links that work.
    pub(crate) fn markdown(
        &self,
        index: usize,
        text: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let text = markdown::prepare(text).into_owned();
        let text = markdown::view(("agent-text", index), text);
        let (root, pane) = (self.root.clone(), cx.weak_entity());
        text.on_link_click(move |url, _, window, cx| {
            follow_link(url, &root, &root, window, cx, |path, cx| {
                // Fails only if the window has closed.
                let _ = pane.update(cx, |_, cx| cx.emit(AgentEvent::Open(path)));
            });
        })
    }

    /// Draws a step again, which may be higher now.
    pub(crate) fn step_changed(&mut self, index: usize, cx: &mut Context<Self>) {
        self.list.remeasure_items(index..index + 1);
        cx.notify();
    }

    fn tool(
        &self,
        index: usize,
        tool: &Tool,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.unfolded.contains(&index);
        let spot = self.spot(&tool.id, cx);
        let later = self.comes_later(index, tool, cx);
        let waits = later || spot.is_some_and(|spot| !spot.runs());
        let helper = match &self.helper {
            Some(beside) => beside.parent.read(cx).talk.helper(&tool.id),
            None => self.talk.helper(&tool.id),
        };
        // One in the background goes on after its step.
        let tool_state = match spot {
            Some(_) => ToolState::Running,
            None => helper.map_or(tool.state, |helper| helper.state),
        };
        let runs = tool_state == ToolState::Running && !waits;
        let failed = tool_state == ToolState::Failed;
        let summary = match helper {
            Some(helper) => {
                let doing = helper.doing().filter(|_| helper.is_running());
                let doing = doing.map(|doing| without_folder(doing, &self.root));
                let doing = doing.map_or(String::new(), |doing| format!(": {doing}"));
                format!("{}{doing}", helper.about)
            }
            None => match (self.looked_at.get(&tool.id), &tool.path) {
                (Some(Some(_)), Some(path)) => path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                _ => without_folder(&tool.summary, &self.root).to_owned(),
            },
        };
        let has_helper = helper.is_some();
        let id = tool.id.clone();
        let sent = self.talk.time(index);
        // The time it waited is not counted.
        let lasts = match spot {
            Some(spot) => Some(times::clock(spot.since.elapsed().as_secs())),
            None if runs => times::running_for(sent),
            None => None,
        };
        let state = match tool_state {
            ToolState::Running if later => Some(("not started", theme::MUTED)),
            ToolState::Running if waits => Some(("waiting", theme::TEXT)),
            ToolState::Running => Some(("running", theme::TEXT)),
            ToolState::Done => None,
            ToolState::Failed => Some(("failed", theme::REMOVED)),
            ToolState::Stopped => Some(("stopped", theme::MUTED)),
        };
        let place = spot.filter(|_| waits).map(Spot::in_line);
        let sign = match tool_state {
            _ if runs => builds::turning(STEP_ICON, theme::ACCENT, cx),
            _ if waits => icon("clock", STEP_ICON, theme::MUTED),
            _ if failed => icon(step_icon(&tool.name), STEP_ICON, theme::REMOVED),
            _ => icon(step_icon(&tool.name), STEP_ICON, theme::LINE_NUMBER),
        };
        let bar = (runs || spot.is_some()).then(|| {
            running_bar(match runs {
                true => theme::ACCENT,
                false => theme::LINE_NUMBER,
            })
        });
        let to_file = tool.path.clone().map(|path| {
            div()
                .id("open")
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(3.))
                .hover(|style| style.bg(rgb(theme::PRESSED)))
                .opacity(0.)
                .group_hover(STEP, |style| style.opacity(1.))
                .child(icon("square-arrow-out-up-right", 13., theme::TEXT))
                .tooltip(|window, cx| Tooltip::new("Open the file").build(window, cx))
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    cx.emit(AgentEvent::Open(path.clone()));
                }))
        });
        let picture = self.picture(tool, cx);
        let has_picture = picture.is_some();
        let line = div()
            .id(("step", index))
            .group(STEP)
            // Its icon, not its background, lines up with the text around it.
            .mx(ui(-8.))
            .px(ui(8.))
            .map(|line| match has_picture {
                true => line.py(ui(4.)),
                false => line.h(ui(26.)),
            })
            .flex()
            .items_center()
            .gap(ui(STEP_GAP))
            .rounded(px(4.))
            .cursor_pointer()
            .text_size(ui(12.5))
            .hover(|style| style.bg(rgb(theme::HOVERED)))
            .relative()
            .children(bar)
            .child(sign)
            .children(picture)
            // The picture says that it was looked at.
            .children((!has_picture).then(|| {
                div()
                    .flex_none()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(if runs || open {
                        theme::TEXT
                    } else {
                        theme::MUTED
                    }))
                    .child(step_name(&tool.name))
            }))
            .child(
                ellipsis(summary)
                    .font_family(theme::code_font())
                    .text_size(ui(12.))
                    .text_color(rgb(theme::LINE_NUMBER)),
            )
            .children(state.map(|(label, colour)| {
                let label = match (&lasts, &place) {
                    (Some(lasts), Some(place)) => format!("{place}, {label} {lasts}"),
                    (Some(lasts), None) => format!("{label} {lasts}"),
                    (None, _) => label.to_owned(),
                };
                muted(label).text_color(rgb(colour))
            }))
            .children(times::stamp(index, sent).map(|(stamp, _)| stamp))
            // Kept free in every row, so that the states line up.
            .child(div().size(ui(20.)).flex_none().children(to_file))
            .child(match has_helper {
                true => icon("arrow-right", 14., theme::LINE_NUMBER),
                false => fold_icon(open),
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                if has_helper {
                    // Its task and its answer are there as well.
                    cx.emit(AgentEvent::Helper(id.clone()));
                    return;
                }
                if !this.unfolded.remove(&index) {
                    this.unfolded.insert(index);
                }
                this.step_changed(index, cx);
            }));
        let details = open.then(|| {
            let part = |part, text: &String| {
                let id = ("step-text", index * 2 + part);
                (!text.is_empty()).then(|| preformatted(id, text.clone()))
            };
            let detail = part(0, &tool.detail).map(|detail| {
                let button = self.explain_button(index, tool, cx);
                div().relative().child(detail).children(button)
            });
            div()
                .pl(ui(STEP_ICON + STEP_GAP))
                .pt_1()
                .pb_2()
                .children(detail)
                .children(self.explanation(index, tool))
                .children(
                    part(1, &tool.output)
                        .map(|output| div().text_color(rgb(theme::MUTED)).child(output)),
                )
        });
        div()
            .w_full()
            .child(line)
            .children(details)
            .into_any_element()
    }

    fn question(&self, ask: &Ask, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let id = ask.id.clone();
        let button = |label: SharedString, main: bool, reply: Reply, cx: &mut Context<Self>| {
            let id = id.clone();
            framed(segment(label, main)).on_click(cx.listener(move |this, _, window, cx| {
                this.answer(&id, reply.clone(), window, cx);
            }))
        };
        let mut buttons = div().flex().flex_wrap().gap_2();
        if ask.questions.is_empty() {
            buttons = buttons.child(button("Allow".into(), true, Reply::Allow, cx));
        } else if self.chosen.iter().all(|chosen| !chosen.is_empty()) {
            let answers = Reply::Answers(self.chosen.clone());
            buttons = buttons.child(button("Answer".into(), true, answers, cx));
        }
        // The longest comes last, so that the others keep their places.
        let always = ask.always.as_ref().filter(|_| ask.questions.is_empty());
        let always = always.map(|(label, _)| button(label.into(), false, Reply::AllowAlways, cx));
        let buttons = buttons
            .child(button("Decline".into(), false, Reply::Deny, cx))
            .children(always);
        let detail = (ask.questions.is_empty() && !ask.detail.is_empty()).then(|| {
            if ask.is_plan() {
                let plan = markdown::prepare(&ask.detail).into_owned();
                let plan = div()
                    .id("plan-frame")
                    .max_h(ui(320.))
                    .overflow_y_scroll()
                    .child(markdown::view("plan", plan));
                plan.into_any_element()
            } else {
                preformatted("ask-detail", ask.detail.clone()).into_any_element()
            }
        });
        let questions = ask.questions.iter().enumerate();
        let questions: Vec<_> = questions
            .map(|(index, question)| self.options(index, question, cx))
            .collect();
        div()
            .flex_none()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .border_t_1()
            .border_color(rgb(theme::ACCENT))
            .bg(rgb(theme::CHROME))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(ask.title()))
            .children(detail)
            .children(questions)
            .child(buttons)
    }

    fn options(&self, index: usize, question: &Question, cx: &mut Context<Self>) -> AnyElement {
        let several = question.several;
        let chosen = self.chosen.get(index);
        let options = question
            .options
            .iter()
            .enumerate()
            .map(|(row, (label, about))| {
                let on = chosen.is_some_and(|chosen| chosen.contains(label));
                let mark = match (several, on) {
                    (true, true) => "square-check",
                    (true, false) => "square",
                    (false, true) => "circle-dot",
                    (false, false) => "circle",
                };
                let option = label.clone();
                div()
                    .id(("option", index * 100 + row))
                    .px_2()
                    .py_1()
                    .flex()
                    .gap_2()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(theme::HOVERED)))
                    .child(
                        // As high as the first line of the text beside it.
                        div().h(ui(LINE)).flex().items_center().child(icon(
                            mark,
                            15.,
                            if on { theme::ACCENT } else { theme::MUTED },
                        )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(SharedString::from(label.clone()))
                            .child(
                                div()
                                    .text_color(rgb(theme::MUTED))
                                    .child(SharedString::from(about.clone())),
                            ),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.choose(index, &option, several, cx);
                    }))
            });
        div()
            .child(SharedString::from(question.text.clone()))
            .children(options)
            .into_any_element()
    }

    fn queue(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let queue = self.talk.queue();
        let paused = self.talk.is_paused() && !self.is_working();
        let far = queue
            .first()
            .is_some_and(|first| first.alone > 0 && first.held);
        let heading = match paused {
            true if far => format!(
                "{} from agents, which waits for you after {} without you or because you stopped \
                 this one",
                count(queue.len(), "message"),
                count(settings::get(cx).agent_turns as usize, "turn"),
            ),
            true => format!(
                "{} waiting. The queue is paused.",
                count(queue.len(), "message")
            ),
            false => format!("{} to send after this turn", count(queue.len(), "message")),
        };
        let resume = paused.then(|| {
            framed(segment("Send next", true)).on_click(cx.listener(|this, _, window, cx| {
                this.focus(window, cx);
                this.resume(cx);
            }))
        });
        let rows = queue.iter().enumerate().map(|(index, queued)| {
            let id = queued.id;
            let row = div().flex().items_center().gap_1().pl_3().pr_2().py(px(2.));
            if let Some((edited, input, _)) = &self.editing
                && *edited == id
            {
                let done = framed(segment("Done", true))
                    .on_click(cx.listener(|this, _, window, cx| this.finish_editing(window, cx)));
                return row
                    .child(div().flex_1().min_w_0().child(long_text(input)))
                    .child(done)
                    .into_any_element();
            }
            let line = queued.text.lines().next().unwrap_or_default().to_owned();
            let line = match &queued.from {
                Some(from) => format!("From {}: {line}", from.name),
                None => line,
            };
            let own = queued.from.is_none();
            let copy = queued.clone();
            let sooner = (index > 0).then(|| {
                let button = segment("Sooner", false).id(("sooner", id as usize));
                button.on_click(cx.listener(move |this, _, _, cx| {
                    this.talk.send_sooner(id);
                    this.save_soon(cx);
                    cx.notify();
                }))
            });
            let edit = segment("Edit", false).id(("edit", id as usize)).on_click(
                cx.listener(move |this, _, window, cx| this.edit_queued(&copy, window, cx)),
            );
            let remove = segment("Remove", false)
                .id(("remove", id as usize))
                .on_click(cx.listener(move |this, _, _, cx| this.unqueue(id, cx)));
            row.child(ellipsis(line))
                .children(sooner)
                .children(own.then_some(edit))
                .child(remove)
                .into_any_element()
        });
        let rows: Vec<_> = rows.collect();
        (!queue.is_empty()).then(|| {
            div()
                .id("queue")
                .flex_none()
                .max_h(ui(220.))
                .overflow_y_scroll()
                .py_1()
                .border_t_1()
                .border_color(rgb(theme::BORDER))
                .child(
                    div()
                        .px_3()
                        .py_1()
                        .flex()
                        .items_center()
                        .child(muted(heading).flex_1())
                        .children(resume),
                )
                .children(rows)
        })
    }

    fn progress(&self) -> Option<String> {
        let doing = match self.talk.turn() {
            Turn::Idle => return None,
            _ if self.talk.ask().is_some() => "Waiting for your answer",
            Turn::Sent => "Starting",
            Turn::Working => "Working",
            Turn::Thinking => "Thinking",
            Turn::Stopping => "Stopping",
        };
        Some(format!(
            "{doing}, {}",
            times::duration(self.since.elapsed().as_secs())
        ))
    }

    /// What it has used, as far as that is known.
    fn usage(&self) -> Vec<String> {
        let talk = &self.talk;
        let context = talk.context.map(|used| match talk.window {
            Some(window) => format!("{} of {} tokens", thousands(used), thousands(window)),
            None => format!("{} tokens", thousands(used)),
        });
        let cost = talk.cost.filter(|_| context.is_some());
        let cost = cost.map(|cost| match cost {
            ..0.01 => "under $0.01 at API prices".to_owned(),
            _ => format!("about ${cost:.2} at API prices"),
        });
        context.into_iter().chain(cost).collect()
    }
}

pub(crate) fn thousands(tokens: u64) -> String {
    match tokens {
        0..1000 => tokens.to_string(),
        1000..1_000_000 => format!("{}k", tokens / 1000),
        1_000_000..1_000_000_000 => format!("{:.1}M", tokens as f64 / 1e6),
        _ => format!("{:.2}B", tokens as f64 / 1e9),
    }
}

pub(crate) fn framed(button: gpui::Stateful<gpui::Div>) -> gpui::Stateful<gpui::Div> {
    button
        .rounded(px(4.))
        .border_1()
        .border_color(rgb(theme::CONTROL_LINE))
}

/// The space beside everything in the pane. It begins where the icon of the
/// first tab does.
fn inset(row: impl IntoElement) -> gpui::Div {
    div().w_full().px(ui(12.)).child(row)
}

/// The space above an item. What belongs together is close together, and every
/// message of the reader begins something new.
fn space_above(above: Option<&Item>, item: &Item) -> f32 {
    match (above, item) {
        (None, _) => 4.,
        (_, Item::User(_) | Item::From(_)) => 28.,
        (Some(Item::User(_) | Item::From(_)), _) => 14.,
        (_, Item::Tool(tool)) if tool.sends.is_some() => 14.,
        (Some(Item::Tool(tool)), _) if tool.sends.is_some() => 14.,
        (Some(Item::Tool(_)), Item::Tool(_)) => 0.,
        _ => 10.,
    }
}

/// This program, which Codex has to be able to call. After an update while it
/// runs, Linux says that the file it was started from is deleted.
pub(crate) fn relay_program() -> Option<PathBuf> {
    static PROGRAM: LazyLock<Option<PathBuf>> = LazyLock::new(|| {
        let program = std::env::current_exe().ok()?;
        let name = program.to_str()?;
        Some(name.strip_suffix(" (deleted)").unwrap_or(name).into())
    });
    PROGRAM.clone()
}

fn step_icon(tool: &str) -> &'static str {
    match tool {
        "Bash" | "BashOutput" | "KillShell" => "terminal",
        "Read" => "file-text",
        "Edit" | "MultiEdit" | "Write" => "file-pen",
        "NotebookEdit" => "notebook-pen",
        "Grep" | "Glob" | "ToolSearch" => "search",
        "WebSearch" | "WebFetch" => "globe",
        "Agent" | "Task" => "bot",
        "Skill" => "book-open",
        "TodoWrite" | "ExitPlanMode" => "list-todo",
        _ => "wrench",
    }
}

/// Tools of other programs are called `mcp__program__what_it_does`.
fn step_name(tool: &str) -> SharedString {
    if tool == "ExitPlanMode" {
        return "Plan".into();
    }
    match tool
        .strip_prefix("mcp__")
        .and_then(|tool| tool.split_once("__"))
    {
        Some((_, what)) => what.replace('_', " ").into(),
        None => tool.to_owned().into(),
    }
}

/// Leaves out that a command first goes to the folder the chat is about, as
/// many do. What they are for would often be cut off.
fn without_folder<'a>(summary: &'a str, root: &Path) -> &'a str {
    let rest = summary.strip_prefix("cd ");
    let rest = rest.and_then(|rest| rest.strip_prefix(&*root.to_string_lossy()));
    let rest = rest.map(|rest| rest.trim_start_matches('/').trim_start());
    let rest = rest.and_then(|rest| rest.strip_prefix("&&").or(rest.strip_prefix(';')));
    match rest.map(str::trim_start) {
        Some(rest) if !rest.is_empty() => rest,
        _ => summary,
    }
}

/// Plain text to select with the mouse, together with the answers around it.
fn selectable(id: impl Into<gpui::ElementId>, text: String) -> impl IntoElement {
    SelectableText::new(id, text)
        .in_paint_order()
        .selection_color(rgb(theme::SELECTED).into())
}

/// A field for text that may be long. It is a row by itself, and those ask how
/// narrow the text can be, for which all of it is wrapped at every letter.
fn long_text(field: &Entity<TextareaState>) -> Textarea {
    Textarea::new(field).block()
}

fn preformatted(id: impl Into<gpui::ElementId>, text: String) -> impl IntoElement {
    div()
        .id(id)
        .my_1()
        .px_3()
        .py_2()
        .max_h(ui(260.))
        .overflow_y_scroll()
        .rounded(px(6.))
        .bg(rgb(theme::PANEL))
        .border_1()
        .border_color(rgb(theme::ROW_LINE))
        .font_family(theme::code_font())
        .text_size(ui(12.))
        .line_height(ui(18.))
        .child(selectable("text", text))
}

impl Render for AgentPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let empty = self.is_empty();
        let conversation = if empty {
            let hint = "Ask for a change, or ask about this code. \
                        The agent works in this folder, and its edits show up as changes.";
            let elsewhere = (self.elsewhere > 0).then(|| {
                let chats = count(self.elsewhere, "chat");
                format!(
                    "Another Verso has this folder open, with {chats}. What you begin here is \
                     kept as well. Once both are closed, the next one shows all chats."
                )
            });
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .max_w(ui(340.))
                        .flex()
                        .flex_col()
                        .gap_3()
                        .text_color(rgb(theme::MUTED))
                        .child(hint)
                        .children(elsewhere),
                )
                .into_any_element()
        } else {
            let items = list(self.list.clone(), cx.processor(Self::item)).size_full();
            div()
                .size_full()
                .py_3()
                .child(items)
                .vertical_scrollbar(&self.list)
                .into_any_element()
        };
        let working = self.is_working();
        let send = framed(segment(if working { "Queue" } else { "Send" }, true))
            .on_click(cx.listener(|this, _, window, cx| this.send(window, cx)));
        let stop = working.then(|| {
            let again = self.talk.turn() == Turn::Stopping;
            let button = framed(segment(if again { "Force stop" } else { "Stop" }, false));
            hint(button, Command::StopAgent).on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
        });
        let ask = self.talk.ask().cloned();
        let ask = ask.map(|ask| self.question(&ask, cx).into_any_element());
        let usage = self.usage().join("  \u{b7}  ");
        let state = self.progress().unwrap_or(usage);
        let state = (!state.is_empty()).then(|| {
            ellipsis(state)
                .flex_none()
                .text_size(ui(12.))
                .text_color(rgb(theme::MUTED))
        });
        let message = div()
            .flex()
            .flex_col()
            .gap_2()
            .children(self.side(cx))
            .children(self.turn_in_queue(cx))
            .children(state)
            .children(self.draft_images(cx))
            .child(long_text(&self.message))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(ui(12.))
                    .child(div().flex_1().min_w_0().child(self.choice_buttons()))
                    .children(stop)
                    .child(send),
            );
        let message = inset(message)
            .py_3()
            .border_t_1()
            .border_color(rgb(theme::BORDER));
        let composer = div()
            .flex_none()
            // The message reports this key and passes it on. Unclaimed, it
            // would come back as a new line.
            .on_action(|_: &Enter, _, _| {})
            .children(self.panel(cx))
            .child(message);
        let composer = self.with_choice_keys(composer, cx);
        div()
            .key_context("Agent")
            .when(self.helper.is_some(), |pane| {
                pane.track_focus(&self.reading)
            })
            // The text field would ignore a picture.
            .capture_action(cx.listener(|this, _: &Paste, window, cx| {
                if this.paste_images(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.drop_images(paths, window, cx);
            }))
            .size_full()
            .flex()
            .flex_col()
            .text_size(ui(14.))
            .line_height(ui(LINE))
            .child(div().flex_1().min_h_0().relative().child(conversation))
            .children(ask)
            .children(self.queue(cx))
            .child(match self.about_helper(cx) {
                Some(about) => about,
                None => composer.into_any_element(),
            })
    }
}

/// A button for a command that the window carries out.
pub(crate) fn action_button(
    label: impl Into<SharedString>,
    on: bool,
    command: Command,
) -> gpui::Stateful<gpui::Div> {
    hint(segment(label, on), command)
        .flex_none()
        .on_click(move |_, window, cx| {
            window.dispatch_action(Box::new(crate::command::Run(command)), cx);
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::tests::{open, settle};
    use gpui::TestAppContext;

    fn ended(error: Option<&str>) -> Vec<Event> {
        vec![Event::Ended {
            error: error.map(String::from),
            result: String::new(),
            cost: Some(0.5),
            window: None,
        }]
    }

    #[gpui::test]
    fn a_chat_is_saved_while_its_agent_keeps_writing(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (view, cx) = open(directory.path(), ["a\n", "b\n"], cx);
        let kept = tempfile::tempdir().unwrap();
        let file = kept.path().join("chat.json");
        let agent = view.read_with(cx, |view, _| view.agent().clone());
        agent.update(cx, |agent, _| agent.file = Some(file.clone()));
        let kept = || read(&file).map(|talk| talk.draft);
        let write = |text: String, cx: &mut gpui::VisualTestContext| {
            agent.update(cx, |agent, cx| {
                agent.talk.draft = text;
                agent.save_soon(cx);
            });
            cx.executor().advance_clock(Duration::from_millis(100));
            cx.run_until_parked();
        };
        // Many changes in a row are saved together.
        (0..20).for_each(|index| write(index.to_string(), cx));
        assert_eq!(kept(), None);
        (20..150).for_each(|index| write(index.to_string(), cx));
        assert!(kept().unwrap().parse::<u32>().unwrap() >= 90);
        cx.executor().advance_clock(SAVE_DELAY);
        cx.run_until_parked();
        assert_eq!(kept().as_deref(), Some("149"));

        // A chat that was closed does not come back.
        write("more".into(), cx);
        agent.update(cx, |agent, cx| agent.discard(None, cx));
        cx.executor().advance_clock(SAVE_DELAY * 2);
        cx.run_until_parked();
        assert_eq!(kept(), None);
    }

    #[gpui::test]
    fn messages_are_written_queued_and_sent_in_turn(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (view, cx) = open(directory.path(), ["a\n", "a\nb\n"], cx);
        let agent = view.read_with(cx, |view, _| view.agent().clone());
        let said = |cx: &mut gpui::VisualTestContext| {
            agent.read_with(cx, |agent, _| {
                let sent = agent.talk.items().iter().filter_map(|item| match item {
                    Item::User(text) => Some(text.clone()),
                    _ => None,
                });
                let queued = agent.talk.queue().iter().map(|queued| queued.text.clone());
                (sent.collect::<Vec<_>>(), queued.collect::<Vec<_>>())
            })
        };
        cx.simulate_keystrokes("ctrl-shift-i");
        settle(cx);
        cx.simulate_input("why?");
        // Neither shortcut may reach the code behind it.
        cx.simulate_keystrokes("ctrl-a shift-enter ctrl-z enter");
        settle(cx);
        assert_eq!(said(cx), (vec!["a.txt:2 why?".to_owned()], vec![]));
        for text in ["one", "two"] {
            cx.simulate_input(text);
            cx.simulate_keystrokes("enter");
        }
        assert_eq!(said(cx).1, ["one", "two"]);
        agent.update(cx, |agent, cx| {
            assert!(agent.is_working());
            agent.apply(ended(None), cx);
        });
        assert_eq!(
            said(cx),
            (
                vec!["a.txt:2 why?".into(), "one".into()],
                vec!["two".into()]
            )
        );
        agent.update(cx, |agent, cx| agent.apply(ended(Some("broken")), cx));
        settle(cx);
        assert_eq!(said(cx).1, ["two"]);
        agent.update(cx, |agent, cx| {
            assert!(!agent.is_working());
            assert_eq!(agent.state(), Some("The agent failed"));
            agent.seen(cx);
            assert_eq!(agent.state(), Some("Queued messages are waiting"));
            assert_eq!(agent.list.item_count(), agent.talk.items().len());
        });
        let document = view.read_with(cx, |view, _| {
            let document = view.code().document().unwrap();
            document.after.buffer.text().to_string()
        });
        assert_eq!(document, "a\nb\n");
    }

    #[gpui::test]
    fn clearing_begins_anew_in_the_same_tab(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (view, cx) = open(directory.path(), ["a\n", "b\n"], cx);
        let agent = view.read_with(cx, |view, _| view.agent().clone());
        let write = |text: &str, cx: &mut gpui::VisualTestContext| {
            agent.update_in(cx, |agent, window, cx| {
                agent.talk.draft = text.into();
                agent.send(window, cx);
            });
            settle(cx);
        };
        let items = |cx: &mut gpui::VisualTestContext| {
            agent.read_with(cx, |agent, _| agent.talk.items().len())
        };
        let address = agent.read_with(cx, |agent, _| agent.talk.address.clone());
        write("Hello", cx);
        write(CLEAR, cx);
        assert!(cx.has_pending_prompt() && items(cx) > 0);
        cx.simulate_prompt_answer("Cancel");
        settle(cx);
        assert!(items(cx) > 0);
        agent.update(cx, |agent, cx| agent.apply(ended(None), cx));
        write(CLEAR, cx);
        assert_eq!(items(cx), 0);
        agent.read_with(cx, |agent, _| {
            assert!(agent.is_empty() && agent.talk.draft.is_empty());
            assert_eq!(agent.talk.address, address);
        });
    }

    #[gpui::test]
    fn a_waiting_agent_says_so(cx: &mut TestAppContext) {
        use verso_agent::Step;
        let directory = tempfile::tempdir().unwrap();
        let (view, cx) = open(directory.path(), ["a\n", "a\nb\n"], cx);
        let agent = view.read_with(cx, |view, _| view.agent().clone());
        let entry = |session, runs| Entry {
            step: Step {
                session,
                id: "a".into(),
                command: "cargo test".into(),
                about: String::new(),
                root: "/code/other".into(),
            },
            part: "A=1 cargo test".into(),
            runs,
            since: Instant::now(),
        };
        assert_eq!(builds::named(&entry(1, true)), "cargo test in other");
        agent.update(cx, |agent, cx| {
            agent.waits = true;
            // It has no agent that could wait.
            agent.note_queue(&[entry(1, false)], cx);
            assert!(!agent.waits);
        });
        cx.update(|_, cx| {
            assert_eq!(builds::status(cx), None);
            settings::set(Some("models"), "queue", Some("off".into()), cx);
            assert!(!settings::get(cx).queue);
        });
    }

    #[gpui::test]
    fn text_is_selected_across_messages_with_the_mouse(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (view, cx) = open(directory.path(), ["a\n", "b\n"], cx);
        let agent = view.read_with(cx, |view, _| view.agent().clone());
        cx.simulate_keystrokes("ctrl-i");
        cx.simulate_input("question");
        cx.simulate_keystrokes("enter");
        agent.update(cx, |agent, cx| {
            let answer = "first part\n\nsecond part";
            agent.apply(vec![Event::TextDone(answer.into())], cx);
        });
        settle(cx);
        let list = agent.read_with(cx, |agent, _| agent.list.viewport_bounds());
        let (from, to) = (
            list.origin,
            list.bottom_right() - gpui::point(px(20.), px(5.)),
        );
        let (left, none) = (gpui::MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_down(from + gpui::point(px(5.), px(5.)), left, none);
        settle(cx);
        // Beginning beside the text is fine if the way leads over it.
        let middle = gpui::point(px(120.), px(26.));
        for at in [from + middle, to] {
            cx.simulate_mouse_move(at, left, none);
            settle(cx);
        }
        cx.simulate_mouse_up(to, left, none);
        cx.simulate_keystrokes("ctrl-c");
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        let copied = copied.unwrap_or_default();
        let lines: Vec<_> = copied.lines().filter(|line| !line.is_empty()).collect();
        assert_eq!(lines, ["question", "first part", "second part"]);
    }

    #[test]
    fn steps_say_what_they_are_for() {
        let short = |summary| without_folder(summary, Path::new("/code/a"));
        assert_eq!(short("cd /code/a && cargo test"), "cargo test");
        assert_eq!(short("cd /code/a; ls"), "ls");
        assert_eq!(short("cd /code/a/ && ls"), "ls");
        for whole in [
            "cd /code/ab && ls",
            "cd /code/a/b && ls",
            "cd /code/a",
            "ls",
        ] {
            assert_eq!(short(whole), whole);
        }
        assert_eq!(step_name("mcp__docs__read_file"), "read file");
        assert_eq!(step_name("Bash"), "Bash");
        assert_eq!(step_name("ExitPlanMode"), "Plan");
    }

    #[test]
    fn conversations_are_kept() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("new").join("a.json");
        let mut talk = Conversation::default();
        talk.submit("hello".into());
        talk.draft = "more".into();
        write(&file, &talk).unwrap();
        let read = read(&file).unwrap().restored();
        assert_eq!((read.items(), read.draft.as_str()), (talk.items(), "more"));
    }

    #[gpui::test]
    fn a_long_message_is_wrapped_only_once(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (view, cx) = open(directory.path(), ["a\n", "a\nb\n"], cx);
        let agent = view.read_with(cx, |view, _| view.agent().clone());
        cx.simulate_keystrokes("ctrl-shift-i");
        let text = "some words that fill more than a row ".repeat(20);
        cx.update(|window, cx| agent.update(cx, |agent, cx| agent.set_message(text, window, cx)));
        settle(cx);
        // This changes whenever lines are wrapped again.
        let wrapped = |cx: &mut gpui::VisualTestContext| {
            agent.read_with(cx, |agent, cx| {
                let shown = agent.message.read(cx).display_map();
                assert!(shown.wrap_row_count() > 1);
                shown.version()
            })
        };
        let before = wrapped(cx);
        cx.update(|window, _| window.refresh());
        settle(cx);
        assert_eq!(wrapped(cx), before);
    }
}
