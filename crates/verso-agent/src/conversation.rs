use crate::letters::{self, Letter, Sender, Sends};
use crate::times::{Times, now};
use crate::{Agent, Ask, Event, Helper, Image, Notice, Picks, image_names};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Item {
    User(String),
    /// A message from another agent.
    From(Letter),
    /// Markdown.
    Agent(String),
    Tool(Tool),
    Note(String),
    Error(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tool {
    pub id: String,
    pub name: String,
    pub summary: String,
    /// The file it is about.
    pub path: Option<PathBuf>,
    /// The message to another agent that it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sends: Option<Sends>,
    pub detail: String,
    pub output: String,
    pub state: ToolState,
    /// What a model said about it when the reader asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explanation: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolState {
    #[default]
    Running,
    Done,
    Failed,
    /// The turn ended before it did.
    Stopped,
}

/// A message to send when the current turn is over.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Queued {
    pub id: u64,
    pub text: String,
    /// The agent that wrote it, if it was not the reader.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<Sender>,
    /// How many turns in a row agents have caused with it.
    #[serde(default)]
    pub alone: u32,
    /// Whether the reader has to let it through.
    #[serde(default)]
    pub held: bool,
}

/// What becomes of a message from another agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Received {
    /// It is to be sent now.
    Now(String),
    /// It waits until the current turn is over.
    Later,
    /// It waits for the reader.
    Held,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Turn {
    #[default]
    Idle,
    /// A message was sent, and nothing has come back.
    Sent,
    Working,
    Thinking,
    /// The reader asked it to stop.
    Stopping,
}

/// Makes a conversation one for questions beside another. It only reads.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Side {
    /// What the other conversation is called, if that is known.
    pub of: Option<String>,
}

/// What has been said, and what is still to be sent.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Conversation {
    /// Who it is with.
    pub agent: Agent,
    items: Vec<Item>,
    times: Times,
    /// When that happened which is read from an earlier chat. The time in it
    /// may be missing.
    #[serde(skip)]
    past: Option<Option<u64>>,
    queue: Vec<Queued>,
    last_id: u64,
    /// After an interruption or error the queue waits for the reader.
    paused: bool,
    /// Text that has not been sent.
    pub draft: String,
    images: Vec<Image>,
    /// How other agents reach it. Set once it can be reached.
    pub address: String,
    /// The agent that started it and wants to know how it ended.
    pub reports_to: Option<String>,
    /// How many turns in a row other agents have caused.
    alone: u32,
    helpers: Vec<Helper>,
    /// What to tell the agent that started it.
    #[serde(skip)]
    report: Option<String>,
    /// Whether it has heard from this one in the current turn.
    #[serde(skip)]
    told: bool,
    pub session: Option<String>,
    /// The session to begin with a copy of. It has none of its own until the
    /// first message.
    pub fork_of: Option<String>,
    pub side: Option<Side>,
    /// To tell the agent with the next message.
    pub notice: Option<Notice>,
    /// What was checked out when the agent last worked.
    branch: Option<String>,
    /// Set if the agent gave it one.
    pub title: Option<String>,
    pub picks: Picks,
    pub model: String,
    pub effort: String,
    pub mode: String,
    /// Estimated, in dollars.
    pub cost: Option<f64>,
    /// Tokens used by the last request, and how many fit.
    pub context: Option<u64>,
    pub window: Option<u64>,
    #[serde(skip)]
    turn: Turn,
    #[serde(skip)]
    asks: Vec<Ask>,
    /// Whether the last item is text still being written.
    #[serde(skip)]
    writing: bool,
    /// Where the items of the current turn begin.
    #[serde(skip)]
    turn_start: usize,
}

const STOPPED: &str = "Stopped";

/// What the reader sees where the agent is told about another branch.
pub(crate) fn on_branch(name: &str) -> String {
    format!("{name} is checked out here now. The agent was told.")
}

impl Conversation {
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// Keeps the explanation of a step.
    pub fn explain(&mut self, id: &str, text: String) {
        let step = self.items.iter_mut().find_map(|item| match item {
            Item::Tool(tool) if tool.id == id => Some(tool),
            _ => None,
        });
        if let Some(tool) = step {
            tool.explanation = Some(text);
        }
    }

    /// The subagent that a step has started.
    pub fn helper(&self, step: &str) -> Option<&Helper> {
        self.helpers.iter().find(|helper| helper.step == step)
    }

    /// All subagents there have been.
    pub fn helpers(&self) -> &[Helper] {
        &self.helpers
    }

    /// Whether the last item is text that is still being written.
    pub fn is_writing(&self) -> bool {
        self.writing
    }

    /// Shows what a subagent did instead of an own conversation. Returns the
    /// first item that changed.
    pub fn follow(&mut self, helper: &Helper) -> usize {
        let old = std::mem::replace(&mut self.items, helper.items.clone());
        self.times = helper.times.clone();
        self.title = Some(helper.about.clone());
        for (new, old) in self.items.iter_mut().zip(&old) {
            if let (Item::Tool(new), Item::Tool(old)) = (new, old)
                && new.id == old.id
            {
                new.explanation.clone_from(&old.explanation);
            }
        }
        let same = self.items.iter().zip(&old).take_while(|(a, b)| a == b);
        same.count()
    }

    /// How many turns in a row other agents have caused.
    pub fn alone(&self) -> u32 {
        self.alone
    }

    /// The end of the task that another agent gave. It is returned once.
    pub fn take_report(&mut self) -> Option<(String, String)> {
        let report = self.report.take()?;
        Some((self.reports_to.take()?, report))
    }

    pub fn queue(&self) -> &[Queued] {
        &self.queue
    }

    pub fn is_paused(&self) -> bool {
        self.queue
            .first()
            .is_some_and(|first| self.paused || first.held)
    }

    pub fn turn(&self) -> Turn {
        self.turn
    }

    pub fn is_working(&self) -> bool {
        self.turn != Turn::Idle
    }

    /// The question to answer first.
    /// All that is asked at the moment.
    pub fn asks(&self) -> &[Ask] {
        &self.asks
    }

    pub fn ask(&self) -> Option<&Ask> {
        self.asks.first()
    }

    /// Takes a message from the reader, and returns it if it can be sent now.
    pub fn submit(&mut self, text: String) -> Option<String> {
        if self.is_working() {
            self.enqueue(text, None, 0, false);
            return None;
        }
        self.paused = false;
        Some(self.begin(text, None, 0))
    }

    fn enqueue(&mut self, text: String, from: Option<Sender>, alone: u32, held: bool) {
        self.last_id += 1;
        self.queue.push(Queued {
            id: self.last_id,
            text,
            from,
            alone,
            held,
        });
    }

    /// Takes a message from another agent. It is held back if the reader
    /// stopped this one, or if agents have caused more than `most` turns in a
    /// row.
    pub fn receive(&mut self, letter: Letter, alone: u32, most: u32) -> Received {
        let stopped = matches!(self.items.last(), Some(Item::Note(note)) if note == STOPPED);
        let held = alone > most || stopped || self.turn == Turn::Stopping;
        let Letter { from, text } = letter;
        if held || self.is_working() || !self.queue.is_empty() {
            self.enqueue(text, Some(from), alone, held);
            return if held {
                Received::Held
            } else {
                Received::Later
            };
        }
        self.paused = false;
        Received::Now(self.begin(text, Some(from), alone))
    }

    /// Takes the next queued message, if it is time to send it. A message
    /// being edited holds the queue.
    pub fn next(&mut self, edited: Option<u64>) -> Option<String> {
        let first = self.queue.first()?;
        if self.is_working() || self.paused || first.held || edited == Some(first.id) {
            return None;
        }
        let first = self.queue.remove(0);
        Some(self.begin(first.text, first.from, first.alone))
    }

    /// Notes what is checked out in the folder now. The agent sees it while it
    /// works, and is told later if it changes in between.
    pub fn on_branch(&mut self, branch: Option<&str>) {
        let Some(branch) = branch else {
            return;
        };
        let known = self.branch.as_deref();
        if self.is_working() || self.items.is_empty() || known.is_none() {
            self.branch = Some(branch.to_owned());
        } else if matches!(self.notice, None | Some(Notice::Branch(_))) {
            let moved = known != Some(branch);
            self.notice = moved.then(|| Notice::Branch(branch.to_owned()));
        }
    }

    fn push(&mut self, item: Item) {
        let time = self.past.unwrap_or_else(|| Some(now()));
        self.times.add(self.items.len(), time);
        self.items.push(item);
    }

    /// When an item was sent or began, in seconds since 1970, if known.
    pub fn time(&self, index: usize) -> Option<u64> {
        self.times.get(index)
    }

    /// Begins a turn, and returns what the agent gets to read.
    fn begin(&mut self, text: String, from: Option<Sender>, alone: u32) -> String {
        self.alone = alone;
        self.told = false;
        if let Some(Notice::Branch(name)) = self.notice.clone() {
            self.push(Item::Note(on_branch(&name)));
            self.branch = Some(name);
        }
        self.turn_start = self.items.len();
        if self.side.is_some() && self.title.is_none() {
            // How the other conversation began says nothing about this one.
            self.title = text.trim().lines().next().map(String::from);
        }
        self.turn = Turn::Sent;
        let Some(from) = from else {
            self.push(Item::User(text.clone()));
            return text;
        };
        let letter = Letter { from, text };
        let sealed = letter.sealed();
        self.push(Item::From(letter));
        sealed
    }

    /// Adds a picture. Its name still has to be put into a message.
    pub fn add_image(&mut self, file: PathBuf) -> Image {
        let said = self.items.iter().filter_map(|item| match item {
            Item::User(text) => Some(text),
            _ => None,
        });
        let queued = self.queue.iter().map(|queued| &queued.text);
        let texts = said.chain(queued).chain([&self.draft]);
        let named = texts.flat_map(|text| image_names(text).map(|(_, number)| number));
        let numbers = self.images.iter().map(|image| image.number).chain(named);
        let number = numbers.max().unwrap_or(0).saturating_add(1);
        let image = Image { number, file };
        self.images.push(image.clone());
        image
    }

    pub fn images(&self) -> &[Image] {
        &self.images
    }

    /// The pictures that a text names, each of them once.
    pub fn images_in(&self, text: &str) -> Vec<Image> {
        let mut found: Vec<Image> = Vec::new();
        for (_, number) in image_names(text) {
            let image = self.images.iter().find(|image| image.number == number);
            if let Some(image) = image.filter(|image| !found.contains(image)) {
                found.push(image.clone());
            }
        }
        found
    }

    /// Moves the unsent text here from another conversation. Its pictures get
    /// numbers that are free here.
    pub fn take_draft(&mut self, other: &mut Self) {
        let draft = std::mem::take(&mut other.draft);
        let mut new = draft.clone();
        let images = other.images_in(&draft);
        let images: Vec<_> = images
            .into_iter()
            .map(|image| (image.number, self.add_image(image.file).name()))
            .collect();
        let names: Vec<_> = image_names(&draft).collect();
        for (range, number) in names.into_iter().rev() {
            if let Some((_, name)) = images.iter().find(|(old, _)| *old == number) {
                new.replace_range(range, name);
            }
        }
        self.draft = new;
    }

    /// Lets the queue go on after an interruption or error.
    pub fn resume(&mut self) {
        self.paused = false;
        if let Some(first) = self.queue.first_mut() {
            first.held = false;
            // The reader knows of it, so agents may go on for as long again.
            first.alone = 0;
        }
    }

    pub fn remove(&mut self, id: u64) {
        self.queue.retain(|queued| queued.id != id);
    }

    pub fn edit(&mut self, id: u64, text: String) {
        if let Some(queued) = self.queue.iter_mut().find(|queued| queued.id == id) {
            queued.text = text;
        }
    }

    /// Moves a queued message one place forward.
    pub fn send_sooner(&mut self, id: u64) {
        if let Some(index @ 1..) = self.queue.iter().position(|queued| queued.id == id) {
            self.queue.swap(index - 1, index);
        }
    }

    pub fn stopping(&mut self) {
        if self.is_working() {
            self.turn = Turn::Stopping;
        }
    }

    /// Takes away a question that is being answered.
    pub fn answered(&mut self, id: &str) -> Option<Ask> {
        let index = self.asks.iter().position(|ask| ask.id == id)?;
        Some(self.asks.remove(index))
    }

    /// Notes what the agent reports, and returns the first item that changed.
    pub fn apply(&mut self, event: Event) -> usize {
        let unchanged = self.items.len();
        let working = |turn: Turn, now: Turn| match turn {
            Turn::Idle | Turn::Stopping => turn,
            _ => now,
        };
        match event {
            Event::Started {
                session,
                model,
                mode,
            } => {
                self.session = Some(session);
                self.fork_of = None;
                self.notice = None;
                self.model = model;
                self.mode = mode;
                if self.turn == Turn::Idle && !self.items.is_empty() {
                    // It goes on by itself, such as after a subagent is done.
                    self.turn_start = unchanged;
                    self.told = false;
                    self.turn = Turn::Working;
                }
                self.turn = working(self.turn, Turn::Working);
            }
            Event::Using {
                model,
                effort,
                mode,
            } => {
                self.model = model.unwrap_or_else(|| std::mem::take(&mut self.model));
                self.effort = effort.unwrap_or_else(|| std::mem::take(&mut self.effort));
                self.mode = mode.unwrap_or_else(|| std::mem::take(&mut self.mode));
            }
            // These are not about this conversation.
            Event::Offer(_) | Event::Skills(_) => {}
            Event::Thinking => self.turn = working(self.turn, Turn::Thinking),
            Event::Text(text) => {
                self.turn = working(self.turn, Turn::Working);
                if let (true, Some(Item::Agent(last))) = (self.writing, self.items.last_mut()) {
                    last.push_str(&text);
                    return unchanged - 1;
                }
                self.push(Item::Agent(text));
                self.writing = true;
            }
            Event::TextDone(text) => {
                let writing = std::mem::take(&mut self.writing);
                if let (true, Some(Item::Agent(last))) = (writing, self.items.last_mut()) {
                    *last = text;
                    return unchanged - 1;
                }
                self.push(Item::Agent(text));
            }
            Event::Tool(tool) => {
                self.turn = working(self.turn, Turn::Working);
                self.writing = false;
                self.push(Item::Tool(tool));
            }
            Event::HelperStarted {
                step,
                about,
                kind,
                task,
                background,
            } => {
                let from = Sender {
                    address: self.address.clone(),
                    name: self.title().unwrap_or("The agent").to_owned(),
                    ..Sender::default()
                };
                let helper = self.helper_of(&step);
                helper.about = about;
                helper.kind = kind;
                helper.background = background;
                helper.begin(Letter { from, text: task });
                return self.place_of(&step);
            }
            Event::Helper { step, event } => {
                if let Event::ToolDone { id, failed, .. } = &*event {
                    self.end_waited_for(id, *failed);
                }
                self.helper_of(&step).apply(*event);
                return self.place_of(&step);
            }
            Event::HelperEnded { step, state } => {
                let mut helpers = self.helpers.iter_mut();
                if let Some(helper) = helpers.find(|helper| helper.step == step) {
                    helper.end(state);
                    return self.place_of(&step);
                }
            }
            // This is for Verso.
            Event::Call(_) => {}
            Event::ToolDone { id, failed, output } => {
                self.end_waited_for(&id, failed);
                let find = |item: &Item| matches!(item, Item::Tool(tool) if tool.id == id);
                let index = self.items.iter().rposition(find);
                if let Some(index) = index
                    && let Item::Tool(tool) = &mut self.items[index]
                {
                    match &mut tool.sends {
                        Some(sends) if sends.starts => {
                            sends.to = letters::started(&output).map(String::from);
                        }
                        Some(sends) if !failed && sends.to == self.reports_to => {
                            self.told = true;
                            if sends.done {
                                self.reports_to = None;
                            }
                        }
                        _ => {}
                    }
                    tool.output = output;
                    tool.state = match failed {
                        true => ToolState::Failed,
                        false => ToolState::Done,
                    };
                    return index;
                }
            }
            Event::Ask(mut ask) => {
                ask.token = token();
                self.asks.push(ask);
            }
            Event::Withdrawn(id) => self.asks.retain(|ask| ask.id != id),
            Event::Context(used) => self.context = Some(used),
            Event::Note(note) => {
                self.writing = false;
                self.push(Item::Note(note));
            }
            Event::Ended {
                error,
                result,
                cost,
                window,
            } => {
                self.cost = cost.or(self.cost);
                self.window = window.or(self.window);
                let start = self.turn_start.min(self.items.len());
                let answered = |item: &Item| !matches!(item, Item::User(_) | Item::From(_));
                if error.is_none()
                    && !result.is_empty()
                    && !self.items[start..].iter().any(answered)
                {
                    // Commands such as /help answer only here.
                    self.push(Item::Agent(result));
                }
                return self.end(error);
            }
            Event::Exited(error) => {
                let waiting = self.waits_for_helper();
                for helper in &mut self.helpers {
                    helper.end(ToolState::Stopped);
                }
                if !self.is_working() {
                    if waiting {
                        self.write_report(false, Some("The agent ended too early."));
                    }
                    return unchanged;
                }
                let undelivered = self.turn == Turn::Sent;
                let error = error.unwrap_or_else(|| "The agent ended unexpectedly.".into());
                let undelivered = undelivered.then(|| self.items.get(self.turn_start).cloned());
                let undelivered = match undelivered.flatten() {
                    Some(Item::User(text)) => Some((text, None)),
                    Some(Item::From(letter)) => Some((letter.text, Some(letter.from))),
                    _ => None,
                };
                if let Some((text, from)) = undelivered {
                    // The message was never read, so it is not lost.
                    self.items.truncate(self.turn_start);
                    if let Some(Notice::Branch(name)) = &self.notice
                        && self.items.last() == Some(&Item::Note(on_branch(name)))
                    {
                        // The next attempt says it again.
                        self.items.pop();
                        self.turn_start = self.items.len();
                    }
                    self.last_id += 1;
                    let id = self.last_id;
                    let queued = Queued {
                        id,
                        text,
                        from,
                        alone: self.alone,
                        held: false,
                    };
                    self.queue.insert(0, queued);
                }
                return self.end(Some(error));
            }
        }
        unchanged
    }

    /// The record of a subagent, which may have begun before this program
    /// took part.
    fn helper_of(&mut self, step: &str) -> &mut Helper {
        let index = self.helpers.iter().position(|helper| helper.step == step);
        let index = index.unwrap_or_else(|| {
            self.helpers.push(Helper::new(step.to_owned()));
            self.helpers.len() - 1
        });
        &mut self.helpers[index]
    }

    /// A step that waited for its subagent is over, so that is as well.
    fn end_waited_for(&mut self, step: &str, failed: bool) {
        let mut helpers = self.helpers.iter_mut();
        let helper = helpers.find(|helper| helper.step == step && !helper.background);
        if let Some(helper) = helper {
            helper.end(match failed {
                true => ToolState::Failed,
                false => ToolState::Done,
            });
        }
    }

    /// Where a step is, or the end if it is not one of the agent itself.
    fn place_of(&self, step: &str) -> usize {
        let find = |item: &Item| matches!(item, Item::Tool(tool) if tool.id == step);
        let found = self.items.iter().rposition(find);
        found.unwrap_or(self.items.len())
    }

    /// Whether a subagent is still at work, after which the agent goes on.
    fn waits_for_helper(&self) -> bool {
        let mut helpers = self.helpers.iter();
        helpers.any(|helper| helper.background && helper.is_running())
    }

    /// Prepares what to tell the agent that gave the task.
    fn write_report(&mut self, stopped: bool, error: Option<&str>) {
        // It also has nothing new to say if it just wrote, such as a question.
        let unfinished = self.told || self.waits_for_helper();
        let unfinished = unfinished && !stopped && error.is_none();
        if self.reports_to.is_none() || unfinished {
            return;
        }
        let start = self.turn_start.min(self.items.len());
        let last = self.items[start..]
            .iter()
            .rev()
            .find_map(|item| match item {
                Item::Agent(text) => Some(text.clone()),
                _ => None,
            });
        self.report = Some(match (stopped, error) {
            (true, _) => "The user stopped my work on this.".into(),
            (_, Some(error)) => format!("My work on this failed: {error}"),
            _ => last.unwrap_or_else(|| "My turn ended without an answer.".into()),
        });
    }

    fn end(&mut self, error: Option<String>) -> usize {
        let stopped = self.turn == Turn::Stopping;
        self.turn = Turn::Idle;
        self.writing = false;
        self.asks.clear();
        self.paused = stopped || error.is_some();
        self.write_report(stopped, error.as_deref());
        for helper in self.helpers.iter_mut().filter(|helper| !helper.background) {
            helper.end(ToolState::Stopped);
        }
        let start = self.turn_start.min(self.items.len());
        for item in &mut self.items[start..] {
            if let Item::Tool(tool) = item
                && tool.state == ToolState::Running
            {
                tool.state = ToolState::Stopped;
            }
        }
        if stopped {
            self.push(Item::Note(STOPPED.into()));
        } else if let Some(error) = error {
            self.push(Item::Error(error));
        }
        start
    }

    /// Everything up to the next call happened at this time, if it is known.
    pub(crate) fn recall_at(&mut self, time: Option<u64>) {
        self.past = Some(time);
    }

    /// Adds something that was said before this program took part.
    pub(crate) fn recall(&mut self, item: Item) {
        self.writing = false;
        self.push(item);
    }

    /// Leaves out the beginning if there are more items than this.
    pub(crate) fn shorten(&mut self, limit: usize) {
        if self.items.len() > limit {
            let note = "The beginning of this long chat is not shown.";
            let first = self.items.len() - limit;
            self.items.drain(..first);
            self.items.insert(0, Item::Note(note.into()));
            self.times.replace_first(first);
        }
    }

    /// A new conversation that uses the same model and permissions.
    pub fn with_same_choices(&self) -> Self {
        Self {
            agent: self.agent,
            picks: self.picks.clone(),
            model: self.model.clone(),
            effort: self.effort.clone(),
            mode: self.mode.clone(),
            ..Self::default()
        }
    }

    /// A side chat that knows what the agent knows now. `None` before the
    /// agent has begun.
    pub fn forked(&self) -> Option<Self> {
        let session = self.session.clone()?;
        let mut items = self.items.clone();
        if self.turn == Turn::Sent {
            items.truncate(self.turn_start);
        } else if self.writing {
            items.pop();
        }
        // The copy does not get to see how these end.
        let mut times = Times::default();
        let mut kept = Vec::new();
        for (index, item) in items.into_iter().enumerate() {
            if !matches!(&item, Item::Tool(tool) if tool.state == ToolState::Running) {
                times.add(kept.len(), self.times.get(index));
                kept.push(item);
            }
        }
        let mut note = "Side chat. It knows what was said up to here, and nothing you say below \
                        reaches the original."
            .to_owned();
        if self.is_working() {
            note += " The original was in the middle of its work. What it does after this point \
                     is not known here.";
        }
        times.add(kept.len(), Some(now()));
        kept.push(Item::Note(note));
        Some(Self {
            items: kept,
            times,
            images: self.images.clone(),
            fork_of: Some(session),
            side: Some(Side {
                of: self.title().map(String::from),
            }),
            notice: Some(Notice::Side),
            context: self.context,
            window: self.window,
            ..self.with_same_choices()
        })
    }

    /// Hands an empty chat to another agent, which has other models.
    pub fn switch(&mut self, agent: Agent) {
        let used = !self.items.is_empty() || !self.queue.is_empty() || self.fork_of.is_some();
        if agent == self.agent || used {
            return;
        }
        self.agent = agent;
        self.session = None;
        self.picks.model = None;
        self.picks.effort = None;
        (self.model, self.effort) = Default::default();
    }

    /// Lets a side chat change things like any other.
    pub fn make_ordinary(&mut self) {
        let Some(side) = self.side.take() else {
            return;
        };
        self.notice = Some(Notice::Ordinary);
        if self.title.is_none() {
            let of = side.of.unwrap_or_default();
            self.title = Some(format!("Copy of {of}"));
        }
        self.push(Item::Note("This is an ordinary chat from here on.".into()));
    }

    /// Whether nothing was said or written yet.
    pub fn is_blank(&self) -> bool {
        self.items.is_empty() && self.queue.is_empty() && self.draft.trim().is_empty()
    }

    /// What it is about: its title, or else how it began.
    pub fn title(&self) -> Option<&str> {
        let began = || {
            self.items.iter().find_map(|item| match item {
                Item::User(text) => text.trim().lines().next(),
                _ => None,
            })
        };
        let side = self.side.as_ref().map(|_| "Side chat");
        self.title.as_deref().or(side).or_else(began)
    }

    /// Prepares a conversation that was saved while a turn was running.
    pub fn restored(mut self) -> Self {
        self.past = None;
        let unfinished =
            |item: &Item| matches!(item, Item::Tool(tool) if tool.state == ToolState::Running);
        if self.items.iter().any(unfinished) {
            self.turn_start = 0;
            self.end(None);
            // Nobody knows how it would have ended.
            self.report = None;
        }
        for helper in &mut self.helpers {
            helper.end(ToolState::Stopped);
        }
        self.paused = true;
        self
    }
}

/// Something that was never used before, also not by an earlier Verso.
fn token() -> String {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let count = LAST.fetch_add(1, Ordering::Relaxed);
    format!("{:x}-{count:x}", now.unwrap_or_default().as_nanos())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_go_with_the_messages_that_name_them() {
        let mut talk = Conversation::default();
        let first = talk.add_image("a.png".into());
        let second = talk.add_image("b.png".into());
        let text = format!(
            "{0} and {0}, not [Pasted Image #9] or [Pasted Image #x]",
            second.name()
        );
        assert_eq!(talk.images_in(&text), [second]);
        talk.draft = format!("see {}", first.name());

        // Another conversation has a picture with that number.
        let mut other = Conversation::default();
        other.add_image("c.png".into());
        other.take_draft(&mut talk);
        assert_eq!(other.draft, "see [Pasted Image #2]");
        assert_eq!(other.images_in(&other.draft)[0].file, first.file);
        assert_eq!(talk.draft, "");

        // One that was read from the agent's files names pictures it lacks.
        let mut old = Conversation::default();
        old.recall(Item::User("[Pasted Image #4]".into()));
        assert_eq!(old.add_image("d.png".into()).number, 5);
    }

    fn ended(error: Option<&str>) -> Event {
        Event::Ended {
            error: error.map(String::from),
            result: "x".into(),
            cost: None,
            window: None,
        }
    }

    fn started() -> Event {
        Event::Started {
            session: "s".into(),
            model: "m".into(),
            mode: "default".into(),
        }
    }

    #[test]
    fn the_agent_is_told_once_about_another_branch() {
        let mut talk = Conversation::default();
        talk.on_branch(Some("main"));
        talk.submit("Hello".into());
        talk.apply(started());
        // It does this itself.
        talk.on_branch(Some("feat/one"));
        talk.apply(Event::Ended {
            error: None,
            result: String::new(),
            cost: None,
            window: None,
        });
        talk.on_branch(Some("feat/one"));
        assert_eq!(talk.notice, None);
        talk.on_branch(Some("main"));
        assert_eq!(talk.notice, Some(Notice::Branch("main".into())));
        talk.on_branch(Some("feat/one"));
        assert_eq!(talk.notice, None);
        talk.on_branch(Some("feat/two"));
        talk.submit("Go on".into());
        assert!(
            matches!(&talk.items()[1..], [Item::Note(note), Item::User(_)] if note.contains("feat/two"))
        );
        talk.apply(started());
        assert_eq!(talk.notice, None);
    }

    #[test]
    fn a_side_chat_begins_with_what_the_agent_has_finished() {
        let mut talk = Conversation::default();
        talk.submit("Pick a library".into());
        assert!(talk.forked().is_none());
        let step = |id: &str| {
            Event::Tool(Tool {
                id: id.into(),
                name: "Bash".into(),
                summary: String::new(),
                path: None,
                sends: None,
                detail: String::new(),
                output: String::new(),
                state: ToolState::Running,
                explanation: None,
            })
        };
        let done = Event::ToolDone {
            id: "one".into(),
            failed: false,
            output: String::new(),
        };
        for event in [started(), step("one"), step("two"), done] {
            talk.apply(event);
        }
        talk.apply(Event::Text("Half a sen".into()));
        talk.draft = "unsent".into();
        talk.submit("queued".into());
        let before = serde_json::to_value(&talk).unwrap();

        let mut side = talk.forked().unwrap();
        assert_eq!(serde_json::to_value(&talk).unwrap(), before);
        let [Item::User(_), Item::Tool(tool), Item::Note(note)] = side.items() else {
            panic!("{:?}", side.items());
        };
        assert_eq!(tool.id, "one");
        assert!(note.contains("in the middle"));
        assert!(side.draft.is_empty() && side.queue().is_empty() && !side.is_working());
        assert_eq!(
            side.side.as_ref().unwrap().of.as_deref(),
            Some("Pick a library")
        );
        assert_eq!(side.title(), Some("Side chat"));

        // A message that never arrived is sent again as the first one.
        side.submit("Why not the other?".into());
        side.apply(Event::Exited(Some("No".into())));
        assert_eq!(
            (side.fork_of.as_deref(), side.notice.clone()),
            (Some("s"), Some(Notice::Side))
        );
        side.resume();
        side.next(None);
        side.apply(started());
        assert_eq!((side.fork_of.as_deref(), &side.notice), (None, &None));
        assert_eq!(side.title(), Some("Why not the other?"));
        side.make_ordinary();
        assert_eq!((&side.side, side.notice), (&None, Some(Notice::Ordinary)));
    }

    #[test]
    fn queued_messages_go_out_one_per_turn_in_the_chosen_order() {
        let mut talk = Conversation::default();
        assert_eq!(talk.submit("a".into()).as_deref(), Some("a"));
        for text in ["b", "c", "d"] {
            assert_eq!(talk.submit(text.into()), None);
        }
        let ids: Vec<_> = talk.queue().iter().map(|queued| queued.id).collect();
        talk.send_sooner(ids[1]);
        talk.send_sooner(ids[1]);
        talk.remove(ids[2]);
        assert_eq!(talk.next(None), None);
        talk.apply(ended(None));
        assert_eq!(talk.next(Some(ids[1])), None, "it is being edited");
        talk.edit(ids[1], "C".into());
        assert_eq!(talk.next(None).as_deref(), Some("C"));
        assert_eq!(talk.next(None), None);
        talk.apply(ended(None));
        assert_eq!(talk.next(None).as_deref(), Some("b"));
    }

    #[test]
    fn the_queue_waits_after_an_interruption_or_error() {
        for stop in [true, false] {
            let mut talk = Conversation::default();
            talk.submit("a".into());
            talk.submit("b".into());
            talk.apply(started());
            if stop {
                talk.stopping();
                talk.apply(Event::Text("more".into()));
                assert_eq!(talk.turn(), Turn::Stopping);
            }
            talk.apply(ended((!stop).then_some("broken")));
            assert!(talk.is_paused());
            assert_eq!(talk.next(None), None);
            talk.resume();
            assert_eq!(talk.next(None).as_deref(), Some("b"));
        }
    }

    #[test]
    fn a_message_that_was_never_read_is_kept() {
        let mut talk = Conversation::default();
        talk.submit("a".into());
        talk.apply(Event::Exited(Some("not found".into())));
        assert_eq!(talk.items(), [Item::Error("not found".into())]);
        assert_eq!(talk.queue()[0].text, "a");
        assert!(talk.is_paused());
    }

    #[test]
    fn a_message_is_also_kept_after_a_note_about_the_branch() {
        let mut talk = Conversation::default();
        talk.on_branch(Some("main"));
        talk.submit("Hello".into());
        talk.apply(ended(None));
        talk.on_branch(Some("feat"));
        let before = talk.items().to_vec();
        for _ in 0..2 {
            assert!(talk.submit("Go on".into()).is_some());
            assert_eq!(talk.items().len(), before.len() + 2);
            let changed = talk.apply(Event::Exited(None));
            assert_eq!(changed, before.len());
            assert_eq!(talk.queue()[0].text, "Go on");
            assert_eq!(talk.items()[..before.len()], before);
            assert_eq!(talk.items().len(), before.len() + 1);
            talk.remove(talk.queue()[0].id);
            talk.items.pop();
        }
    }

    #[test]
    fn a_saved_conversation_does_not_look_busy() {
        let mut talk = Conversation::default();
        talk.submit("a".into());
        talk.submit("b".into());
        talk.apply(started());
        let tool = Tool {
            id: "t".into(),
            name: "Bash".into(),
            summary: String::new(),
            path: None,
            sends: None,
            detail: String::new(),
            output: String::new(),
            state: ToolState::Running,
            explanation: None,
        };
        talk.apply(Event::Tool(tool));
        let saved = serde_json::to_string(&talk).unwrap();
        let mut talk = serde_json::from_str::<Conversation>(&saved)
            .unwrap()
            .restored();
        assert!(!talk.is_working() && talk.is_paused());
        assert!(matches!(&talk.items()[1], Item::Tool(t) if t.state == ToolState::Stopped));
        assert_eq!(talk.next(None), None);
        assert_eq!(talk.session.as_deref(), Some("s"));
    }

    fn letter(text: &str) -> Letter {
        let from = Sender {
            address: "main".into(),
            name: "Main".into(),
            ..Sender::default()
        };
        Letter {
            from,
            text: text.into(),
        }
    }

    #[test]
    fn agents_reach_each_other_until_the_reader_is_needed() {
        let mut talk = Conversation::default();
        let sent = talk.receive(letter("Fix it"), 1, 2);
        assert_eq!(sent, Received::Now(letter("Fix it").sealed()));
        assert_eq!(talk.items(), [Item::From(letter("Fix it"))]);
        assert_eq!(talk.receive(letter("Also that"), 2, 2), Received::Later);
        talk.apply(ended(None));
        assert_eq!(talk.next(None), Some(letter("Also that").sealed()));
        assert_eq!(talk.alone(), 2);
        // The next one would be a turn too many without the reader.
        assert_eq!(talk.receive(letter("And"), 3, 2), Received::Held);
        talk.apply(ended(None));
        assert_eq!(talk.next(None), None);
        assert!(talk.is_paused());
        talk.resume();
        assert!(talk.next(None).is_some());
        assert_eq!(talk.alone(), 0);

        // One that the reader stopped is not started again by others.
        talk.stopping();
        talk.apply(ended(None));
        assert_eq!(talk.receive(letter("Go on"), 1, 2), Received::Held);
        // What the reader says goes first.
        assert_eq!(talk.submit("Wait".into()), Some("Wait".into()));
        // An unread message is not lost.
        let mut talk = Conversation::default();
        talk.receive(letter("Fix it"), 1, 2);
        talk.apply(Event::Exited(None));
        assert_eq!(talk.queue()[0].from, Some(letter("").from));
    }

    #[test]
    fn the_end_of_a_task_is_reported_once() {
        let task = || {
            let mut talk = Conversation {
                reports_to: Some("main".into()),
                ..Conversation::default()
            };
            talk.receive(letter("Fix it"), 1, 20);
            talk
        };
        let mut talk = task();
        talk.apply(Event::TextDone("Fixed.".into()));
        talk.apply(ended(None));
        assert_eq!(talk.take_report(), Some(("main".into(), "Fixed.".into())));
        talk.submit("Thanks".into());
        talk.apply(ended(None));
        assert_eq!(talk.take_report(), None);

        // It is not done while a subagent works in the background.
        let mut talk = task();
        let mut helper = Helper::new("look".into());
        helper.background = true;
        talk.helpers.push(helper);
        talk.apply(Event::TextDone("I wait.".into()));
        talk.apply(ended(None));
        assert_eq!(talk.take_report(), None);
        assert!(!talk.is_working());
        talk.helpers[0].end(ToolState::Done);
        // It goes on by itself, and others have to wait for that.
        talk.apply(started());
        assert!(talk.is_working());
        talk.apply(Event::Text("Fix".into()));
        assert_eq!(talk.receive(letter("Hm"), 1, 20), Received::Later);
        talk.apply(Event::TextDone("Fixed.".into()));
        talk.apply(ended(None));
        assert_eq!(talk.take_report(), Some(("main".into(), "Fixed.".into())));
        assert_eq!(talk.items().len(), 3);

        let mut talk = task();
        talk.apply(ended(Some("no network")));
        assert!(talk.take_report().unwrap().1.ends_with("no network"));

        // A question is not the end, nor is a message that did not arrive.
        let tell = |talk: &mut Conversation, done, failed, error| {
            talk.apply(Event::Tool(Tool {
                id: "a".into(),
                name: "mcp__verso__message_agent".into(),
                summary: String::new(),
                path: None,
                sends: Some(Sends {
                    to: Some("main".into()),
                    starts: false,
                    done,
                    text: "Well".into(),
                }),
                detail: String::new(),
                output: String::new(),
                state: ToolState::Running,
                explanation: None,
            }));
            talk.apply(Event::ToolDone {
                id: "a".into(),
                failed,
                output: String::new(),
            });
            talk.apply(ended(error));
            talk.take_report().is_some()
        };
        let mut talk = task();
        assert!(!tell(&mut talk, false, false, None));
        talk.receive(letter("Yes"), 1, 20);
        talk.apply(ended(None));
        assert!(talk.take_report().is_some());
        assert!(!tell(&mut task(), true, false, None));
        assert!(!tell(&mut task(), true, false, Some("no network")));
        assert!(tell(&mut task(), true, true, None));
        assert!(tell(&mut task(), false, false, Some("no network")));
    }

    #[test]
    fn items_keep_their_times() {
        let times = |talk: &Conversation| -> Vec<_> {
            (0..talk.items.len())
                .map(|index| talk.time(index))
                .collect()
        };
        let step = |id: &str, state| {
            Item::Tool(Tool {
                id: id.into(),
                state,
                ..Tool::default()
            })
        };
        let mut talk = Conversation::default();
        for (time, item) in [
            (Some(10), Item::User("Go".into())),
            (Some(20), step("a", ToolState::Running)),
            (None, step("b", ToolState::Done)),
            (Some(40), Item::Agent("Done".into())),
        ] {
            talk.recall_at(time);
            talk.recall(item);
        }
        assert_eq!(times(&talk), [Some(10), Some(20), None, Some(40)]);

        // The step that still runs is left out of a copy, and a note is added.
        talk.session = Some("s".into());
        let copy = times(&talk.forked().unwrap());
        assert_eq!(copy[..3], [Some(10), None, Some(40)]);
        assert!(copy[3] > Some(40));

        let saved = serde_json::to_value(&talk).unwrap();
        let read: Conversation = serde_json::from_value(saved.clone()).unwrap();
        assert_eq!(times(&read), times(&talk));

        // The note in the place of the beginning has none.
        talk.shorten(2);
        assert_eq!(times(&talk), [None, None, Some(40)]);

        // Saved by an earlier Verso.
        let mut old = saved;
        old.as_object_mut().unwrap().remove("times");
        let old: Conversation = serde_json::from_value(old).unwrap();
        let mut old = old.restored();
        assert_eq!(times(&old), [None; 4]);
        let before = now();
        old.submit("More".into());
        assert!(times(&old)[4] >= Some(before));
        assert_eq!(times(&old)[..4], [None; 4]);
    }
}
