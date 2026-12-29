//! The messages of Claude Code's `stream-json` format.
//!
//! The control messages are described by the type definitions of the Agent
//! SDK, not by its documentation, so they are read leniently.

use crate::codex;
use crate::image_names;
use crate::letters::{self, Reaction};
use crate::read_only;
use crate::session::Progress;
use crate::{
    Ask, Call, Event, Image, Load, Mode, Model, Notice, Offer, Pick, Picks, Question, Reply, Skill,
    Tool, ToolState, workload,
};
use base64::prelude::{BASE64_STANDARD, Engine};
use serde_json::{Value, json};
use std::borrow::Cow;
use std::path::Path;

/// Longer output is of no use in a conversation.
const MAX_OUTPUT: usize = 20_000;
/// How much of its first line is shown if something else matters more.
const MAX_START: usize = 60;
const MAX_SUMMARY: usize = 200;

/// Requests that set something have an identifier starting with this.
const SET: &str = "set-";
const UNCHECKED: &str = "bypassPermissions";
/// Commands that are of no use here: Verso has its own way to do it, or they
/// are about the terminal, or not meant for people.
const HIDDEN: [&str; 11] = [
    "agents",
    "clear",
    "color",
    "effort",
    "extra-usage",
    "focus",
    "heapdump",
    "model",
    "output-style",
    "rename",
    "workflow-launch-exec",
];
const MODES: [Mode; 6] = [
    Mode {
        id: "default",
        name: "Ask first",
        about: "Asks before it changes files or runs commands",
        unchecked: false,
    },
    Mode {
        id: "acceptEdits",
        name: "Edit freely",
        about: "Changes files without asking, and asks before other steps",
        unchecked: false,
    },
    Mode {
        id: "plan",
        name: "Plan only",
        about: "Reads and makes a plan, and changes nothing until you agree",
        unchecked: false,
    },
    Mode {
        id: "auto",
        name: "Automatic",
        about: "A model judges each step instead of asking you",
        unchecked: false,
    },
    Mode {
        id: "dontAsk",
        name: "Never ask",
        about: "Skips every step that your Claude settings do not allow",
        unchecked: false,
    },
    Mode {
        id: UNCHECKED,
        name: "Allow everything",
        about: "Does anything without asking. Only for a machine you can lose",
        unchecked: true,
    },
];

/// Names the question whether a command may run now.
const QUEUE: &str = "queue";
/// Names the question whether a tool of Verso may be used.
const OWN: &str = "own";
/// In seconds. A command is refused when this is over.
const LONGEST_WAIT: u32 = 7 * 24 * 60 * 60;

pub fn arguments(resume: Option<&str>, copy: bool) -> Vec<String> {
    let mut arguments: Vec<String> = [
        "--print",
        "--verbose",
        "--input-format=stream-json",
        "--output-format=stream-json",
        "--include-partial-messages",
        "--forward-subagent-text",
        "--permission-prompt-tool=stdio",
    ]
    .map(String::from)
    .into();
    arguments.extend(resume.map(|session| format!("--resume={session}")));
    if copy {
        arguments.push("--fork-session".into());
    }
    arguments
}

/// Added after the arguments of the user, so that these win.
pub fn picked(picks: &Picks) -> Vec<String> {
    // Codex has a mode that this does not know. Asking comes closest.
    let mode = picks.mode.as_deref();
    let mode = mode.map(|mode| {
        if mode == codex::READS {
            "default"
        } else {
            mode
        }
    });
    let options = [
        ("model", picks.model.as_deref()),
        ("effort", picks.effort.as_deref()),
        ("permission-mode", mode),
    ];
    let options = options
        .iter()
        .filter_map(|(name, value)| Some(format!("--{name}={}", (*value)?)));
    options.collect()
}

fn request(id: &str, request: Value) -> Value {
    json!({ "type": "control_request", "request_id": id, "request": request })
}

/// Asks what there is to choose from. This does not involve a model.
///
/// If it is `guarded`, it also has to ask before every step, whatever the
/// permissions are. Taking tools away instead would change the beginning of
/// every request, so that nothing of the conversation is found in the cache.
pub fn hello(guarded: bool) -> Value {
    let mut hooks = vec![
        json!({
            "matcher": "Bash|PowerShell", "hookCallbackIds": [QUEUE], "timeout": LONGEST_WAIT,
        }),
        json!({ "matcher": "mcp__verso__.*", "hookCallbackIds": [OWN] }),
    ];
    if guarded {
        hooks.push(json!({ "matcher": null, "hookCallbackIds": ["read-only"] }));
    }
    let hello = json!({
        "subtype": "initialize",
        "hooks": { "PreToolUse": hooks },
        "sdkMcpServers": [letters::SERVER],
    });
    request("hello", hello)
}

/// The command that is held until it is answered, and the answer that lets it
/// run, if this asks about one.
pub fn command(message: &Value) -> Option<(Command, Value)> {
    let request = &message["request"];
    if message["type"] != "control_request" || request["callback_id"] != QUEUE {
        return None;
    }
    let (step, input) = (&request["input"], &request["input"]["tool_input"]);
    let command = Command {
        id: text(&step["tool_use_id"]),
        command: text(&input["command"]),
        about: text(&input["description"]),
    };
    Some((command, success(&message["request_id"], json!({}))))
}

/// A command the agent wants to run.
pub struct Command {
    pub id: String,
    pub command: String,
    pub about: String,
}

impl Command {
    /// The one that a question is about, if the reply allows it.
    pub fn allowed(ask: &Ask, reply: &Reply) -> Option<Self> {
        let runs = ["Bash", "PowerShell"].contains(&ask.tool.as_str());
        let allows = matches!(reply, Reply::Allow | Reply::AllowAlways);
        (runs && allows && !ask.step.is_empty()).then(|| Self {
            id: ask.step.clone(),
            command: text(&ask.input["command"]),
            about: text(&ask.input["description"]),
        })
    }

    /// The one that a hook asks about.
    pub fn held(step: &Value) -> Self {
        Self {
            id: text(&step["tool_use_id"]),
            command: text(&step["tool_input"]["command"]),
            about: String::new(),
        }
    }
}

/// Also tells about the commands of helper agents.
pub fn progress(message: &Value) -> Vec<Progress> {
    let step = || text(&message["tool_use_id"]);
    match message["type"].as_str().unwrap_or_default() {
        "system" => match message["subtype"].as_str().unwrap_or_default() {
            "task_started" if message["is_backgrounded"] == true => vec![Progress::GoesOn(step())],
            "task_notification" => vec![Progress::Ended(step())],
            _ => Vec::new(),
        },
        "user" => {
            let goes_on = message["tool_use_result"]["backgroundTaskId"].is_string();
            let results = blocks(message)
                .iter()
                .filter(|block| block["type"] == "tool_result");
            let results = results.map(|block| text(&block["tool_use_id"]));
            results
                .map(|id| match goes_on {
                    true => Progress::GoesOn(id),
                    false => Progress::Returned(id),
                })
                .collect()
        }
        "control_request" if message["request"]["subtype"] == "can_use_tool" => {
            vec![Progress::Asks(text(&message["request"]["tool_use_id"]))]
        }
        "result" => vec![Progress::Idle],
        _ => Vec::new(),
    }
}

/// How the notice about another branch begins, up to its name.
const BRANCH: &str = "<system-reminder>\nThe user has checked out another branch in this folder \
                      since your last turn: ";

pub fn notice_text(notice: &Notice) -> Cow<'static, str> {
    match notice {
        Notice::Side => {
            "<system-reminder>\nFrom here on this is a side chat: a copy of the conversation so \
             far. The original goes on without it and sees nothing of it, so do not continue its \
             work here. The user has questions. You can read files and search, but not change \
             anything. If a change is wanted, point to the button \"Allow changes\" above the \
             message. A step without a result was still running when the copy was made, and may \
             have ended since.\n</system-reminder>"
                .into()
        }
        Notice::Ordinary => {
            "<system-reminder>\nThe user has made this side chat an ordinary chat. Files can be \
             changed and commands run again, with the usual permissions. The original may still be \
             at work in the same folder.\n</system-reminder>"
                .into()
        }
        Notice::Branch(name) => format!(
            "{BRANCH}{name}\nFiles may differ from what you have read, so read them again before \
             you rely on them. Do not switch back on your own.\n</system-reminder>"
        )
        .into(),
    }
}

/// Finds what was told together with a message.
pub fn notice(message: &Value) -> Option<Notice> {
    let texts = blocks(message)
        .iter()
        .filter_map(|block| block["text"].as_str());
    texts.filter_map(notice_in).next()
}

/// The notice that a text is, if it is one.
pub fn notice_in(text: &str) -> Option<Notice> {
    if let Some(rest) = text.strip_prefix(BRANCH) {
        return Some(Notice::Branch(rest.lines().next()?.to_owned()));
    }
    let known = [Notice::Side, Notice::Ordinary];
    known.into_iter().find(|notice| text == notice_text(notice))
}

pub fn pick(pick: Pick, value: &str) -> Value {
    let (id, body) = match pick {
        Pick::Model => ("model", json!({ "subtype": "set_model", "model": value })),
        Pick::Effort => (
            "effort",
            json!({ "subtype": "apply_flag_settings", "settings": { "effortLevel": value } }),
        ),
        Pick::Mode => (
            "mode",
            json!({ "subtype": "set_permission_mode", "mode": value }),
        ),
    };
    request(&format!("{SET}{id}"), body)
}

/// What comes before a picture in a message.
pub fn label(number: u32) -> String {
    format!("{}:", Image::name_of(number))
}

pub fn is_label(text: &str) -> bool {
    let number = image_names(text).next().map(|(_, number)| number);
    number.is_some_and(|number| text == label(number))
}

/// A message with its pictures, which are read from their files.
pub fn message(text: &str, images: &[Image], notice: Option<Notice>) -> Value {
    let mut content = vec![json!({ "type": "text", "text": text })];
    for image in images {
        let Ok(bytes) = std::fs::read(&image.file) else {
            let lost = format!("{} was lost.", image.name());
            content.push(json!({ "type": "text", "text": lost }));
            continue;
        };
        let kind = match image.file.extension().is_some_and(|e| e == "jpg") {
            true => "image/jpeg",
            false => "image/png",
        };
        // Without its name it would be taken for the first, second and so on.
        content.push(json!({ "type": "text", "text": label(image.number) }));
        content.push(json!({
            "type": "image",
            "source": {
                "type": "base64",
                "media_type": kind,
                "data": BASE64_STANDARD.encode(bytes),
            },
        }));
    }
    if let Some(notice) = notice {
        let notice = json!({ "type": "text", "text": notice_text(&notice) });
        // Claude Code takes the first text for what the user wrote, but looks
        // for a command in the last.
        let place = if text.starts_with('/') {
            0
        } else {
            content.len()
        };
        content.insert(place, notice);
    }
    json!({
        "type": "user",
        "message": { "role": "user", "content": content },
        "parent_tool_use_id": null,
    })
}

pub fn interrupt() -> Value {
    request("interrupt", json!({ "subtype": "interrupt" }))
}

pub fn reply(ask: &Ask, reply: &Reply) -> Value {
    let allow = json!({ "behavior": "allow", "updatedInput": ask.input });
    let response = match reply {
        Reply::Allow => allow,
        Reply::AllowAlways => {
            let mut allow = allow;
            if let Some((_, update)) = &ask.always {
                allow["updatedPermissions"] = json!([update]);
            }
            allow
        }
        Reply::Deny => json!({ "behavior": "deny", "message": "The user declined this." }),
        Reply::Answers(answers) => {
            let mut allow = allow;
            for (question, chosen) in ask.questions.iter().zip(answers) {
                let answer = match (question.several, chosen.as_slice()) {
                    (false, [answer]) => json!(answer),
                    _ => json!(chosen),
                };
                allow["updatedInput"]["answers"][&question.text] = answer;
            }
            allow
        }
    };
    json!({
        "type": "control_response",
        "response": { "subtype": "success", "request_id": ask.id, "response": response },
    })
}

/// What to write back at once, if anything.
pub fn answer(message: &Value, read_only: bool) -> Option<Value> {
    if message["type"] == "control_request" {
        match message["request"]["subtype"].as_str().unwrap_or_default() {
            "hook_callback" if message["request"]["callback_id"] == OWN => {
                return Some(own(message, read_only));
            }
            "hook_callback" => return Some(guard(message, read_only)),
            "mcp_message" => {
                return match letters::react(&message["request"]["message"]) {
                    Reaction::Answer(answer) => {
                        Some(protocol_answer(&message["request_id"], answer))
                    }
                    // Whoever gets the event answers it.
                    Reaction::Wish(_) => None,
                };
            }
            _ => {}
        }
    }
    let response = &message["response"];
    let id = response["request_id"].as_str().unwrap_or_default();
    if message["type"] == "control_response"
        && response["subtype"] == "success"
        && (id == "hello" || id.starts_with(SET))
    {
        // One choice can change another, such as the effort with the model.
        return Some(request("settings", json!({ "subtype": "get_settings" })));
    }
    refusal(message)
}

fn success(request: &Value, response: Value) -> Value {
    json!({
        "type": "control_response",
        "response": { "subtype": "success", "request_id": request, "response": response },
    })
}

fn protocol_answer(request: &Value, answer: Value) -> Value {
    success(request, json!({ "mcp_response": answer }))
}

pub fn outcome(call: &Call, outcome: Result<&str, &str>) -> Value {
    protocol_answer(&call.request, letters::outcome(&call.id, outcome))
}

/// Allows a tool of Verso where that is not for the user to decide. The rest
/// is checked as usual.
fn own(message: &Value, read_only: bool) -> Value {
    let step = &message["request"]["input"];
    let tool = step["tool_name"].as_str().unwrap_or_default();
    let mode = step["permission_mode"].as_str().unwrap_or_default();
    let free = letters::is_free(tool, ["auto", UNCHECKED].contains(&mode));
    let response = match free && !read_only {
        true => json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "allow",
            },
        }),
        false => json!({}),
    };
    success(&message["request_id"], response)
}

/// Says whether a step may go on to be checked as usual.
fn guard(message: &Value, read_only: bool) -> Value {
    let step = &message["request"]["input"];
    let tool = step["tool_name"].as_str().unwrap_or_default();
    let refusal = read_only.then(|| read_only::refusal(tool, &step["tool_input"]));
    let response = match refusal.flatten() {
        Some(reason) => json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "deny",
                "permissionDecisionReason": reason,
            },
        }),
        None => json!({}),
    };
    success(&message["request_id"], response)
}

/// Answers a request this program does not know, so that it is not waited for.
fn refusal(message: &Value) -> Option<Value> {
    let unknown =
        message["type"] == "control_request" && message["request"]["subtype"] != "can_use_tool";
    unknown.then(|| {
        json!({
            "type": "control_response",
            "response": {
                "subtype": "error",
                "request_id": message["request_id"],
                "error": "Verso does not support this request",
            },
        })
    })
}

pub fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

/// What a message means. Most kinds mean nothing to the reader.
pub fn events(message: &Value, root: &Path) -> Vec<Event> {
    let events = own_events(message, root);
    let Some(step) = message["parent_tool_use_id"].as_str() else {
        return events;
    };
    let kept = events.into_iter().filter(|event| {
        matches!(
            event,
            Event::TextDone(_) | Event::Tool(_) | Event::ToolDone { .. }
        )
    });
    let events = kept.map(|event| Event::Helper {
        step: step.to_owned(),
        event: Box::new(event),
    });
    events.collect()
}

/// The same without regard to whether a subagent did it.
fn own_events(message: &Value, root: &Path) -> Vec<Event> {
    match message["type"].as_str().unwrap_or_default() {
        "system" => system(message).into_iter().collect(),
        "stream_event" => {
            let event = &message["event"];
            let kind = &event["content_block"]["type"];
            match event["type"].as_str().unwrap_or_default() {
                "content_block_start" if kind == "thinking" => vec![Event::Thinking],
                "content_block_delta" if event["delta"]["type"] == "text_delta" => {
                    vec![Event::Text(text(&event["delta"]["text"]))]
                }
                _ => Vec::new(),
            }
        }
        "assistant" => {
            let usage = &message["message"]["usage"];
            let counts = [
                "input_tokens",
                "cache_creation_input_tokens",
                "cache_read_input_tokens",
            ];
            let used = counts
                .iter()
                .filter_map(|count| usage[count].as_u64())
                .sum();
            let mut events: Vec<_> = blocks(message)
                .iter()
                .filter_map(|block| match block["type"].as_str()? {
                    "text" => Some(Event::TextDone(text(&block["text"]))),
                    // How a subagent hands over its answer.
                    "tool_use" if block["name"] == "SubagentHandback" => {
                        Some(Event::TextDone(text(&block["input"]["message"])))
                    }
                    "tool_use" => Some(Event::Tool(tool(block, root))),
                    _ => None,
                })
                .collect();
            events.extend((used > 0).then_some(Event::Context(used)));
            events
        }
        "user" => blocks(message)
            .iter()
            .filter(|block| block["type"] == "tool_result")
            .map(|block| Event::ToolDone {
                id: text(&block["tool_use_id"]),
                failed: block["is_error"] == true,
                output: output(&block["content"]),
            })
            .collect(),
        "control_request" if message["request"]["subtype"] == "mcp_message" => {
            let inner = &message["request"]["message"];
            match letters::react(inner) {
                Reaction::Wish(wish) => vec![Event::Call(Call {
                    wish,
                    request: message["request_id"].clone(),
                    id: inner["id"].clone(),
                })],
                Reaction::Answer(_) => Vec::new(),
            }
        }
        "control_request" => ask(message, root).map(Event::Ask).into_iter().collect(),
        "control_cancel_request" => vec![Event::Withdrawn(text(&message["request_id"]))],
        "control_response" => response(&message["response"]),
        "result" => vec![ended(message)],
        _ => Vec::new(),
    }
}

fn system(message: &Value) -> Option<Event> {
    match message["subtype"].as_str()? {
        "init" => Some(Event::Started {
            session: text(&message["session_id"]),
            model: text(&message["model"]),
            mode: text(&message["permissionMode"]),
        }),
        "task_started" if message["task_type"] == "local_agent" => Some(Event::HelperStarted {
            step: text(&message["tool_use_id"]),
            about: text(&message["description"]),
            kind: text(&message["subagent_type"]),
            task: text(&message["prompt"]),
            background: message["is_backgrounded"] == true,
        }),
        // Also comes for commands, which are no helpers and passed over.
        "task_notification" => Some(Event::HelperEnded {
            step: text(&message["tool_use_id"]),
            state: match message["status"].as_str() {
                Some("failed") => ToolState::Failed,
                Some("stopped") => ToolState::Stopped,
                _ => ToolState::Done,
            },
        }),
        "commands_changed" => Some(Event::Skills(skills(&message["commands"]))),
        "status" => Some(Event::Using {
            model: None,
            effort: None,
            mode: Some(message["permissionMode"].as_str()?.to_owned()),
        }),
        "api_retry" => Some(Event::Note(format!(
            "The provider did not answer ({}). Trying again, {} of {}.",
            message["error"].as_str().unwrap_or("unknown reason"),
            message["attempt"],
            message["max_retries"],
        ))),
        "compact_boundary" => Some(Event::Note(
            "Earlier messages were summarized to make room.".into(),
        )),
        _ => None,
    }
}

fn response(response: &Value) -> Vec<Event> {
    let id = response["request_id"].as_str().unwrap_or_default();
    if response["subtype"] == "error" {
        let refused = id.starts_with(SET).then(|| {
            let error = response["error"].as_str().unwrap_or("unknown reason");
            Event::Note(format!("This could not be changed: {error}"))
        });
        return refused.into_iter().collect();
    }
    let body = &response["response"];
    let known = |value: &Value| value.as_str().map(String::from);
    let mut events = Vec::new();
    let (mut model, mut effort, mut mode) = (None, None, None);
    match id {
        "hello" => {
            events.push(Event::Offer(offer(body)));
            mode = known(&body["current_permission_mode"]);
        }
        "settings" => {
            let applied = &body["applied"];
            model = known(&applied["model"]);
            // A model may have none, which is different from not knowing.
            effort = model.is_some().then(|| text(&applied["effort"]));
        }
        "set-mode" => mode = known(&body["mode"]),
        _ => return events,
    }
    events.push(Event::Using {
        model,
        effort,
        mode,
    });
    events
}

/// Leaves out what this program would not allow with these arguments.
pub fn allowed(mut event: Event, arguments: &[String]) -> Event {
    let unchecked = arguments
        .iter()
        .any(|argument| argument.ends_with("dangerously-skip-permissions"));
    if let (Event::Offer(offer), false) = (&mut event, unchecked) {
        offer.modes.retain(|mode| !mode.unchecked);
    }
    event
}

fn offer(body: &Value) -> Offer {
    let models = body["models"].as_array().into_iter().flatten();
    let models = models.map(|model| {
        let efforts = model["supportedEffortLevels"].as_array();
        let efforts = efforts.into_iter().flatten();
        Model {
            id: text(&model["value"]),
            full_id: text(&model["resolvedModel"]),
            name: text(&model["displayName"]),
            about: text(&model["description"]),
            older: model["overflow"] == true,
            default: model["value"] == "default",
            efforts: efforts.map(text).collect(),
        }
    });
    Offer {
        models: models.collect(),
        modes: MODES.into(),
        skills: skills(&body["commands"]),
    }
}

/// Those that the user added come first.
fn skills(commands: &Value) -> Vec<Skill> {
    let commands = commands.as_array().map_or(&[][..], Vec::as_slice);
    let taken = |name: &str| commands.iter().any(|command| command["name"] == name);
    let mut skills: Vec<_> = commands
        .iter()
        .filter_map(|command| {
            let name = command["name"].as_str()?;
            let builtin = command["builtin"] == true;
            if builtin && (HIDDEN.contains(&name) || name.starts_with("__")) {
                return None;
            }
            // "docs" is easier to read and write than "some-plugin:docs".
            let short = name.rsplit(':').next().unwrap_or(name);
            let aliases = command["aliases"].as_array();
            let known = aliases.is_some_and(|aliases| aliases.iter().any(|a| a == short));
            let name = if known && !taken(short) { short } else { name };
            let about = command["menuDescription"].as_str();
            Some(Skill {
                name: name.to_owned(),
                hint: text(&command["argumentHint"]),
                about: about.map_or_else(|| text(&command["description"]), String::from),
                builtin,
            })
        })
        .collect();
    skills.sort_by(|a, b| (a.builtin, &a.name).cmp(&(b.builtin, &b.name)));
    skills
}

fn blocks(message: &Value) -> &[Value] {
    let content = message["message"]["content"].as_array();
    content.map_or(&[], Vec::as_slice)
}

fn output(content: &Value) -> String {
    let output = match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => {
            let texts = blocks.iter().filter_map(|block| block["text"].as_str());
            texts.collect::<Vec<_>>().join("\n")
        }
        _ => String::new(),
    };
    cut(output)
}

/// Shortens what nobody would read to its end.
pub fn cut(mut output: String) -> String {
    if output.len() > MAX_OUTPUT {
        output.truncate(output.floor_char_boundary(MAX_OUTPUT));
        output += "\n[Cut off here]";
    }
    output
}

/// Shortens a path in the project to how the reader knows it.
pub fn relative(path: &str, root: &Path) -> String {
    let inside = Path::new(path).strip_prefix(root);
    inside.map_or(path.to_owned(), |path| path.display().to_string())
}

pub fn summary(input: &Value, root: &Path) -> String {
    for key in ["file_path", "notebook_path", "path"] {
        if let Some(path) = input[key].as_str() {
            return relative(path, root);
        }
    }
    let keys = [
        "command",
        "pattern",
        "url",
        "query",
        "description",
        "message",
        "title",
        "skill",
        "prompt",
    ];
    let known = keys.iter().find_map(|key| input[key].as_str());
    let line = known.and_then(|text| text.trim().lines().next());
    let line = line.unwrap_or_default();
    // What a long command is about often comes after an edit.
    let heavy = input["command"].as_str().map(workload);
    let heavy = heavy.filter(|found| found.load == Load::Heavy && !line.contains(&found.part));
    let line = match heavy {
        Some(found) => {
            let start: String = line.chars().take(MAX_START).collect();
            format!("{start} \u{2026} {}", found.part)
        }
        None => line.to_owned(),
    };
    line.chars().take(MAX_SUMMARY).collect()
}

pub fn detail(input: &Value) -> String {
    let Some(fields) = input.as_object() else {
        return String::new();
    };
    let fields = fields.iter().map(|(name, value)| match value {
        Value::String(text) if text.contains('\n') => format!("{name}:\n{text}"),
        Value::String(text) => format!("{name}: {text}"),
        value => format!("{name}: {value}"),
    });
    fields.collect::<Vec<_>>().join("\n")
}

fn tool(block: &Value, root: &Path) -> Tool {
    let input = &block["input"];
    let path = input["file_path"].as_str().map(|path| root.join(path));
    Tool {
        id: text(&block["id"]),
        name: text(&block["name"]),
        summary: summary(input, root),
        path,
        sends: letters::sends(block["name"].as_str().unwrap_or_default(), input),
        detail: detail(input),
        output: String::new(),
        state: crate::ToolState::Running,
        explanation: None,
    }
}

fn ask(message: &Value, root: &Path) -> Option<Ask> {
    let request = &message["request"];
    if request["subtype"] != "can_use_tool" {
        return None;
    }
    let input = request["input"].clone();
    let tool = text(&request["tool_name"]);
    let questions = if tool == "AskUserQuestion" {
        let questions = input["questions"].as_array();
        questions.into_iter().flatten().map(question).collect()
    } else {
        Vec::new()
    };
    Some(Ask {
        token: String::new(),
        id: text(&message["request_id"]),
        summary: summary(&input, root),
        detail: match input["plan"].as_str() {
            Some(plan) => plan.to_owned(),
            None => detail(&input),
        },
        questions,
        always: always(request),
        tool,
        input,
        step: text(&request["tool_use_id"]),
    })
}

fn question(question: &Value) -> Question {
    let options = question["options"].as_array().into_iter().flatten();
    Question {
        text: text(&question["question"]),
        options: options
            .map(|option| (text(&option["label"]), text(&option["description"])))
            .collect(),
        several: question["multiSelect"] == true,
    }
}

/// The agent may suggest a rule to keep. Only one that can be named exactly is
/// offered, and it never outlives the session.
fn always(request: &Value) -> Option<(String, Value)> {
    if request["suppress_always_allow_rule"] == true {
        return None;
    }
    let [suggestion] = request["permission_suggestions"].as_array()?.as_slice() else {
        return None;
    };
    let label = match suggestion["type"].as_str()? {
        "setMode" if suggestion["mode"] == "acceptEdits" => {
            "Allow all edits this session".to_owned()
        }
        "addRules" if suggestion["behavior"] == "allow" => {
            let rules = suggestion["rules"].as_array()?.iter().map(|rule| {
                let tool = rule["toolName"].as_str()?;
                Some(match rule["ruleContent"].as_str() {
                    Some(content) => format!("{tool}({content})"),
                    None if letters::starts(tool) => "every new agent".to_owned(),
                    None => format!("every {tool}"),
                })
            });
            let rules = rules.collect::<Option<Vec<_>>>()?;
            format!("Allow {} this session", rules.join(", "))
        }
        _ => return None,
    };
    let mut update = suggestion.clone();
    update["destination"] = json!("session");
    Some((label, update))
}

fn ended(message: &Value) -> Event {
    let result = text(&message["result"]);
    let failed = message["is_error"] == true || message["subtype"] != "success";
    let error = failed.then(|| {
        let errors = message["errors"].as_array().into_iter().flatten();
        let errors: Vec<_> = errors.filter_map(Value::as_str).collect();
        match (errors.is_empty(), result.is_empty()) {
            (false, _) => errors.join("\n"),
            (true, false) => result.clone(),
            (true, true) => format!("The turn failed: {}", text(&message["subtype"])),
        }
    });
    let models = message["modelUsage"].as_object();
    let windows = models.into_iter().flat_map(|models| models.values());
    Event::Ended {
        error,
        result,
        cost: message["total_cost_usd"].as_f64(),
        window: windows
            .filter_map(|usage| usage["contextWindow"].as_u64())
            .max(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(input: Value, suggestion: Value) -> Ask {
        let message = json!({
            "type": "control_request", "request_id": "r",
            "request": {
                "subtype": "can_use_tool", "tool_name": "AskUserQuestion", "input": input,
                "permission_suggestions": [suggestion],
            },
        });
        assert!(refusal(&message).is_none());
        ask(&message, Path::new("/")).unwrap()
    }

    #[test]
    fn questions_are_answered_by_their_text() {
        let input = json!({ "questions": [
            { "question": "Which?", "options": [{ "label": "A", "description": "a" }] },
            { "question": "What else?", "multiSelect": true, "options": [] },
        ]});
        let ask = request(input, json!({}));
        assert_eq!(ask.questions[0].options, [("A".into(), "a".into())]);
        let answers = Reply::Answers(vec![vec!["A".into()], vec!["B".into(), "C".into()]]);
        let answer = &reply(&ask, &answers)["response"]["response"]["updatedInput"];
        assert_eq!(
            answer["answers"],
            json!({ "Which?": "A", "What else?": ["B", "C"] })
        );
        assert_eq!(answer["questions"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn a_lasting_permission_is_named_and_ends_with_the_session() {
        let rule = json!({
            "type": "addRules", "behavior": "allow", "destination": "userSettings",
            "rules": [{ "toolName": "Bash", "ruleContent": "cargo test:*" }],
        });
        let ask = request(json!({}), rule);
        assert_eq!(
            ask.always.as_ref().unwrap().0,
            "Allow Bash(cargo test:*) this session"
        );
        let sent = reply(&ask, &Reply::AllowAlways);
        let update = &sent["response"]["response"]["updatedPermissions"][0];
        assert_eq!(update["destination"], "session");
        let folders = json!({ "type": "addDirectories", "directories": ["/"] });
        assert_eq!(request(json!({}), folders).always, None);
    }

    #[test]
    fn a_side_chat_is_refused_everything_but_reading() {
        let step = |tool: &str, input: Value| {
            let message = json!({
                "type": "control_request", "request_id": "r",
                "request": {
                    "subtype": "hook_callback", "callback_id": "read-only",
                    "input": { "tool_name": tool, "tool_input": input },
                },
            });
            assert_eq!(events(&message, Path::new("/")), []);
            let decision = |read_only| {
                let answer = answer(&message, read_only).unwrap();
                assert_eq!(answer["response"]["request_id"], "r");
                let response = &answer["response"]["response"]["hookSpecificOutput"];
                response["permissionDecision"] == "deny"
            };
            (decision(true), decision(false))
        };
        assert_eq!(step("Edit", json!({})), (true, false));
        assert_eq!(step("Bash", json!({ "command": "rm a" })), (true, false));
        assert_eq!(step("Bash", json!({ "command": "ls" })), (false, false));
        let hooks = |guarded| hello(guarded)["request"]["hooks"]["PreToolUse"].clone();
        assert_eq!(hooks(false).as_array().unwrap().len(), 2);
        assert_eq!(hooks(true).as_array().unwrap().len(), 3);
    }

    #[test]
    fn agents_are_started_like_subagents() {
        let allowed = |tool: &str, mode: &str, read_only| {
            let message = json!({
                "type": "control_request", "request_id": "r",
                "request": {
                    "subtype": "hook_callback", "callback_id": OWN,
                    "input": { "tool_name": tool, "permission_mode": mode },
                },
            });
            let answer = answer(&message, read_only).unwrap();
            let response = &answer["response"]["response"]["hookSpecificOutput"];
            response["permissionDecision"] == "allow"
        };
        let start = "mcp__verso__start_agent";
        assert!(allowed(start, "auto", false));
        // Here the reader is asked, as for other steps.
        assert!(!allowed(start, "default", false));
        assert!(!allowed(start, "acceptEdits", false));
        assert!(allowed("mcp__verso__message_agent", "default", false));
        assert!(!allowed("mcp__verso__message_agent", "auto", true));
    }

    #[test]
    fn a_wish_is_reported_and_answered_later() {
        let message = |method: &str| {
            json!({
                "type": "control_request", "request_id": "r",
                "request": { "subtype": "mcp_message", "server_name": "verso", "message": {
                    "jsonrpc": "2.0", "id": 7, "method": method,
                    "params": { "name": "list_agents", "arguments": {} },
                } },
            })
        };
        let hello = message("initialize");
        assert_eq!(events(&hello, Path::new("/")), []);
        let answer = |message| super::answer(message, false);
        let answered = answer(&hello).unwrap()["response"]["response"].take();
        assert!(answered["mcp_response"]["result"]["instructions"].is_string());

        let wish = message("tools/call");
        assert_eq!(answer(&wish), None);
        let events = events(&wish, Path::new("/"));
        let [Event::Call(call)] = &events[..] else {
            panic!("{events:?}");
        };
        let answer = outcome(call, Ok("nobody"));
        assert_eq!(answer["response"]["request_id"], "r");
        let answer = &answer["response"]["response"]["mcp_response"];
        assert_eq!(answer["id"], 7);
        assert_eq!(answer["result"]["content"][0]["text"], "nobody");
    }

    #[test]
    fn a_notice_names_the_branch() {
        let told = Notice::Branch("feat/one".into());
        let message = message("Go on", &[], Some(told.clone()));
        assert_eq!(notice(&message), Some(told));
    }

    #[test]
    fn a_notice_hides_neither_a_command_nor_a_question() {
        let place = |text: &str| {
            let message = message(text, &[], Some(Notice::Side));
            assert_eq!(notice(&message), Some(Notice::Side));
            let mut blocks = blocks(&message).iter();
            blocks.position(|block| block["text"] == text)
        };
        assert_eq!((place("why?"), place("/review")), (Some(0), Some(1)));
    }

    #[test]
    fn steps_of_helpers_are_kept_apart_and_unknown_messages_left_out() {
        let helper = json!({
            "type": "assistant", "parent_tool_use_id": "t",
            "message": { "content": [{ "type": "text", "text": "x" }] },
        });
        let step = Event::Helper {
            step: "t".into(),
            event: Box::new(Event::TextDone("x".into())),
        };
        let step = [step];
        assert_eq!(events(&helper, Path::new("/")), step);
        let mut answer = helper;
        answer["message"]["content"][0] = json!({
            "type": "tool_use", "id": "a", "name": "SubagentHandback", "input": { "message": "x" },
        });
        assert_eq!(events(&answer, Path::new("/")), step);
        assert_eq!(events(&json!({ "type": "new" }), Path::new("/")), []);
        assert_eq!(events(&json!(3), Path::new("/")), []);
        let unknown = json!({ "type": "control_request", "request": { "subtype": "new" } });
        assert!(refusal(&unknown).is_some());
    }

    #[test]
    fn what_can_be_chosen_is_read_from_the_agent() {
        let body = json!({
            "models": [
                { "value": "default", "resolvedModel": "big-2", "displayName": "Default" },
                { "value": "big", "resolvedModel": "big-2", "displayName": "Big 2",
                  "supportedEffortLevels": ["low", "high"] },
                { "value": "big-1", "resolvedModel": "big-1", "displayName": "Big 1", "overflow": true },
            ],
            "commands": [
                { "name": "review", "builtin": true, "description": "long", "menuDescription": "short" },
                { "name": "clear", "builtin": true },
                { "name": "tools:deploy", "aliases": ["deploy"] },
                { "name": "tools:review", "aliases": ["review"] },
            ],
            "current_permission_mode": "plan",
        });
        let message = json!({ "type": "control_response", "response": {
            "subtype": "success", "request_id": "hello", "response": body,
        }});
        assert_eq!(
            answer(&message, false).unwrap()["request"]["subtype"],
            "get_settings"
        );
        let mut events = events(&message, Path::new("/")).into_iter();
        let offered = events.next().unwrap();
        let Event::Offer(all) =
            allowed(offered.clone(), &["--dangerously-skip-permissions".into()])
        else {
            panic!()
        };
        assert!(all.mode(UNCHECKED).is_some());
        let Event::Offer(offer) = allowed(offered, &[]) else {
            panic!()
        };
        assert!(offer.mode(UNCHECKED).is_none() && offer.mode("plan").is_some());
        assert_eq!(offer.model("big-2[1m]").unwrap().name, "Big 2");
        assert!(offer.model("big-1").unwrap().older && offer.model("other").is_none());
        let names: Vec<_> = offer.skills.iter().map(|skill| &skill.name[..]).collect();
        assert_eq!(names, ["deploy", "tools:review", "review"]);
        assert_eq!(offer.skills[2].about, "short");
        let using = Event::Using {
            model: None,
            effort: None,
            mode: Some("plan".into()),
        };
        assert_eq!(events.next(), Some(using));
    }

    #[test]
    fn a_refused_choice_is_explained() {
        let message = json!({ "type": "control_response", "response": {
            "subtype": "error", "request_id": "set-model", "error": "Model 'x' not found",
        }});
        assert_eq!(answer(&message, false), None);
        let [Event::Note(note)] = &events(&message, Path::new("/"))[..] else {
            panic!()
        };
        assert!(note.contains("Model 'x' not found"));
    }

    #[test]
    fn an_error_counts_even_if_the_turn_is_called_a_success() {
        let message = json!({ "type": "result", "subtype": "success", "is_error": true, "result": "No credit" });
        let [Event::Ended { error, cost, .. }] = &events(&message, Path::new("/"))[..] else {
            panic!()
        };
        assert_eq!(error.as_deref(), Some("No credit"));
        assert_eq!(*cost, None);
    }
}
