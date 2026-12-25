//! Drives the client against a scripted server over in-memory pipes.

use super::*;
use crate::{Servers, SymbolKind};
use std::io::{PipeReader, PipeWriter, pipe};

struct FakeServer {
    input: BufReader<PipeReader>,
    output: PipeWriter,
}

impl FakeServer {
    /// Returns the next message, which must use `method`.
    fn expect(&mut self, method: &str) -> Value {
        let message = transport::read(&mut self.input).unwrap().unwrap();
        assert_eq!(message["method"], method, "{message}");
        message
    }

    fn send(&mut self, message: Value) {
        transport::write(&mut self.output, &message).unwrap();
    }

    fn reply(&mut self, request: &Value, result: Value) {
        self.send(json!({"jsonrpc": "2.0", "id": request["id"], "result": result}));
    }

    fn initialize(&mut self, capabilities: Value) {
        let request = self.expect("initialize");
        self.reply(&request, json!({"capabilities": capabilities}));
        self.expect("initialized");
    }
}

/// Runs `client` against `server`, with a project directory for both.
fn session(
    server: impl FnOnce(&mut FakeServer, &Path) + Send,
    client: impl FnOnce(&Client, &Path),
) {
    let dir = tempfile::tempdir().unwrap();
    let (server_input, client_output) = pipe().unwrap();
    let (client_input, server_output) = pipe().unwrap();
    let config = Servers::builtin().named("rust-analyzer").unwrap().clone();
    thread::scope(|scope| {
        let root = dir.path();
        scope.spawn(move || {
            let mut fake = FakeServer {
                input: BufReader::new(server_input),
                output: server_output,
            };
            server(&mut fake, root);
        });
        let connection = Client::connect(&config, client_input, client_output);
        connection.initialize(root).unwrap();
        client(&connection, root);
    });
}

fn file_uri(path: &Path) -> String {
    uri::from_path(path).unwrap().as_str().to_owned()
}

fn range(line: u32, start: u32, end: u32) -> Value {
    json!({"start": {"line": line, "character": start}, "end": {"line": line, "character": end}})
}

#[test]
fn locations_use_open_text_then_disk_and_report_the_rest() {
    session(
        |server, root| {
            server.initialize(json!({"referencesProvider": true}));
            server.expect("textDocument/didOpen");
            let request = server.expect("textDocument/references");
            // `x` follows an emoji, which is two UTF-16 units.
            assert_eq!(
                request["params"]["position"],
                json!({"line": 0, "character": 2})
            );
            let location =
                |name: &str, range| json!({"uri": file_uri(&root.join(name)), "range": range});
            server.reply(
                &request,
                json!([
                    location("open.rs", range(0, 2, 3)),
                    location("disk.rs", range(1, 0, 2)),
                    location("missing.rs", range(0, 0, 1)),
                    location("disk.rs", range(9, 0, 1)),
                    {"uri": "generated:macro", "range": range(0, 0, 1)},
                ]),
            );
            server.expect("textDocument/didClose");
        },
        |client, root| {
            std::fs::write(root.join("open.rs"), "stale").unwrap();
            std::fs::write(root.join("disk.rs"), "a\nbc\n").unwrap();
            let path = root.join("open.rs");
            let document = client.open(&path, "😀x".into()).unwrap();
            assert!(matches!(
                client.open(&path, String::new()),
                Err(Error::AlreadyOpen(_))
            ));
            let answer = document.references(4, &Cancel::new()).unwrap();
            let found: Vec<_> = answer
                .found
                .iter()
                .map(|l| {
                    (
                        l.path.file_name().unwrap().to_str().unwrap(),
                        l.bytes.clone(),
                    )
                })
                .collect();
            assert_eq!(found, [("open.rs", 4..5), ("disk.rs", 2..4)]);
            assert_eq!(answer.skipped.len(), 3);
        },
    );
}

#[test]
fn answers_are_rejected_after_an_edit() {
    let (asked, when_asked) = mpsc::channel();
    session(
        move |server, _| {
            server.initialize(json!({"definitionProvider": true}));
            server.expect("textDocument/didOpen");
            let request = server.expect("textDocument/definition");
            asked.send(()).unwrap();
            let change = server.expect("textDocument/didChange");
            assert_eq!(change["params"]["textDocument"]["version"], 1);
            server.reply(&request, Value::Null);
        },
        |client, root| {
            let document = client.open(&root.join("a.rs"), "a".into()).unwrap();
            thread::scope(|scope| {
                let query = scope.spawn(|| document.definition(0, &Cancel::new()));
                when_asked.recv().unwrap();
                document.replace("b".into());
                assert!(matches!(query.join().unwrap(), Err(Error::Outdated)));
            });
        },
    );
}

#[test]
fn cancelling_tells_the_server_and_ignores_its_late_reply() {
    session(
        |server, root| {
            server.initialize(json!({"workspaceSymbolProvider": true}));
            let first = server.expect("workspace/symbol");
            let cancel = server.expect("$/cancelRequest");
            assert_eq!(cancel["params"]["id"], first["id"]);
            server.reply(&first, json!([]));
            let second = server.expect("workspace/symbol");
            server.reply(
                &second,
                json!([{"name": "Mesh", "kind": 5, "location": {
                    "uri": file_uri(&root.join("a.rs")), "range": range(0, 0, 4),
                }}]),
            );
        },
        |client, root| {
            std::fs::write(root.join("a.rs"), "Mesh").unwrap();
            let limit = Cancel::after(Duration::from_millis(50));
            assert!(matches!(client.symbols("x", &limit), Err(Error::Cancelled)));
            let answer = client.symbols("Mesh", &Cancel::new()).unwrap();
            assert_eq!(answer.found[0].kind, SymbolKind::Type);
            assert_eq!(answer.found[0].location.bytes, 0..4);
        },
    );
}

#[test]
fn a_server_that_exits_fails_current_and_later_requests() {
    session(
        |server, _| {
            server.initialize(json!({"workspaceSymbolProvider": true}));
            server.expect("workspace/symbol");
        },
        |client, _| {
            for _ in 0..2 {
                let result = client.symbols("x", &Cancel::new());
                assert!(matches!(result, Err(Error::Stopped(_))));
            }
        },
    );
}

#[test]
fn unsupported_queries_never_reach_the_server() {
    session(
        |server, _| {
            server.initialize(json!({"definitionProvider": false}));
            assert!(transport::read(&mut server.input).unwrap().is_none());
        },
        |client, _| {
            assert_eq!(client.capabilities(), Capabilities::default());
            let result = client.symbols("x", &Cancel::new());
            assert!(matches!(result, Err(Error::Unsupported(_))));
            // Closing the connection is what lets the server finish.
            lock(&client.shared.outgoing).take();
        },
    );
}

#[test]
fn server_requests_are_answered_and_progress_decides_readiness() {
    let (checked, when_checked) = mpsc::channel::<()>();
    session(
        move |server, _| {
            server.initialize(json!({}));
            server.send(
                json!({"jsonrpc": "2.0", "id": "a", "method": "workspace/configuration",
                "params": {"items": [{"section": "missing"}, {}]}}),
            );
            let reply = transport::read(&mut server.input).unwrap().unwrap();
            assert_eq!(
                reply,
                json!({"jsonrpc": "2.0", "id": "a", "result": [null, null]})
            );
            server.send(json!({"jsonrpc": "2.0", "id": 0, "method": "workspace/applyEdit"}));
            let reply = transport::read(&mut server.input).unwrap().unwrap();
            assert_eq!(reply["error"]["code"], -32601);

            let progress = |value| {
                json!({"jsonrpc": "2.0", "method": "$/progress",
                    "params": {"token": 1, "value": value}})
            };
            server.send(progress(json!({"kind": "begin", "title": "Indexing"})));
            server.send(progress(json!({"kind": "report", "percentage": 40})));
            when_checked.recv().unwrap();
            server.send(progress(json!({"kind": "end"})));
            when_checked.recv().unwrap();
        },
        |client, _| {
            let limit = Cancel::after(QUIET * 2);
            assert!(matches!(
                client.wait_until_ready(&limit),
                Err(Error::Cancelled)
            ));
            let expected = Progress {
                title: "Indexing".into(),
                message: None,
                percentage: Some(40),
            };
            assert_eq!(client.activity(), [expected]);
            checked.send(()).unwrap();
            client.wait_until_ready(&Cancel::new()).unwrap();
            checked.send(()).unwrap();
        },
    );
}

#[test]
fn silence_means_ready_only_after_the_server_had_time_to_start_work() {
    let settle = Duration::from_secs(60);
    let mut activity = Activity {
        active: HashMap::new(),
        quiescent: None,
        worked: false,
        changed: Instant::now().checked_sub(QUIET).unwrap(),
    };
    assert!(!activity.is_ready(settle), "work may not have started");
    activity.progress(&json!(1), &json!({"kind": "begin", "title": "Indexing"}));
    assert!(!activity.is_ready(settle), "work is in progress");
    activity.progress(&json!(1), &json!({"kind": "end"}));
    assert!(activity.is_ready(settle), "work is done");
    activity.quiescent = Some(false);
    assert!(!activity.is_ready(settle), "the server says otherwise");
}
