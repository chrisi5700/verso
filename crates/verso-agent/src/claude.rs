//! The messages of Claude Code's `stream-json` format.
//!
//! The control messages are described by the type definitions of the Agent
//! SDK, not by its documentation, so they are read leniently.

use crate::{Ask, Event, Question, Reply, Tool};
use serde_json::{Value, json};
use std::path::Path;

/// Longer output is of no use in a conversation.
const MAX_OUTPUT: usize = 20_000;
const MAX_SUMMARY: usize = 200;

pub fn arguments(resume: Option<&str>) -> Vec<String> {
    let mut arguments: Vec<String> = [
        "--print",
        "--verbose",
        "--input-format=stream-json",
        "--output-format=stream-json",
        "--include-partial-messages",
        "--permission-prompt-tool=stdio",
    ]
    .map(String::from)
    .into();
    arguments.extend(resume.map(|session| format!("--resume={session}")));
    arguments
}

pub fn message(text: &str) -> Value {
    json!({
        "type": "user",
        "message": { "role": "user", "content": [{ "type": "text", "text": text }] },
        "parent_tool_use_id": null,
    })
}

pub fn interrupt() -> Value {
    json!({
        "type": "control_request",
        "request_id": "interrupt",
        "request": { "subtype": "interrupt" },
    })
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

/// Answers a request this program does not know, so that it is not waited for.
pub fn refusal(message: &Value) -> Option<Value> {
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

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

/// What a message means. Most kinds mean nothing to the reader.
pub fn events(message: &Value, root: &Path) -> Vec<Event> {
    // A helper agent's own steps are not part of this conversation.
    if message["parent_tool_use_id"].is_string() {
        return Vec::new();
    }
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
        "control_request" => ask(message, root).map(Event::Ask).into_iter().collect(),
        "control_cancel_request" => vec![Event::Withdrawn(text(&message["request_id"]))],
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

fn blocks(message: &Value) -> &[Value] {
    let content = message["message"]["content"].as_array();
    content.map_or(&[], Vec::as_slice)
}

fn output(content: &Value) -> String {
    let mut output = match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => {
            let texts = blocks.iter().filter_map(|block| block["text"].as_str());
            texts.collect::<Vec<_>>().join("\n")
        }
        _ => String::new(),
    };
    if output.len() > MAX_OUTPUT {
        output.truncate(output.floor_char_boundary(MAX_OUTPUT));
        output += "\n[Cut off here]";
    }
    output
}

/// Shortens a path in the project to how the reader knows it.
fn relative(path: &str, root: &Path) -> String {
    let inside = Path::new(path).strip_prefix(root);
    inside.map_or(path.to_owned(), |path| path.display().to_string())
}

fn summary(input: &Value, root: &Path) -> String {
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
        "skill",
        "prompt",
    ];
    let known = keys.iter().find_map(|key| input[key].as_str());
    let line = known.and_then(|text| text.trim().lines().next());
    line.unwrap_or_default().chars().take(MAX_SUMMARY).collect()
}

fn detail(input: &Value) -> String {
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
        detail: detail(input),
        output: String::new(),
        state: crate::ToolState::Running,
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
    fn steps_of_helpers_and_unknown_messages_are_left_out() {
        let helper = json!({
            "type": "assistant", "parent_tool_use_id": "t",
            "message": { "content": [{ "type": "text", "text": "x" }] },
        });
        assert_eq!(events(&helper, Path::new("/")), []);
        assert_eq!(events(&json!({ "type": "new" }), Path::new("/")), []);
        assert_eq!(events(&json!(3), Path::new("/")), []);
        let unknown = json!({ "type": "control_request", "request": { "subtype": "new" } });
        assert!(refusal(&unknown).is_some());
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
