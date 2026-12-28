use super::*;

const HOOK: &str = "'/bin/verso' --agent-hook";

fn start() -> Start {
    Start {
        root: "/work".into(),
        resume: None,
        fork: false,
        read_only: false,
        picks: Picks::default(),
        hook: Some(HOOK.into()),
        unchecked: false,
    }
}

/// The request with this method.
fn sent<'a>(messages: &'a [Value], method: &str) -> &'a Value {
    let found = messages.iter().find(|message| message["method"] == method);
    found.unwrap_or_else(|| panic!("no {method} in {messages:?}"))
}

fn answer_to(request: &Value, result: Value) -> Value {
    json!({ "id": request["id"], "result": result })
}

/// Everything up to the request that opens the conversation.
fn greeted(talk: &mut Talk) -> Value {
    let hello = talk.hello();
    let said = talk.read(&answer_to(&hello, json!({}))).answers;
    assert_eq!(said[0]["method"], "initialized");
    let models = json!({ "data": [
        { "id": "big", "model": "big", "displayName": "Big", "description": "", "hidden": false,
          "supportedReasoningEfforts": [{ "reasoningEffort": "low" }, { "reasoningEffort": "high" }] },
        { "id": "tiny", "model": "tiny", "displayName": "Tiny", "description": "", "hidden": false,
          "supportedReasoningEfforts": [{ "reasoningEffort": "low" }] },
        { "id": "secret", "model": "secret", "displayName": "S", "hidden": true },
    ]});
    let early = talk.read(&answer_to(sent(&said, "model/list"), models));
    assert_eq!(early.events, [], "it is not known yet what may be chosen");
    let skills = json!({ "data": [{ "cwd": "/work", "skills": [
        { "name": "tidy", "description": "Tidies up", "path": "/s/tidy", "enabled": true,
          "scope": "user" },
        { "name": "off", "description": "", "path": "/s/off", "enabled": false },
    ]}]});
    talk.read(&answer_to(sent(&said, "skills/list"), skills));
    let hooks = json!({ "data": [{ "cwd": "/work", "hooks": [
        { "source": "project", "command": HOOK, "key": "foreign", "currentHash": "1" },
        { "source": "sessionFlags", "command": "else", "key": "other", "currentHash": "2" },
        { "source": "sessionFlags", "command": HOOK, "key": "own", "currentHash": "3" },
    ]}]});
    let said = talk
        .read(&answer_to(sent(&said, "hooks/list"), hooks))
        .answers;
    said[0].clone()
}

fn opened_with(sandbox: &str) -> Value {
    json!({
        "thread": { "id": "t" }, "model": "big", "reasoningEffort": "high",
        "approvalPolicy": "on-request", "approvalsReviewer": "user",
        "sandbox": { "type": sandbox },
    })
}

fn opened(start: Start) -> Talk {
    let sandbox = match start.read_only {
        true => "readOnly",
        false => "workspaceWrite",
    };
    let mut talk = Talk::new(start);
    let open = greeted(&mut talk);
    talk.read(&answer_to(&open, opened_with(sandbox)));
    talk
}

fn note(method: &str, mut params: Value) -> Value {
    if params["threadId"].is_null() {
        params["threadId"] = json!("t");
    }
    json!({ "method": method, "params": params })
}

fn turn(talk: &mut Talk) {
    talk.read(&note("turn/started", json!({ "turn": { "id": "u" } })));
}

fn completed(status: &str) -> Value {
    note(
        "turn/completed",
        json!({ "turn": { "id": "u", "status": status, "error": { "message": "broken" } } }),
    )
}

#[test]
fn a_chat_is_opened_with_what_was_chosen() {
    let mut talk = Talk::new(Start {
        picks: Picks {
            model: Some("tiny".into()),
            effort: Some("low".into()),
            mode: Some("auto".into()),
        },
        ..start()
    });
    // What is written before that waits.
    assert!(talk.send("hello".into(), Vec::new(), None).is_empty());
    let open = greeted(&mut talk);
    assert_eq!(open["method"], "thread/start");
    let params = &open["params"];
    assert_eq!(params["model"], "tiny");
    assert_eq!(params["config"]["model_reasoning_effort"], "low");
    assert_eq!(params["sandbox"], "workspace-write");
    assert_eq!(params["approvalsReviewer"], "auto_review");
    assert_eq!(params["dynamicTools"][0]["name"], "verso");
    // Verso vouches for its own hook and no other.
    let trusted = json!({ "own": { "trusted_hash": "3" } });
    assert_eq!(params["config"]["hooks.state"], trusted);

    let outcome = talk.read(&answer_to(&open, opened_with("workspaceWrite")));
    let begin = sent(&outcome.answers, "turn/start");
    assert_eq!(begin["params"]["threadId"], "t");
    assert_eq!(begin["params"]["input"][0]["text"], "hello");
    let offer = outcome.events.iter().find_map(|event| match event {
        Event::Offer(offer) => Some(offer),
        _ => None,
    });
    let offer = offer.unwrap();
    let models: Vec<_> = offer.models.iter().map(|model| &model.id[..]).collect();
    assert_eq!(models, ["big", "tiny"]);
    let skills: Vec<_> = offer.skills.iter().map(|skill| &skill.name[..]).collect();
    assert_eq!(skills, ["tidy", "compact", "review"]);
    assert!(offer.modes.iter().all(|mode| !mode.unchecked));
}

#[test]
fn a_chat_that_is_open_elsewhere_is_copied() {
    let mut talk = Talk::new(Start {
        resume: Some("old".into()),
        ..start()
    });
    let open = greeted(&mut talk);
    assert_eq!(open["method"], "thread/resume");
    assert_eq!(open["params"]["dynamicTools"], Value::Null);
    let error = json!({ "message": "thread old already has an active writer" });
    let again = talk.read(&json!({ "id": open["id"], "error": error }));
    assert_eq!(again.fatal, None);
    assert_eq!(again.answers[0]["method"], "thread/fork");
    talk.read(&answer_to(&again.answers[0], opened_with("readOnly")));
    let begun = talk.read(&note("turn/started", json!({ "turn": { "id": "u" } })));
    assert!(matches!(
        &begun.events[..],
        [Event::Started { .. }, Event::Note(_)]
    ));
}

#[test]
fn without_an_account_it_says_what_to_do() {
    let mut talk = Talk::new(start());
    let hello = talk.hello();
    let said = talk.read(&answer_to(&hello, json!({}))).answers;
    let account = json!({ "account": null, "requiresOpenaiAuth": true });
    let outcome = talk.read(&answer_to(sent(&said, "account/read"), account));
    assert!(outcome.fatal.unwrap().contains("codex login"));
}

#[test]
fn commands_are_shown_and_asked_about() {
    let mut talk = opened(start());
    turn(&mut talk);
    let mut item = json!({
        "type": "commandExecution", "id": "c", "cwd": "/work", "status": "inProgress",
        "command": "/usr/bin/zsh -lc 'cargo test'", "commandActions": [],
    });
    let begun = talk.read(&note("item/started", json!({ "item": item })));
    let [Event::Tool(tool)] = &begun.events[..] else {
        panic!("{:?}", begun.events);
    };
    assert_eq!((&tool.name[..], &tool.summary[..]), (SHELL, "cargo test"));

    let asks = |decisions: Value| {
        let mut params = json!({ "itemId": "c", "threadId": "t", "reason": "To be sure" });
        params["command"] = json!("/usr/bin/zsh -lc 'cargo test'");
        params["availableDecisions"] = decisions;
        json!({ "id": 7, "method": "item/commandExecution/requestApproval", "params": params })
    };
    let asked = talk.read(&asks(json!(["accept"])));
    let [Event::Ask(ask)] = &asked.events[..] else {
        panic!("{:?}", asked.events);
    };
    assert_eq!(asked.progress, [Progress::Asks("c".into())]);
    assert_eq!(
        (&ask.detail[..], &ask.always),
        ("To be sure\n\ncargo test", &None)
    );
    let said = |reply| talk_reply(ask, reply);
    assert_eq!(said(Reply::Allow), json!({ "decision": "accept" }));
    assert_eq!(said(Reply::Deny), json!({ "decision": "decline" }));

    item["status"] = json!("failed");
    item["exitCode"] = json!(1);
    item["aggregatedOutput"] = json!("no");
    let done = talk.read(&note("item/completed", json!({ "item": item })));
    let output = "no".to_owned();
    let (id, failed) = ("c".to_owned(), true);
    assert_eq!(done.events, [Event::ToolDone { id, failed, output }]);
    assert_eq!(done.progress, [Progress::Ended("c".into())]);

    let end = talk.read(&completed("failed"));
    assert!(matches!(&end.events[..], [Event::Ended { error: Some(e), .. }] if e == "broken"));
    assert_eq!(end.progress, [Progress::Idle]);
}

fn talk_reply(ask: &Ask, reply: Reply) -> Value {
    let answer = decision(ask, &reply);
    assert_eq!(answer["id"], 7);
    answer["result"].clone()
}

#[test]
fn a_side_chat_only_reads() {
    let mut talk = opened(Start {
        read_only: true,
        resume: Some("main".into()),
        fork: true,
        ..start()
    });
    // Choosing something else does not change that.
    let said = talk.pick(Pick::Mode, "bypassPermissions");
    assert_eq!(said[0]["params"]["sandboxPolicy"], Value::Null);
    let ask = json!({ "itemId": "c", "threadId": "t", "command": "rm x" });
    let refused = talk.read(&json!({
        "id": 7, "method": "item/commandExecution/requestApproval", "params": ask,
    }));
    assert_eq!(refused.events, []);
    assert_eq!(refused.answers[0]["result"]["decision"], "decline");
    let call =
        json!({ "namespace": "verso", "tool": "list_agents", "arguments": {}, "callId": "x" });
    let refused = talk.read(&json!({ "id": 8, "method": "item/tool/call", "params": call }));
    assert_eq!(refused.answers[0]["result"]["success"], false);
}

#[test]
fn agents_are_started_only_if_that_is_allowed() {
    let call = json!({ "id": 7, "method": "item/tool/call", "params": {
        "namespace": "verso", "tool": "start_agent", "callId": "x", "threadId": "t",
        "arguments": { "task": "Do it", "title": "It", "agent": "claude" },
    }});
    let mut talk = opened(start());
    let asked = talk.read(&call);
    let [Event::Ask(ask)] = &asked.events[..] else {
        panic!("{:?}", asked.events);
    };
    let refused = talk.reply(ask, &Reply::Deny);
    assert_eq!(refused.answers[0]["result"]["success"], false);
    let allowed = talk.reply(ask, &Reply::Allow);
    let [Event::Call(wanted)] = &allowed.events[..] else {
        panic!("{:?}", allowed.events);
    };
    assert!(matches!(
        &wanted.wish,
        Wish::Start {
            agent: Some(crate::Agent::Claude),
            ..
        }
    ));
    assert_eq!(outcome(wanted, Ok("Done"))["id"], 7);

    talk.pick(Pick::Mode, "auto");
    assert!(matches!(&talk.read(&call).events[..], [Event::Call(_)]));
}

#[test]
fn a_plan_is_decided_on_before_anything_happens() {
    let mut talk = opened(start());
    let said = talk.pick(Pick::Mode, "plan");
    assert_eq!(said[0]["params"]["collaborationMode"]["mode"], "plan");
    let plan = |talk: &mut Talk| {
        turn(talk);
        let item = json!({ "type": "plan", "id": "p", "text": "1. Do" });
        talk.read(&note("item/completed", json!({ "item": item })));
        let end = talk.read(&completed("completed"));
        let [Event::Tool(_), Event::Ask(ask)] = &end.events[..] else {
            panic!("{:?}", end.events);
        };
        assert_eq!(ask.detail, "1. Do");
        ask.clone()
    };
    let ask = plan(&mut talk);
    let refused = talk.reply(&ask, &Reply::Deny);
    assert!(refused.answers.is_empty());
    assert!(matches!(refused.events.last(), Some(Event::Ended { .. })));

    let ask = plan(&mut talk);
    let agreed = talk.reply(&ask, &Reply::Allow);
    let settings = &sent(&agreed.answers, "thread/settings/update")["params"];
    assert_eq!(settings["collaborationMode"]["mode"], "default");
    // Back to what was allowed before.
    assert_eq!(settings["sandboxPolicy"]["type"], "workspaceWrite");
    sent(&agreed.answers, "turn/start");
}

#[test]
fn subagents_are_followed() {
    let mut talk = opened(start());
    turn(&mut talk);
    let item = json!({
        "type": "subAgentActivity", "id": "s", "kind": "started", "agentThreadId": "h",
        "agentPath": "/root/review_calc",
    });
    let begun = talk.read(&note("item/started", json!({ "item": item })));
    assert!(matches!(
        &begun.events[..],
        [Event::Tool(tool), Event::HelperStarted { about, .. }]
            if tool.name == "Agent" && about == "review calc"
    ));
    let text = json!({ "type": "agentMessage", "id": "m", "text": "Fine" });
    let said = talk.read(&note(
        "item/completed",
        json!({ "threadId": "h", "item": text }),
    ));
    assert!(matches!(&said.events[..], [Event::Helper { step, .. }] if step == "s"));
    let turn = json!({ "threadId": "h", "turn": { "status": "completed" } });
    let done = talk.read(&note("turn/completed", turn));
    // The main agent goes on.
    assert_eq!(done.progress, []);
    assert!(matches!(
        &done.events[..],
        [Event::HelperEnded { .. }, Event::ToolDone { output, .. }] if output == "Fine"
    ));
}

#[test]
fn stopping_works_before_a_turn_has_a_name() {
    let mut talk = opened(start());
    talk.send("go".into(), Vec::new(), None);
    assert!(talk.interrupt().answers.is_empty());
    let begun = talk.read(&note("turn/started", json!({ "turn": { "id": "u" } })));
    assert_eq!(
        sent(&begun.answers, "turn/interrupt")["params"]["turnId"],
        "u"
    );
}

#[test]
fn skills_and_commands_are_used() {
    let mut talk = opened(start());
    let said = talk.send("/tidy the shed".into(), Vec::new(), None);
    let input = &said[0]["params"]["input"];
    assert_eq!(input[0]["text"], "$tidy the shed");
    assert_eq!(
        input[1],
        json!({ "type": "skill", "name": "tidy", "path": "/s/tidy" })
    );
    let said = talk.send("/compact".into(), Vec::new(), None);
    assert_eq!(said[0]["method"], "thread/compact/start");
    // A path is no command.
    let said = talk.send("/etc/hosts is odd".into(), Vec::new(), None);
    assert_eq!(said[0]["params"]["input"][0]["text"], "/etc/hosts is odd");
}

#[test]
fn a_model_gets_no_effort_that_it_does_not_have() {
    let mut talk = opened(start());
    let said = talk.pick(Pick::Model, "tiny");
    assert_eq!(said[0]["params"]["effort"], Value::Null);
}

#[test]
fn the_shell_around_a_command_is_removed() {
    let command = |text: &str| command(&json!({ "command": text }));
    assert_eq!(command(r#"/bin/sh -lc 'echo '\''a'\'''"#), "echo 'a'");
    assert_eq!(
        command(r#"/bin/bash -lc "echo \"$X\" \n""#),
        r#"echo "$X" \n"#
    );
    assert_eq!(command("/bin/bash -lc ls"), "ls");
    // That is more than a shell with one command.
    assert_eq!(command("env -c 'a' b"), "env -c 'a' b");
    assert_eq!(command("git -c x=y log"), "git -c x=y log");
}

#[test]
fn agents_hear_all_the_rules_about_messages() {
    let tools = own_tools();
    let about = tools[0]["description"].as_str().unwrap();
    // Codex does not start with more.
    assert!(!about.is_empty() && about.chars().count() <= 1024);
    let all = tools.to_string();
    for part in letters::INSTRUCTIONS.split("\n") {
        let part = json!(part).to_string();
        assert!(all.contains(part.trim_matches('"')), "{part}");
    }
}

#[test]
fn a_command_can_outlive_its_turn() {
    let mut talk = opened(start());
    turn(&mut talk);
    let mut item = json!({
        "type": "commandExecution", "id": "c", "cwd": "/work", "status": "inProgress",
        "command": "make", "commandActions": [],
    });
    talk.read(&note("item/started", json!({ "item": item })));
    let usage = json!({ "tokenUsage": { "last": { "totalTokens": 5 } } });
    let returned = talk.read(&note("thread/tokenUsage/updated", usage));
    assert_eq!(returned.progress, [Progress::GoesOn("c".into())]);
    let end = talk.read(&completed("completed"));
    assert_eq!(end.progress, [Progress::GoesOn("c".into()), Progress::Idle]);
    assert!(matches!(
        &end.events[..],
        [Event::ToolDone { failed: false, .. }, Event::Ended { .. }]
    ));

    item["status"] = json!("completed");
    item["aggregatedOutput"] = json!("made");
    let done = talk.read(&note("item/completed", json!({ "item": item })));
    assert_eq!(done.progress, [Progress::Ended("c".into())]);
    // It is not shown twice.
    assert!(matches!(&done.events[..], [Event::ToolDone { output, .. }] if output == "made"));
}

#[test]
fn asking_first_leaves_out_what_only_reads() {
    let mut talk = opened(start());
    let ask = |command: &str, more: Value| {
        let mut params = json!({ "itemId": "c", "threadId": "t", "command": command });
        params["commandActions"] = json!([{ "command": "ls" }]);
        params["networkApprovalContext"] = more;
        json!({ "id": 7, "method": "item/commandExecution/requestApproval", "params": params })
    };
    let reads = ask("/usr/bin/zsh -lc \"sed -n '1,9p' a.py\"", Value::Null);
    // Only this mode decides that.
    talk.pick(Pick::Mode, "acceptEdits");
    assert_eq!(talk.read(&reads).answers, [] as [Value; 0]);
    let said = talk.pick(Pick::Mode, "default");
    assert_eq!(said[0]["params"]["approvalPolicy"], "untrusted");
    let outcome = talk.read(&reads);
    if cfg!(windows) {
        // Nobody can tell what PowerShell only reads, so the user is asked.
        assert!(outcome.answers.is_empty());
        assert!(matches!(&outcome.events[..], [Event::Ask(_)]));
    } else {
        assert_eq!(outcome.answers[0]["result"]["decision"], "accept");
    }
    for asked in [
        ask("/usr/bin/zsh -lc 'ls; rm a'", Value::Null),
        ask("rm a", Value::Null),
        ask("env -c 'ls'", Value::Null),
        ask("/usr/bin/zsh -lc ls", json!({ "host": "example.com" })),
    ] {
        let outcome = talk.read(&asked);
        assert!(outcome.answers.is_empty(), "{asked}");
        assert!(matches!(&outcome.events[..], [Event::Ask(_)]));
    }
}

#[test]
fn only_choosing_a_mode_changes_what_is_allowed() {
    // The user has set Codex to something that no mode covers.
    let mut set = opened_with("readOnly");
    set["approvalPolicy"] = json!("never");
    let mut talk = Talk::new(start());
    let open = greeted(&mut talk);
    let events = talk.read(&answer_to(&open, set)).events;
    let mode = Some(READS.to_owned());
    assert!(matches!(&events[0], Event::Using { mode: m, .. } if *m == mode));
    let offers = |event: &Event| matches!(event, Event::Offer(o) if o.mode(READS).is_some());
    assert!(events.iter().any(offers));
    for (pick, value) in [(Pick::Effort, "low"), (Pick::Model, "tiny")] {
        let said = talk.pick(pick, value);
        for name in ["sandboxPolicy", "approvalPolicy", "approvalsReviewer"] {
            assert_eq!(said[0]["params"][name], Value::Null, "{name}");
        }
    }

    // It is the same again after a plan.
    talk.pick(Pick::Mode, "plan");
    let ask = Ask {
        tool: PLAN_TOOL.into(),
        ..Ask::default()
    };
    let agreed = talk.reply(&ask, &Reply::Allow);
    let settings = &sent(&agreed.answers, "thread/settings/update")["params"];
    assert_eq!(settings["sandboxPolicy"]["type"], "readOnly");
    assert_eq!(settings["approvalPolicy"], "never");
    let picks = Picks {
        mode,
        ..Picks::default()
    };
    assert_eq!(crate::claude::picked(&picks), ["--permission-mode=default"]);
}

#[test]
fn own_folders_and_network_are_kept() {
    let mut set = opened_with("workspaceWrite");
    set["sandbox"]["writableRoots"] = json!(["/cache"]);
    set["sandbox"]["networkAccess"] = json!(true);
    let sandbox = set["sandbox"].clone();
    let mut talk = Talk::new(start());
    let open = greeted(&mut talk);
    talk.read(&answer_to(&open, set));
    let said = talk.pick(Pick::Mode, "auto");
    assert_eq!(said[0]["params"]["sandboxPolicy"], sandbox);
}

#[test]
fn a_side_chat_that_may_change_things_asks_first() {
    let mut talk = opened(Start {
        read_only: true,
        ..start()
    });
    let said = talk.allow_changes();
    assert_eq!(said[0]["params"]["approvalPolicy"], "untrusted");
    assert_eq!(said[0]["params"]["sandboxPolicy"]["type"], "workspaceWrite");
}

#[test]
fn skills_can_be_known_before_the_models() {
    let mut talk = Talk::new(start());
    let hello = talk.hello();
    let said = talk.read(&answer_to(&hello, json!({}))).answers;
    let skills = json!({ "data": [{ "skills": [
        { "name": "tidy", "description": "Tidies up", "path": "/s/tidy", "enabled": true },
    ]}]});
    talk.read(&answer_to(sent(&said, "skills/list"), skills));
    talk.read(&answer_to(sent(&said, "model/list"), json!({ "data": [] })));
    let open = talk
        .read(&answer_to(sent(&said, "hooks/list"), json!({})))
        .answers;
    let events = talk
        .read(&answer_to(&open[0], opened_with("readOnly")))
        .events;
    let Some(Event::Offer(offer)) = events.last() else {
        panic!("{events:?}");
    };
    let skills = offer.skills.iter();
    let skills: Vec<_> = skills
        .map(|s| (&s.name[..], &s.about[..], s.builtin))
        .collect();
    assert_eq!(skills[0], ("tidy", "Tidies up", false));
    assert_eq!(
        (skills[1].0, skills[2].0, skills[2].2),
        ("compact", "review", true)
    );
}
