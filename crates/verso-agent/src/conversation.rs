use crate::{Ask, Event, Picks};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Item {
    User(String),
    /// Markdown.
    Agent(String),
    Tool(Tool),
    Note(String),
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tool {
    pub id: String,
    pub name: String,
    pub summary: String,
    /// The file it is about.
    pub path: Option<PathBuf>,
    pub detail: String,
    pub output: String,
    pub state: ToolState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolState {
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

/// What has been said, and what is still to be sent.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Conversation {
    items: Vec<Item>,
    queue: Vec<Queued>,
    last_id: u64,
    /// After an interruption or error the queue waits for the reader.
    paused: bool,
    /// Text that has not been sent.
    pub draft: String,
    pub session: Option<String>,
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

impl Conversation {
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    pub fn queue(&self) -> &[Queued] {
        &self.queue
    }

    pub fn is_paused(&self) -> bool {
        self.paused && !self.queue.is_empty()
    }

    pub fn turn(&self) -> Turn {
        self.turn
    }

    pub fn is_working(&self) -> bool {
        self.turn != Turn::Idle
    }

    /// The question to answer first.
    pub fn ask(&self) -> Option<&Ask> {
        self.asks.first()
    }

    /// Takes a message from the reader, and returns it if it can be sent now.
    pub fn submit(&mut self, text: String) -> Option<String> {
        if self.is_working() {
            self.last_id += 1;
            let id = self.last_id;
            self.queue.push(Queued { id, text });
            return None;
        }
        self.paused = false;
        Some(self.begin(text))
    }

    /// Takes the next queued message, if it is time to send it. A message
    /// being edited holds the queue.
    pub fn next(&mut self, edited: Option<u64>) -> Option<String> {
        let first = self.queue.first()?;
        if self.is_working() || self.paused || edited == Some(first.id) {
            return None;
        }
        let text = self.queue.remove(0).text;
        Some(self.begin(text))
    }

    fn begin(&mut self, text: String) -> String {
        self.turn_start = self.items.len();
        self.items.push(Item::User(text.clone()));
        self.turn = Turn::Sent;
        text
    }

    /// Lets the queue go on after an interruption or error.
    pub fn resume(&mut self) {
        self.paused = false;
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
                self.model = model;
                self.mode = mode;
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
                self.items.push(Item::Agent(text));
                self.writing = true;
            }
            Event::TextDone(text) => {
                let writing = std::mem::take(&mut self.writing);
                if let (true, Some(Item::Agent(last))) = (writing, self.items.last_mut()) {
                    *last = text;
                    return unchanged - 1;
                }
                self.items.push(Item::Agent(text));
            }
            Event::Tool(tool) => {
                self.turn = working(self.turn, Turn::Working);
                self.writing = false;
                self.items.push(Item::Tool(tool));
            }
            Event::ToolDone { id, failed, output } => {
                let find = |item: &Item| matches!(item, Item::Tool(tool) if tool.id == id);
                let index = self.items.iter().rposition(find);
                if let Some(index) = index
                    && let Item::Tool(tool) = &mut self.items[index]
                {
                    tool.output = output;
                    tool.state = match failed {
                        true => ToolState::Failed,
                        false => ToolState::Done,
                    };
                    return index;
                }
            }
            Event::Ask(ask) => self.asks.push(ask),
            Event::Withdrawn(id) => self.asks.retain(|ask| ask.id != id),
            Event::Context(used) => self.context = Some(used),
            Event::Note(note) => {
                self.writing = false;
                self.items.push(Item::Note(note));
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
                let answered = |item: &Item| !matches!(item, Item::User(_));
                if error.is_none()
                    && !result.is_empty()
                    && !self.items[start..].iter().any(answered)
                {
                    // Commands such as /help answer only here.
                    self.items.push(Item::Agent(result));
                }
                return self.end(error);
            }
            Event::Exited(error) => {
                if !self.is_working() {
                    return unchanged;
                }
                let undelivered = self.turn == Turn::Sent;
                let error = error.unwrap_or_else(|| "The agent ended unexpectedly.".into());
                if undelivered
                    && let Some(Item::User(text)) = self.items.get(self.turn_start).cloned()
                {
                    // The message was never read, so it is not lost.
                    self.items.truncate(self.turn_start);
                    self.last_id += 1;
                    let id = self.last_id;
                    self.queue.insert(0, Queued { id, text });
                }
                return self.end(Some(error));
            }
        }
        unchanged
    }

    fn end(&mut self, error: Option<String>) -> usize {
        let stopped = self.turn == Turn::Stopping;
        self.turn = Turn::Idle;
        self.writing = false;
        self.asks.clear();
        self.paused = stopped || error.is_some();
        let start = self.turn_start.min(self.items.len());
        for item in &mut self.items[start..] {
            if let Item::Tool(tool) = item
                && tool.state == ToolState::Running
            {
                tool.state = ToolState::Stopped;
            }
        }
        if stopped {
            self.items.push(Item::Note("Stopped".into()));
        } else if let Some(error) = error {
            self.items.push(Item::Error(error));
        }
        start
    }

    /// Adds something that was said before this program took part.
    pub(crate) fn recall(&mut self, text: String) {
        self.writing = false;
        self.items.push(Item::User(text));
    }

    /// Leaves out the beginning if there are more items than this.
    pub(crate) fn shorten(&mut self, limit: usize) {
        if self.items.len() > limit {
            let note = "The beginning of this long chat is not shown.";
            self.items.drain(..self.items.len() - limit);
            self.items.insert(0, Item::Note(note.into()));
        }
    }

    /// A new conversation that uses the same model and permissions.
    pub fn with_same_choices(&self) -> Self {
        Self {
            picks: self.picks.clone(),
            model: self.model.clone(),
            effort: self.effort.clone(),
            mode: self.mode.clone(),
            ..Self::default()
        }
    }

    /// What it is about: its title, or else how it began.
    pub fn title(&self) -> Option<&str> {
        let began = || {
            self.items.iter().find_map(|item| match item {
                Item::User(text) => text.trim().lines().next(),
                _ => None,
            })
        };
        self.title.as_deref().or_else(began)
    }

    /// Prepares a conversation that was saved while a turn was running.
    pub fn restored(mut self) -> Self {
        let unfinished =
            |item: &Item| matches!(item, Item::Tool(tool) if tool.state == ToolState::Running);
        if self.items.iter().any(unfinished) {
            self.turn_start = 0;
            self.end(None);
        }
        self.paused = true;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            detail: String::new(),
            output: String::new(),
            state: ToolState::Running,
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
}
