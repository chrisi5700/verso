//! How Codex talks: requests and notifications of its `app-server`.
//!
//! `codex app-server generate-ts` writes down all of them for the installed
//! version. They change, so they are read leniently.
//!
//! Its tools get the names that those of Claude Code have where they do the
//! same, so that the rest of Verso need not tell them apart.

use crate::claude::{cut, detail, label, notice_text, relative, summary, text};
use crate::read_only;
use crate::session::Progress;
use crate::{
    Ask, Call, Event, Image, Mode, Model, Notice, Offer, Pick, Picks, Question, Reply, Skill, Tool,
    ToolState, Wish, letters,
};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const ASKS: &str = "default";
/// What side chats do. Others only have it from the settings of Codex, and only
/// then is it offered.
pub const READS: &str = "readOnly";
const PLANS: &str = "plan";
const AUTOMATIC: &str = "auto";
const UNCHECKED: &str = "bypassPermissions";
/// They have the names that Claude Code uses, so that one agent can start the
/// other with the same permissions. Codex keeps them with a sandbox.
const MODES: [Mode; 7] = [
    Mode {
        id: READS,
        name: "Read only",
        about: "Changes nothing, and asks before anything else than reading",
        unchecked: false,
    },
    Mode {
        id: ASKS,
        name: "Ask first",
        about: "Asks before it changes files or runs commands that do more than read",
        unchecked: false,
    },
    Mode {
        id: "acceptEdits",
        name: "Edit freely",
        about: "Works in this folder without asking, and asks before anything else",
        unchecked: false,
    },
    Mode {
        id: PLANS,
        name: "Plan only",
        about: "Reads and makes a plan, and changes nothing until you agree",
        unchecked: false,
    },
    Mode {
        id: AUTOMATIC,
        name: "Automatic",
        about: "Works in this folder, and a model judges the rest instead of asking you",
        unchecked: false,
    },
    Mode {
        id: "dontAsk",
        name: "Never ask",
        about: "Works in this folder, and does without anything else",
        unchecked: false,
    },
    Mode {
        id: UNCHECKED,
        name: "Allow everything",
        about: "Does anything without asking. Only for a machine you can lose",
        unchecked: true,
    },
];

/// Named like the tool that asks for the same in Claude Code.
const PLAN_TOOL: &str = "ExitPlanMode";
const SHELL: &str = if cfg!(windows) { "PowerShell" } else { "Bash" };

/// What a request was about, to know what its answer means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Asked {
    Hello,
    Account,
    Hooks,
    Models,
    Skills,
    Open,
    /// A message, or something else that begins a turn.
    Turn,
    Setting,
    Other,
}

struct Waiting {
    text: String,
    images: Vec<Image>,
    notice: Option<Notice>,
}

/// What follows from a message.
#[derive(Default)]
pub struct Outcome {
    pub answers: Vec<Value>,
    pub events: Vec<Event>,
    pub progress: Vec<Progress>,
    /// Why there is no point in going on.
    pub fatal: Option<String>,
}

pub struct Start {
    pub root: PathBuf,
    pub resume: Option<String>,
    pub fork: bool,
    pub read_only: bool,
    pub picks: Picks,
    /// What Codex runs before a command, to hold it back.
    pub hook: Option<String>,
    /// Whether the user started it so that nothing has to be checked.
    pub unchecked: bool,
}

/// One conversation with a running app-server.
pub struct Talk {
    start: Start,
    last: u64,
    asked: HashMap<u64, Asked>,
    thread: Option<String>,
    turn: Option<String>,
    /// The turn is to be ended as soon as it has a name.
    stop: bool,
    /// Messages for a conversation that is not open yet.
    waiting: Vec<Waiting>,
    model: String,
    effort: String,
    mode: String,
    /// What is allowed. The modes do not cover all that Codex can be set to, so
    /// this only changes when a mode is chosen.
    allowed: Value,
    /// The folders and network that the user has set for writing in general.
    workspace: Option<Value>,
    /// The mode to go back to when a plan is agreed on, and what it allows.
    before_plan: Option<(String, Value)>,
    /// Something was chosen while the conversation was being opened.
    changed: bool,
    offer: Option<Offer>,
    skills: Vec<Skill>,
    /// The files of the skills by their name.
    skill_files: HashMap<String, String>,
    offered: bool,
    window: Option<u64>,
    /// The steps that started the subagents, by their conversations, and what
    /// these said last.
    helpers: HashMap<String, (String, String)>,
    /// Steps that were reported, with what there is to check about them.
    steps: HashMap<String, Tool>,
    /// Commands that have not ended, by their conversations. Codex may go on
    /// and even end its turn before they do.
    running: HashMap<String, String>,
    /// The plan that was made in this turn.
    plan: Option<String>,
    /// The end of a turn, until the reader has decided about its plan.
    held: Option<Event>,
    /// The original is open elsewhere, so this is a copy.
    copied: bool,
    /// The name of Verso's own hook, and what says that it is just that.
    trusted: Option<(String, String)>,
}

pub fn arguments(hook: Option<&str>) -> Vec<String> {
    let mut arguments = vec!["app-server".to_owned()];
    if let Some(hook) = hook {
        // Strings in JSON are strings in TOML. The time is in seconds.
        let command = json!(hook);
        arguments.push("-c".into());
        arguments.push(format!(
            "hooks.PreToolUse=[{{matcher=\"^Bash$\",hooks=[{{type=\"command\",\
             command={command},timeout=604800}}]}}]"
        ));
    }
    arguments
}

/// What asks for nothing but to be known by name.
pub fn hello(id: u64) -> Value {
    json!({ "id": id, "method": "initialize", "params": {
        "clientInfo": {
            "name": "verso", "title": "Verso", "version": env!("CARGO_PKG_VERSION"),
        },
        // Needed for tools that the client brings along.
        "capabilities": { "experimentalApi": true, "requestAttestation": false },
    }})
}

pub fn ready() -> Value {
    json!({ "method": "initialized" })
}

/// How a mode is expressed: when to ask, the sandbox, and who is asked.
fn permissions(mode: &str) -> (&'static str, &'static str, &'static str) {
    match mode {
        ASKS => ("untrusted", "workspace-write", "user"),
        "acceptEdits" => ("on-request", "workspace-write", "user"),
        AUTOMATIC => ("on-request", "workspace-write", "auto_review"),
        "dontAsk" => ("never", "workspace-write", "user"),
        UNCHECKED => ("never", "danger-full-access", "user"),
        _ => ("on-request", "read-only", "user"),
    }
}

fn policy(sandbox: &str) -> Value {
    match sandbox {
        "workspace-write" => json!({
            "type": "workspaceWrite", "writableRoots": [], "networkAccess": false,
            "excludeTmpdirEnvVar": false, "excludeSlashTmp": false,
        }),
        "danger-full-access" => json!({ "type": "dangerFullAccess" }),
        _ => json!({ "type": "readOnly", "networkAccess": false }),
    }
}

/// The mode that comes closest to what is in force.
fn mode_of(settings: &Value, sandbox: &Value) -> &'static str {
    if settings["collaborationMode"]["mode"] == PLANS {
        return PLANS;
    }
    match sandbox["type"].as_str().unwrap_or_default() {
        // This comes first, so that nobody is taken to be allowed more.
        "readOnly" => READS,
        "dangerFullAccess" if settings["approvalPolicy"] == "never" => UNCHECKED,
        _ if settings["approvalPolicy"] == "never" => "dontAsk",
        _ if settings["approvalPolicy"] == "untrusted" => ASKS,
        _ if settings["approvalsReviewer"] == "user" => "acceptEdits",
        _ => AUTOMATIC,
    }
}

/// The settings that say what is allowed, as they are changed.
fn allowed(settings: &Value, sandbox: &Value) -> Value {
    json!({
        "approvalPolicy": settings["approvalPolicy"],
        "approvalsReviewer": settings["approvalsReviewer"],
        "sandboxPolicy": sandbox,
    })
}

/// The tools of Verso in the form that Codex knows.
fn own_tools() -> Value {
    // The rules do not fit in what may be said about all of them.
    let rules = letters::INSTRUCTIONS.find("- Messages from others");
    let (about, rules) = letters::INSTRUCTIONS.split_at(rules.unwrap_or(0));
    let tools = letters::tools();
    let tools = tools.as_array().into_iter().flatten().map(|tool| {
        let mut description = text(&tool["description"]);
        if tool["name"] == letters::MESSAGE {
            description = format!("{description}\n\n{rules}");
        }
        json!({
            "type": "function", "name": tool["name"], "description": description,
            "inputSchema": tool["inputSchema"],
        })
    });
    json!([{
        "type": "namespace", "name": letters::SERVER, "description": about.trim(),
        "tools": tools.collect::<Vec<_>>(),
    }])
}

fn written(text: &str) -> Value {
    json!({ "type": "text", "text": text, "text_elements": [] })
}

/// A message with its pictures and what else there is to tell.
fn input(message: &Waiting) -> Vec<Value> {
    let mut input = vec![written(&message.text)];
    for image in &message.images {
        // Without its name it would be taken for the first, second and so on.
        input.push(written(&label(image.number)));
        input.push(json!({ "type": "localImage", "path": image.file }));
    }
    let notice = message.notice.as_ref();
    input.extend(notice.map(|notice| written(&notice_text(notice))));
    input
}

impl Talk {
    pub fn new(start: Start) -> Self {
        Self {
            last: 0,
            asked: HashMap::new(),
            thread: None,
            turn: None,
            stop: false,
            waiting: Vec::new(),
            model: String::new(),
            effort: String::new(),
            mode: String::new(),
            allowed: Value::Null,
            workspace: None,
            before_plan: None,
            changed: false,
            offer: None,
            skills: Vec::new(),
            skill_files: HashMap::new(),
            offered: false,
            window: None,
            helpers: HashMap::new(),
            steps: HashMap::new(),
            running: HashMap::new(),
            plan: None,
            held: None,
            copied: false,
            trusted: None,
            start,
        }
    }

    fn number(&mut self, asked: Asked) -> u64 {
        self.last += 1;
        self.asked.insert(self.last, asked);
        self.last
    }

    fn request(&mut self, asked: Asked, method: &str, params: Value) -> Value {
        json!({ "id": self.number(asked), "method": method, "params": params })
    }

    pub fn hello(&mut self) -> Value {
        hello(self.number(Asked::Hello))
    }

    fn ask_for_skills(&mut self) -> Value {
        let params = json!({ "cwds": [self.start.root] });
        self.request(Asked::Skills, "skills/list", params)
    }

    /// Opens the conversation.
    fn open(&mut self) -> Value {
        let mut config = Map::new();
        if let Some((key, hash)) = &self.trusted {
            // Only for this conversation, and nothing about other hooks.
            config.insert(
                "hooks.state".into(),
                json!({ key: { "trusted_hash": hash } }),
            );
        }
        let picks = &self.start.picks;
        if let Some(effort) = &picks.effort {
            config.insert("model_reasoning_effort".into(), json!(effort));
        }
        let mut params = json!({ "cwd": self.start.root, "config": config });
        if let Some(model) = &picks.model {
            params["model"] = json!(model);
        }
        let mode = match self.start.read_only {
            true => Some(READS),
            false => picks.mode.as_deref(),
        };
        if let Some(mode) = mode {
            let (policy, sandbox, reviewer) = permissions(mode);
            params["approvalPolicy"] = json!(policy);
            params["sandbox"] = json!(sandbox);
            params["approvalsReviewer"] = json!(reviewer);
        }
        let method = match &self.start.resume {
            Some(thread) => {
                params["threadId"] = json!(thread);
                params["excludeTurns"] = json!(true);
                match self.start.fork || self.copied {
                    true => "thread/fork",
                    false => "thread/resume",
                }
            }
            None => {
                params["dynamicTools"] = own_tools();
                "thread/start"
            }
        };
        self.request(Asked::Open, method, params)
    }

    fn opened(&mut self, answer: &Value) -> Outcome {
        self.thread = answer["thread"]["id"].as_str().map(String::from);
        self.model = text(&answer["model"]);
        self.effort = text(&answer["reasoningEffort"]);
        self.note_mode(answer, &answer["sandbox"]);
        let mut outcome = Outcome::default();
        if !self.start.read_only && self.start.picks.mode.as_deref() == Some(PLANS) {
            // This cannot be said when opening it.
            self.changed = true;
        }
        if std::mem::take(&mut self.changed) {
            let picks = &self.start.picks;
            if let Some(model) = &picks.model {
                self.model.clone_from(model);
            }
            if let Some(effort) = &picks.effort {
                self.effort.clone_from(effort);
            }
            let mode = picks.mode.clone().filter(|_| !self.start.read_only);
            outcome.answers.push(match mode {
                Some(mode) => self.set_mode(mode),
                None => self.settings(false),
            });
        }
        outcome.events.push(self.using());
        outcome.events.extend(self.offer());
        for message in std::mem::take(&mut self.waiting) {
            outcome.answers.push(self.begin(message));
        }
        outcome
    }

    fn note_mode(&mut self, settings: &Value, sandbox: &Value) {
        self.mode = mode_of(settings, sandbox).into();
        self.allowed = allowed(settings, sandbox);
        if sandbox["type"] == "workspaceWrite" {
            self.workspace = Some(sandbox.clone());
        }
    }

    fn set_mode(&mut self, mode: String) -> Value {
        let (approval, sandbox, reviewer) = permissions(&mode);
        let sandbox = match &self.workspace {
            Some(own) if sandbox == "workspace-write" => own.clone(),
            _ => policy(sandbox),
        };
        self.allowed = json!({
            "approvalPolicy": approval, "approvalsReviewer": reviewer, "sandboxPolicy": sandbox,
        });
        self.mode = mode;
        self.settings(true)
    }

    fn using(&self) -> Event {
        Event::Using {
            model: Some(self.model.clone()),
            effort: Some(self.effort.clone()),
            mode: Some(self.mode.clone()),
        }
    }

    /// What there is to choose from, once all of it is known.
    fn offer(&mut self) -> Option<Event> {
        self.thread.as_ref()?;
        let mut offer = self.offer.clone().filter(|_| !self.offered)?;
        self.offered = true;
        let unchecked = self.start.unchecked || self.mode == UNCHECKED;
        let reads = self.mode == READS;
        let known = |mode: &Mode| (unchecked || !mode.unchecked) && (reads || mode.id != READS);
        offer.modes.retain(known);
        Some(Event::Offer(offer))
    }

    /// Sets the model and effort, as one can change the other, and what is
    /// allowed only if that was chosen.
    fn settings(&mut self, permissions: bool) -> Value {
        let effort = Some(&self.effort).filter(|effort| !effort.is_empty());
        let plans = match self.mode == PLANS {
            true => PLANS,
            false => "default",
        };
        let mut params = json!({
            "threadId": self.thread, "model": self.model, "effort": effort,
            "collaborationMode": { "mode": plans, "settings": {
                "model": self.model, "reasoning_effort": effort, "developer_instructions": null,
            }},
        });
        if permissions && let Some(allowed) = self.allowed.as_object() {
            for (name, value) in allowed {
                params[name] = value.clone();
            }
        }
        self.request(Asked::Setting, "thread/settings/update", params)
    }

    pub fn pick(&mut self, pick: Pick, value: &str) -> Vec<Value> {
        let picks = &mut self.start.picks;
        let picked = Some(value.to_owned());
        match pick {
            Pick::Model => {
                picks.model = picked;
                let models = self.offer.iter().flat_map(|offer| &offer.models);
                let mut models = models.filter(|model| model.id == value);
                let known = models.next().map(|model| &model.efforts);
                if known.is_some_and(|efforts| !efforts.contains(&self.effort)) {
                    // Left to the model.
                    self.effort.clear();
                    picks.effort = None;
                }
                value.clone_into(&mut self.model);
            }
            Pick::Effort => {
                picks.effort = picked;
                value.clone_into(&mut self.effort);
            }
            Pick::Mode => {
                picks.mode = picked;
                // A side chat only reads, whatever is chosen.
                if self.thread.is_some() && !self.start.read_only {
                    if value == PLANS && self.mode != PLANS {
                        self.before_plan = Some((self.mode.clone(), self.allowed.clone()));
                    }
                    return vec![self.set_mode(value.to_owned())];
                }
            }
        }
        if self.thread.is_none() {
            self.changed = true;
            return Vec::new();
        }
        vec![self.settings(false)]
    }

    /// Ends being read-only.
    pub fn allow_changes(&mut self) -> Vec<Value> {
        self.start.read_only = false;
        let mode = self.start.picks.mode.take();
        let mode = mode.filter(|mode| mode != READS);
        let mode = mode.unwrap_or_else(|| ASKS.into());
        self.start.picks.mode = Some(mode.clone());
        if self.thread.is_none() {
            self.changed = true;
            return Vec::new();
        }
        vec![self.set_mode(mode)]
    }

    pub fn send(&mut self, text: String, images: Vec<Image>, notice: Option<Notice>) -> Vec<Value> {
        self.stop = false;
        let message = Waiting {
            text,
            images,
            notice,
        };
        if self.thread.is_none() {
            self.waiting.push(message);
            return Vec::new();
        }
        vec![self.begin(message)]
    }

    fn begin(&mut self, message: Waiting) -> Value {
        let thread = json!(self.thread);
        let words = message.text.trim();
        let name = words.strip_prefix('/').map(|rest| {
            let (name, rest) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            (name, rest.trim())
        });
        match name {
            Some(("compact", "")) => {
                let params = json!({ "threadId": thread });
                self.request(Asked::Turn, "thread/compact/start", params)
            }
            Some(("review", about)) => {
                let target = match about.is_empty() {
                    true => json!({ "type": "uncommittedChanges" }),
                    false => json!({ "type": "custom", "instructions": about }),
                };
                let params = json!({ "threadId": thread, "target": target, "delivery": "inline" });
                self.request(Asked::Turn, "review/start", params)
            }
            _ => {
                let mut input = input(&message);
                if let Some((name, rest)) = name
                    && let Some(path) = self.skill_files.get(name)
                {
                    // This is how Codex writes them.
                    input[0] = written(format!("${name} {rest}").trim_end());
                    input.push(json!({ "type": "skill", "name": name, "path": path }));
                }
                let params = json!({ "threadId": thread, "input": input });
                self.request(Asked::Turn, "turn/start", params)
            }
        }
    }

    pub fn interrupt(&mut self) -> Outcome {
        let mut outcome = Outcome::default();
        if let Some(end) = self.held.take() {
            outcome.events.push(end);
            return outcome;
        }
        match &self.turn {
            Some(turn) => {
                let params = json!({ "threadId": self.thread, "turnId": turn });
                let stop = self.request(Asked::Other, "turn/interrupt", params);
                outcome.answers.push(stop);
            }
            None if !self.waiting.is_empty() => {
                self.waiting.clear();
                outcome.events.push(self.ended(None));
            }
            None => self.stop = true,
        }
        outcome
    }

    fn ended(&self, error: Option<String>) -> Event {
        Event::Ended {
            error,
            result: String::new(),
            cost: None,
            window: self.window,
        }
    }

    /// Passes on what the reader decided.
    pub fn reply(&mut self, ask: &Ask, reply: &Reply) -> Outcome {
        let mut outcome = Outcome::default();
        let allows = matches!(reply, Reply::Allow | Reply::AllowAlways);
        if ask.tool == PLAN_TOOL {
            let end = self.held.take();
            outcome.events.push(Event::ToolDone {
                id: ask.step.clone(),
                failed: !allows,
                output: String::new(),
            });
            if !allows {
                outcome.events.extend(end);
                return outcome;
            }
            let settings = match self.before_plan.take() {
                Some((mode, allowed)) => {
                    (self.mode, self.allowed) = (mode, allowed);
                    self.settings(true)
                }
                None => self.set_mode(ASKS.into()),
            };
            self.start.picks.mode = Some(self.mode.clone());
            outcome.events.push(self.using());
            outcome.answers.push(settings);
            let go = Waiting {
                text: "Go ahead with this plan.".into(),
                images: Vec::new(),
                notice: None,
            };
            outcome.answers.push(self.begin(go));
        } else if letters::starts(&ask.tool) {
            let request = &ask.input["request"];
            match letters::wish(START_TOOL, &ask.input["arguments"]) {
                Ok(wish) if allows => outcome.events.push(call(wish, request)),
                _ => outcome
                    .answers
                    .push(told(request, Err("The user declined this."))),
            }
        } else {
            outcome.answers.push(decision(ask, reply));
        }
        outcome
    }

    pub fn read(&mut self, message: &Value) -> Outcome {
        let mut outcome = match (&message["method"], &message["id"]) {
            (Value::String(method), Value::Null) => self.notified(method, &message["params"]),
            (Value::String(method), id) => self.requested(method, id, &message["params"]),
            (_, id) => self.answered(id, message),
        };
        for event in &outcome.events {
            match event {
                Event::Ended { .. } => outcome.progress.push(Progress::Idle),
                Event::Ask(ask) if !ask.step.is_empty() => {
                    outcome.progress.push(Progress::Asks(ask.step.clone()));
                }
                _ => {}
            }
        }
        outcome
    }

    fn answered(&mut self, id: &Value, message: &Value) -> Outcome {
        let mut outcome = Outcome::default();
        let asked = id.as_u64().and_then(|id| self.asked.remove(&id));
        let error = message["error"]["message"].as_str();
        let result = &message["result"];
        match (asked, error) {
            (Some(Asked::Hello), Some(error)) => outcome.fatal = Some(error.into()),
            (Some(Asked::Hello), None) => {
                outcome.answers.push(ready());
                let account = self.request(Asked::Account, "account/read", json!({}));
                let models = self.request(Asked::Models, "model/list", json!({}));
                let skills = self.ask_for_skills();
                let next = match self.start.hook.is_some() {
                    true => {
                        let params = json!({ "cwds": [self.start.root] });
                        self.request(Asked::Hooks, "hooks/list", params)
                    }
                    false => self.open(),
                };
                outcome.answers.extend([account, models, skills, next]);
            }
            (Some(Asked::Account), None)
                if result["account"].is_null() && result["requiresOpenaiAuth"] == true =>
            {
                outcome.fatal = Some(
                    "Codex is not signed in. Run \"codex login\" in a terminal, then try again."
                        .into(),
                );
            }
            (Some(Asked::Hooks), _) => {
                self.trusted = self.own_hook(result);
                outcome.answers.push(self.open());
            }
            (Some(Asked::Models), None) => {
                self.offer = Some(self.offer_of(result));
                outcome.events.extend(self.offer());
            }
            (Some(Asked::Skills), None) => {
                let skills = self.note_skills(result);
                // They can be known before the models are.
                self.skills.clone_from(&skills);
                if let Some(offer) = &mut self.offer {
                    offer.skills.clone_from(&skills);
                }
                outcome.events.push(Event::Skills(skills));
            }
            (Some(Asked::Open), None) => return self.opened(result),
            (Some(Asked::Open), Some(error)) => {
                if error.contains("active writer") && !self.copied && self.start.resume.is_some() {
                    // Two programs cannot write to one conversation.
                    self.copied = true;
                    outcome.answers.push(self.open());
                    return outcome;
                }
                outcome.fatal = Some(match error.contains("no rollout found") {
                    true => format!("No conversation found: {error}"),
                    false => error.into(),
                });
            }
            (Some(Asked::Turn), Some(error)) => {
                outcome.events.push(self.ended(Some(error.into())));
            }
            (Some(Asked::Setting), Some(error)) => {
                let note = format!("This could not be changed: {error}");
                outcome.events.push(Event::Note(note));
            }
            _ => {}
        }
        outcome
    }

    /// Finds the hook that Verso itself passed along, to vouch for just that.
    fn own_hook(&self, result: &Value) -> Option<(String, String)> {
        let own = self.start.hook.as_deref()?;
        let places = result["data"].as_array()?.iter();
        let mut hooks = places.flat_map(|place| place["hooks"].as_array().into_iter().flatten());
        let hook = hooks.find(|hook| hook["source"] == "sessionFlags" && hook["command"] == own)?;
        Some((text(&hook["key"]), text(&hook["currentHash"])))
    }

    fn offer_of(&self, result: &Value) -> Offer {
        let models = result["data"].as_array().into_iter().flatten();
        let models = models.filter(|model| model["hidden"] != true).map(|model| {
            let efforts = model["supportedReasoningEfforts"].as_array();
            let efforts = efforts.into_iter().flatten();
            Model {
                id: text(&model["id"]),
                full_id: text(&model["model"]),
                name: text(&model["displayName"]),
                about: text(&model["description"]),
                older: model["upgrade"].is_string(),
                default: false,
                efforts: efforts
                    .map(|effort| text(&effort["reasoningEffort"]))
                    .collect(),
            }
        });
        Offer {
            models: models.collect(),
            modes: MODES.into(),
            skills: self.skills.clone(),
        }
    }

    fn note_skills(&mut self, result: &Value) -> Vec<Skill> {
        let places = result["data"].as_array().into_iter().flatten();
        let known = places.flat_map(|place| place["skills"].as_array().into_iter().flatten());
        let mut skills = Vec::new();
        self.skill_files.clear();
        for known in known.filter(|skill| skill["enabled"] != false) {
            let name = text(&known["name"]);
            let short = known["interface"]["shortDescription"].as_str();
            let short = short.or(known["shortDescription"].as_str());
            let about = short.map_or_else(|| text(&known["description"]), String::from);
            skills.push(skill(&name, &about, known["scope"] == "system"));
            self.skill_files.insert(name, text(&known["path"]));
        }
        skills.push(skill("compact", "Summarizes the chat to make room", true));
        skills.push(skill("review", "Reviews the uncommitted changes", true));
        skills.sort_by(|a, b| (a.builtin, &a.name).cmp(&(b.builtin, &b.name)));
        skills
    }

    fn is_own(&self, params: &Value) -> bool {
        self.thread.is_some() && params["threadId"].as_str() == self.thread.as_deref()
    }

    fn notified(&mut self, method: &str, params: &Value) -> Outcome {
        let mut outcome = Outcome::default();
        if method == "skills/changed" {
            outcome.answers.push(self.ask_for_skills());
            return outcome;
        }
        if method == "thread/tokenUsage/updated" {
            // This comes once every step has returned, so whatever still runs
            // does so in the background.
            let left = self.running.iter();
            let left = left.filter(|(_, thread)| params["threadId"] == **thread);
            let left = left.map(|(id, _)| Progress::GoesOn(id.clone()));
            outcome.progress.extend(left);
        }
        if !self.is_own(params) {
            self.follow_helper(method, params, &mut outcome);
            return outcome;
        }
        let events = &mut outcome.events;
        match method {
            "turn/started" => {
                self.turn = params["turn"]["id"].as_str().map(String::from);
                self.plan = None;
                events.push(Event::Started {
                    session: self.thread.clone().unwrap_or_default(),
                    model: self.model.clone(),
                    mode: self.mode.clone(),
                });
                if std::mem::take(&mut self.copied) {
                    let note = "This chat is still open in another program, so you go on with a \
                                copy of it. What is said there does not show up here.";
                    events.push(Event::Note(note.into()));
                }
                if std::mem::take(&mut self.stop) {
                    let stop = self.interrupt();
                    outcome.answers.extend(stop.answers);
                }
            }
            "turn/completed" => {
                self.turn = None;
                let mut left: Vec<_> = self.running.keys().cloned().collect();
                left.sort();
                self.steps.retain(|id, _| left.contains(id));
                for id in left {
                    outcome.progress.push(Progress::GoesOn(id.clone()));
                    events.push(Event::ToolDone {
                        id,
                        failed: false,
                        output: "This goes on in the background.".into(),
                    });
                }
                let turn = &params["turn"];
                let error = (turn["status"] == "failed").then(|| {
                    let error = turn["error"]["message"].as_str();
                    error.unwrap_or("The turn failed.").to_owned()
                });
                let end = self.ended(error);
                let done = turn["status"] == "completed" && self.mode == PLANS;
                match self.plan.take().filter(|_| done) {
                    Some(plan) => {
                        self.held = Some(end);
                        let id = format!("plan-{}", text(&turn["id"]));
                        // It stays in the chat like any other step.
                        events.push(Event::Tool(Tool {
                            id: id.clone(),
                            name: PLAN_TOOL.into(),
                            detail: plan.clone(),
                            ..Tool::default()
                        }));
                        events.push(Event::Ask(Ask {
                            id: id.clone(),
                            tool: PLAN_TOOL.into(),
                            detail: plan,
                            step: id,
                            ..Ask::default()
                        }));
                    }
                    None => events.push(end),
                }
            }
            "item/agentMessage/delta" => events.push(Event::Text(text(&params["delta"]))),
            "item/reasoning/summaryTextDelta" => events.push(Event::Thinking),
            "item/started" | "item/completed" => {
                let done = method == "item/completed";
                self.item(&params["item"], done, &mut outcome);
            }
            "thread/tokenUsage/updated" => {
                let usage = &params["tokenUsage"];
                self.window = usage["modelContextWindow"].as_u64().or(self.window);
                events.extend(usage["last"]["totalTokens"].as_u64().map(Event::Context));
            }
            "thread/settings/updated" => {
                let settings = &params["threadSettings"];
                self.model = text(&settings["model"]);
                self.effort = text(&settings["effort"]);
                self.note_mode(settings, &settings["sandboxPolicy"]);
                events.push(self.using());
            }
            "error" if params["willRetry"] == true => events.push(Event::Note(format!(
                "The provider did not answer ({}). Trying again.",
                text(&params["error"]["message"])
            ))),
            "model/rerouted" => events.push(Event::Note(format!(
                "This is answered by {} instead of {}.",
                text(&params["toModel"]),
                text(&params["fromModel"])
            ))),
            "item/autoApprovalReview/completed" if params["review"]["status"] == "denied" => {
                let why = text(&params["review"]["rationale"]);
                events.push(Event::Note(format!("A step was not allowed. {why}")));
            }
            "serverRequest/resolved" => {
                events.push(Event::Withdrawn(params["requestId"].to_string()));
            }
            _ => {}
        }
        outcome
    }

    /// Translates something the agent itself does.
    fn item(&mut self, item: &Value, done: bool, outcome: &mut Outcome) {
        match item["type"].as_str().unwrap_or_default() {
            "reasoning" if !done => outcome.events.push(Event::Thinking),
            "agentMessage" if done => outcome.events.push(Event::TextDone(text(&item["text"]))),
            "plan" if done => self.plan = Some(text(&item["text"])),
            "contextCompaction" if done => outcome.events.push(Event::Note(
                "Earlier messages were summarized to make room.".into(),
            )),
            "subAgentActivity" if !done && item["kind"] == "started" => {
                let (step, thread) = (text(&item["id"]), text(&item["agentThreadId"]));
                let about = about(item);
                self.helpers.insert(thread, (step.clone(), String::new()));
                let tool = Tool {
                    id: step.clone(),
                    name: "Agent".into(),
                    summary: about.clone(),
                    detail: format!("model: {}", text(&item["model"])),
                    ..Tool::default()
                };
                outcome.events.push(Event::Tool(tool));
                outcome.events.push(started(step, about));
            }
            _ => {
                let new = |tool: &Tool| !self.steps.contains_key(&tool.id);
                for event in steps(item, done, &self.start.root, new) {
                    let thread = self.thread.clone().unwrap_or_default();
                    outcome.progress.extend(self.note_step(&event, thread));
                    outcome.events.push(event);
                }
            }
        }
    }

    fn note_step(&mut self, event: &Event, thread: String) -> Option<Progress> {
        match event {
            Event::Tool(tool) => {
                if tool.name == SHELL {
                    self.running.insert(tool.id.clone(), thread);
                }
                self.steps.insert(tool.id.clone(), tool.clone());
                None
            }
            Event::ToolDone { id, .. } => {
                self.running.remove(id);
                Some(Progress::Ended(id.clone()))
            }
            _ => None,
        }
    }

    /// Follows the conversation of a subagent.
    fn follow_helper(&mut self, method: &str, params: &Value, outcome: &mut Outcome) {
        let thread = params["threadId"].as_str().unwrap_or_default();
        let Some((step, last)) = self.helpers.get_mut(thread) else {
            return;
        };
        let step = step.clone();
        let mut events = Vec::new();
        match method {
            // It may be given more to do after it was done.
            "turn/started" if !last.is_empty() => {
                last.clear();
                outcome.events.push(started(step, String::new()));
                return;
            }
            "turn/completed" => {
                let state = match params["turn"]["status"].as_str() {
                    Some("failed") => ToolState::Failed,
                    Some("interrupted") => ToolState::Stopped,
                    _ => ToolState::Done,
                };
                outcome.events.push(Event::HelperEnded {
                    step: step.clone(),
                    state,
                });
                outcome.events.push(Event::ToolDone {
                    id: step,
                    failed: state == ToolState::Failed,
                    output: cut(last.clone()),
                });
                return;
            }
            "item/started" | "item/completed" => {
                let (item, done) = (&params["item"], method == "item/completed");
                if item["type"] == "agentMessage" && done {
                    *last = text(&item["text"]);
                    events.push(Event::TextDone(last.clone()));
                }
                let new = |tool: &Tool| !self.steps.contains_key(&tool.id);
                events.extend(steps(item, done, &self.start.root, new));
            }
            _ => return,
        }
        for event in events {
            outcome
                .progress
                .extend(self.note_step(&event, thread.into()));
            outcome.events.push(Event::Helper {
                step: step.clone(),
                event: Box::new(event),
            });
        }
    }

    /// Reacts to something that Codex waits for.
    fn requested(&mut self, method: &str, id: &Value, params: &Value) -> Outcome {
        let mut outcome = Outcome::default();
        if method == "item/tool/call" {
            self.own_tool(id, params, &mut outcome);
            return outcome;
        }
        let step = text(&params["itemId"]);
        let reason = text(&params["reason"]);
        let mut ask = Ask {
            id: id.to_string(),
            input: json!({ "request": id, "method": method, "params": params }),
            step: step.clone(),
            ..Ask::default()
        };
        let with_reason = |detail: &str| match (detail.is_empty(), reason.is_empty()) {
            (_, true) => detail.to_owned(),
            (true, _) => reason.clone(),
            _ => format!("{reason}\n\n{detail}"),
        };
        let session = "acceptForSession";
        match method {
            "item/commandExecution/requestApproval" => {
                let whole = params["command"].as_str().unwrap_or_default();
                // Exactly what will run, and not how Codex sums it up.
                let command = unwrapped(whole).unwrap_or_else(|| whole.to_owned());
                let more = ["networkApprovalContext", "additionalPermissions"];
                let harmless = more.iter().all(|more| params[more].is_null())
                    && read_only::refusal(SHELL, &json!({ "command": command })).is_none();
                if harmless && self.mode == ASKS && !self.start.read_only {
                    // Codex would also ask for many commands that only read.
                    outcome.answers.push(decision(&ask, &Reply::Allow));
                    return outcome;
                }
                ask.tool = SHELL.into();
                ask.summary = command.lines().next().unwrap_or_default().into();
                ask.detail = with_reason(&command);
                if let Some(host) = params["networkApprovalContext"]["host"].as_str() {
                    ask.tool = "the network".into();
                    ask.detail = with_reason(&format!("Connect to {host}\n{command}"));
                }
                ask.input["command"] = json!(command);
                ask.input["description"] = json!(reason);
                let choices = params["availableDecisions"].as_array();
                if choices.is_some_and(|choices| choices.iter().any(|c| c == session)) {
                    ask.always = Some(("Allow this command this session".into(), json!(session)));
                }
            }
            "item/fileChange/requestApproval" => {
                let known = self.steps.get(&step);
                ask.tool = "Edit".into();
                ask.summary = known.map_or(String::new(), |tool| tool.summary.clone());
                ask.detail = with_reason(known.map_or("", |tool| &tool.detail));
                ask.always = Some(("Allow these files this session".into(), json!(session)));
            }
            "item/permissions/requestApproval" => {
                ask.tool = "more access".into();
                ask.detail = with_reason(&detail(&params["permissions"]));
                ask.always = Some(("Allow it this session".into(), json!("session")));
            }
            "item/tool/requestUserInput" => {
                ask.tool = "AskUserQuestion".into();
                let questions = params["questions"].as_array().into_iter().flatten();
                ask.questions = questions.map(question).collect();
            }
            "mcpServer/elicitation/request" if is_plain(params) => {
                ask.tool = format!("a tool of {}", text(&params["serverName"]));
                ask.detail = text(&params["message"]);
            }
            "mcpServer/elicitation/request" => {
                outcome.answers.push(answer(id, refused_form()));
                return outcome;
            }
            _ => {
                let error = json!({ "code": -32601, "message": "Verso does not support this" });
                outcome.answers.push(json!({ "id": id, "error": error }));
                return outcome;
            }
        }
        // A side chat gets nothing beyond reading, and nobody has to say so.
        match self.start.read_only && ask.questions.is_empty() {
            true => outcome.answers.push(decision(&ask, &Reply::Deny)),
            false => outcome.events.push(Event::Ask(ask)),
        }
        outcome
    }

    fn own_tool(&mut self, id: &Value, params: &Value, outcome: &mut Outcome) {
        let name = params["tool"].as_str().unwrap_or_default();
        let arguments = &params["arguments"];
        if self.start.read_only {
            let why = "This is a side chat, which only reads.";
            outcome.answers.push(told(id, Err(why)));
            return;
        }
        let wish = match letters::wish(name, arguments) {
            Ok(wish) => wish,
            Err(why) => {
                outcome.answers.push(told(id, Err(&why)));
                return;
            }
        };
        let tool = own_name(params);
        if letters::is_free(&tool, [AUTOMATIC, UNCHECKED].contains(&&self.mode[..])) {
            outcome.events.push(call(wish, id));
            return;
        }
        outcome.events.push(Event::Ask(Ask {
            id: id.to_string(),
            tool,
            summary: summary(arguments, &self.start.root),
            detail: detail(arguments),
            input: json!({ "request": id, "arguments": arguments }),
            step: text(&params["callId"]),
            ..Ask::default()
        }));
    }
}

const START_TOOL: &str = "start_agent";

fn call(wish: Wish, request: &Value) -> Event {
    Event::Call(Call {
        wish,
        request: request.clone(),
        id: Value::Null,
    })
}

/// The answer to a call of one of Verso's tools.
fn told(id: &Value, outcome: Result<&str, &str>) -> Value {
    let (text, success) = match outcome {
        Ok(text) => (text, true),
        Err(text) => (text, false),
    };
    let content = json!([{ "type": "inputText", "text": text }]);
    answer(id, json!({ "contentItems": content, "success": success }))
}

pub fn outcome(call: &Call, outcome: Result<&str, &str>) -> Value {
    told(&call.request, outcome)
}

fn answer(id: &Value, result: Value) -> Value {
    json!({ "id": id, "result": result })
}

fn refused_form() -> Value {
    json!({ "action": "decline", "content": null, "_meta": null })
}

/// Whether a tool only asks to be allowed, and not for something to fill in.
fn is_plain(params: &Value) -> bool {
    let fields = params["requestedSchema"]["properties"].as_object();
    let form = params["mode"]
        .as_str()
        .is_some_and(|mode| mode.ends_with("form"));
    form && fields.is_none_or(Map::is_empty)
}

/// What the reader decided, in the words of the question.
pub fn decision(ask: &Ask, reply: &Reply) -> Value {
    let params = &ask.input["params"];
    let allows = matches!(reply, Reply::Allow | Reply::AllowAlways);
    let always = *reply == Reply::AllowAlways;
    let result = match (ask.input["method"].as_str().unwrap_or_default(), reply) {
        ("item/permissions/requestApproval", _) => {
            let mut permissions = json!({});
            for kind in ["network", "fileSystem"] {
                let wanted = &params["permissions"][kind];
                if allows && !wanted.is_null() {
                    permissions[kind] = wanted.clone();
                }
            }
            let scope = if always { "session" } else { "turn" };
            json!({ "permissions": permissions, "scope": scope })
        }
        ("mcpServer/elicitation/request", _) if allows => {
            json!({ "action": "accept", "content": {}, "_meta": null })
        }
        ("mcpServer/elicitation/request", _) => refused_form(),
        ("item/tool/requestUserInput", reply) => {
            let mut answers = Map::new();
            let questions = params["questions"].as_array().into_iter().flatten();
            if let Reply::Answers(chosen) = reply {
                for (question, chosen) in questions.zip(chosen) {
                    answers.insert(text(&question["id"]), json!({ "answers": chosen }));
                }
            }
            json!({ "answers": answers })
        }
        _ => json!({ "decision": match (allows, always) {
            (true, true) => "acceptForSession",
            (true, false) => "accept",
            _ => "decline",
        }}),
    };
    answer(&ask.input["request"], result)
}

fn question(question: &Value) -> Question {
    let options = question["options"].as_array().into_iter().flatten();
    let mut options: Vec<_> = options
        .map(|option| (text(&option["label"]), text(&option["description"])))
        .collect();
    if options.is_empty() {
        let about = "Codex wants an answer in your own words";
        options.push(("I answer in the chat".into(), about.into()));
    }
    Question {
        text: text(&question["question"]),
        options,
        several: false,
    }
}

fn skill(name: &str, about: &str, builtin: bool) -> Skill {
    Skill {
        name: name.into(),
        hint: String::new(),
        about: about.into(),
        builtin,
    }
}

/// What a subagent is for, which its path says.
fn about(item: &Value) -> String {
    let path = text(&item["agentPath"]);
    let name = path.rsplit('/').next().unwrap_or_default();
    name.replace('_', " ")
}

fn started(step: String, about: String) -> Event {
    Event::HelperStarted {
        step,
        about,
        kind: String::new(),
        // Codex does not say.
        task: String::new(),
        background: false,
    }
}

/// The name that Claude Code would give a tool of a server.
fn own_name(item: &Value) -> String {
    let server = item["namespace"].as_str().or(item["server"].as_str());
    match server {
        Some(server) => format!("mcp__{server}__{}", text(&item["tool"])),
        None => text(&item["tool"]),
    }
}

/// The command as the agent wrote it, or as Codex sums it up.
fn command(item: &Value) -> String {
    let whole = item["command"].as_str().unwrap_or_default();
    let actions = item["commandActions"].as_array().map(Vec::as_slice);
    let action = match actions {
        Some([action]) => action["command"].as_str(),
        _ => None,
    };
    unwrapped(whole).unwrap_or_else(|| action.unwrap_or(whole).to_owned())
}

/// The command inside of the shell that Codex starts for it.
fn unwrapped(whole: &str) -> Option<String> {
    let mut parts = [" -lc ", " -c "]
        .iter()
        .filter_map(|flag| whole.split_once(flag));
    let (_, rest) = parts.find(|(shell, _)| !shell.contains(' ') && shell.ends_with("sh"))?;
    unquoted(rest)
}

/// Reads one word of shell. `None` if there is more than that.
fn unquoted(word: &str) -> Option<String> {
    let mut text = String::new();
    let mut letters = word.chars();
    let mut quote = None;
    while let Some(letter) = letters.next() {
        match (quote, letter) {
            (Some(open), letter) if letter == open => quote = None,
            (None, '\'' | '"') => quote = Some(letter),
            (Some('"'), '\\') => match letters.next()? {
                escaped @ ('"' | '\\' | '$' | '`') => text.push(escaped),
                other => text.extend(['\\', other]),
            },
            (None, '\\') => text.push(letters.next()?),
            (None, letter) if letter.is_whitespace() => return None,
            (_, letter) => text.push(letter),
        }
    }
    quote.is_none().then_some(text)
}

/// A step as Verso shows it, if it is one.
fn step(item: &Value, root: &Path) -> Option<Tool> {
    let mut tool = Tool {
        id: text(&item["id"]),
        ..Tool::default()
    };
    match item["type"].as_str()? {
        "commandExecution" => {
            let input = json!({ "command": command(item) });
            tool.name = SHELL.into();
            tool.summary = summary(&input, root);
            tool.detail = detail(&input);
            let folder = item["cwd"].as_str().map(Path::new);
            if let Some(folder) = folder.filter(|folder| *folder != root) {
                tool.detail += &format!("\nfolder: {}", folder.display());
            }
        }
        "fileChange" => {
            let changes = item["changes"].as_array().map_or(&[][..], Vec::as_slice);
            let path = |change: &Value| relative(change["path"].as_str().unwrap_or(""), root);
            let first = changes.first()?;
            tool.name = "Edit".into();
            tool.path = first["path"].as_str().map(|path| root.join(path));
            tool.summary = match changes.len() {
                1 => path(first),
                2 => format!("{} and {}", path(first), path(&changes[1])),
                more => format!("{} and {} more files", path(first), more - 1),
            };
            let details = changes.iter().map(|change| {
                let kind = text(&change["kind"]["type"]);
                format!("{kind} {}:\n{}", path(change), text(&change["diff"]))
            });
            tool.detail = details.collect::<Vec<_>>().join("\n");
        }
        "mcpToolCall" | "dynamicToolCall" => {
            tool.name = own_name(item);
            tool.summary = summary(&item["arguments"], root);
            tool.detail = detail(&item["arguments"]);
            tool.sends = letters::sends(&tool.name, &item["arguments"]);
        }
        "webSearch" => {
            tool.name = "WebSearch".into();
            tool.summary = text(&item["query"]);
            tool.detail = format!("query: {}", tool.summary);
        }
        "imageView" => {
            let path = item["path"].as_str()?;
            tool.name = "Read".into();
            tool.summary = relative(path, root);
            tool.path = Some(root.join(path));
        }
        _ => return None,
    }
    Some(tool)
}

/// What there is to say about a step that begins or is done.
fn steps(item: &Value, done: bool, root: &Path, new: impl Fn(&Tool) -> bool) -> Vec<Event> {
    let Some(tool) = step(item, root) else {
        return Vec::new();
    };
    if !done && item["type"] == "webSearch" {
        // What it looks for is only known afterwards.
        return Vec::new();
    }
    let id = tool.id.clone();
    let mut events = Vec::new();
    if new(&tool) {
        events.push(Event::Tool(tool));
    }
    if done {
        let failed = ["failed", "declined"].iter().any(|s| item["status"] == *s)
            || item["success"] == false
            || item["exitCode"].as_i64().is_some_and(|code| code != 0);
        let mut output = output(item);
        if item["status"] == "declined" && output.is_empty() {
            output = "This was declined.".into();
        }
        events.push(Event::ToolDone {
            id,
            failed,
            output: cut(output),
        });
    }
    events
}

fn output(item: &Value) -> String {
    let content = &item["contentItems"];
    let content = content.as_array().or(item["result"]["content"].as_array());
    let texts = content
        .into_iter()
        .flatten()
        .filter_map(|c| c["text"].as_str());
    let texts: Vec<_> = texts.collect();
    let error = item["error"]["message"].as_str();
    let whole = item["aggregatedOutput"].as_str().or(error);
    whole.map_or_else(|| texts.join("\n"), String::from)
}

/// What an item of an earlier conversation says.
pub fn recalled(item: &Value, root: &Path) -> Vec<Event> {
    match item["type"].as_str().unwrap_or_default() {
        "agentMessage" | "plan" => vec![Event::TextDone(text(&item["text"]))],
        "contextCompaction" => vec![Event::Note(
            "Earlier messages were summarized to make room.".into(),
        )],
        _ => steps(item, true, root, |_| true),
    }
}

#[cfg(test)]
#[path = "codex_tests.rs"]
mod tests;
