use crate::text::{Encoding, Text};
use crate::{Cancel, Error, Result, ServerConfig, transport, uri};
use lsp_types::notification::{self, Notification};
use lsp_types::request::{self, Request};
use lsp_types::{
    ClientCapabilities, GeneralClientCapabilities, InitializeParams, OneOf, PositionEncodingKind,
    ServerCapabilities, Uri, WindowClientCapabilities, WorkspaceClientCapabilities,
    WorkspaceFolder,
};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use verso_core::background_command;

const START_LIMIT: Duration = Duration::from_secs(60);
const STOP_LIMIT: Duration = Duration::from_secs(3);
/// How often a waiting thread checks whether it was cancelled.
const POLL: Duration = Duration::from_millis(25);
/// How long a pause between pieces of reported work may last.
const QUIET: Duration = Duration::from_millis(500);
const STDERR_LINES: usize = 20;

/// The queries a server can answer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Capabilities {
    pub definition: bool,
    pub references: bool,
    pub symbols: bool,
    pub callers: bool,
}

/// Work a server says it is doing, such as indexing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Progress {
    pub title: String,
    pub message: Option<String>,
    pub percentage: Option<u64>,
}

/// A running language server.
///
/// Dropping a client ends the server at once. Prefer [`Client::shutdown`],
/// which lets the server save its state.
pub struct Client {
    pub(crate) shared: Arc<Shared>,
    child: Option<Child>,
}

/// State shared by the client, its documents and the thread reading replies.
pub(crate) struct Shared {
    config: ServerConfig,
    /// Messages for the writer thread, or `None` once the client has closed.
    outgoing: Mutex<Option<Sender<Value>>>,
    waiting: Mutex<Waiting>,
    next_id: AtomicI64,
    /// Counts edits, so that answers about older text can be rejected.
    edits: AtomicU64,
    documents: Mutex<HashMap<PathBuf, OpenDocument>>,
    activity: Mutex<Activity>,
    stderr: Mutex<VecDeque<String>>,
    negotiated: OnceLock<(Capabilities, Encoding)>,
}

#[derive(Default)]
struct Waiting {
    replies: HashMap<i64, Sender<Result<Value, ServerError>>>,
    /// Why the server can no longer reply.
    stopped: Option<String>,
}

struct ServerError {
    code: i64,
    message: String,
}

struct OpenDocument {
    version: i32,
    text: Arc<Text>,
}

struct Activity {
    active: HashMap<String, Progress>,
    /// The server's own statement that it has finished loading, if it makes
    /// one through the `experimental/serverStatus` extension.
    quiescent: Option<bool>,
    /// Whether the server has reported any work yet.
    worked: bool,
    changed: Instant,
}

impl Client {
    /// Starts a server for the project at `root`, which must be absolute.
    pub fn start(config: &ServerConfig, root: &Path) -> Result<Self> {
        let mut child = background_command(&config.command)
            .args(&config.args)
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|source| Error::Start {
                command: config.command.clone(),
                source,
            })?;
        let input = child.stdin.take().expect("stdin was requested");
        let output = child.stdout.take().expect("stdout was requested");
        let stderr = child.stderr.take().expect("stderr was requested");
        let mut client = Self::connect(config, output, input);
        client.child = Some(child);
        let shared = client.shared.clone();
        thread::spawn(move || shared.collect_stderr(stderr));
        client.initialize(root)?;
        Ok(client)
    }

    /// Attaches to a server's streams without initializing it.
    pub(crate) fn connect(
        config: &ServerConfig,
        output: impl Read + Send + 'static,
        mut input: impl Write + Send + 'static,
    ) -> Self {
        let (outgoing, messages) = mpsc::channel();
        let shared = Arc::new(Shared {
            config: config.clone(),
            outgoing: Mutex::new(Some(outgoing)),
            waiting: Mutex::default(),
            next_id: AtomicI64::new(0),
            edits: AtomicU64::new(0),
            documents: Mutex::default(),
            activity: Mutex::new(Activity {
                active: HashMap::new(),
                quiescent: None,
                worked: false,
                changed: Instant::now(),
            }),
            stderr: Mutex::default(),
            negotiated: OnceLock::new(),
        });
        // Writing has its own thread because a busy server may stop reading,
        // and callers must not block on a full pipe.
        thread::spawn(move || {
            for message in messages {
                if transport::write(&mut input, &message).is_err() {
                    break;
                }
            }
        });
        let reader = shared.clone();
        thread::spawn(move || reader.read_messages(BufReader::new(output)));
        Self {
            shared,
            child: None,
        }
    }

    pub(crate) fn initialize(&self, root: &Path) -> Result<()> {
        let uri = uri::from_path(root).ok_or_else(|| Error::RelativePath(root.into()))?;
        let name = root.file_name().unwrap_or(root.as_os_str());
        #[allow(deprecated, reason = "older servers read only root_uri")]
        let params = InitializeParams {
            process_id: Some(std::process::id()),
            root_uri: Some(uri.clone()),
            workspace_folders: Some(vec![WorkspaceFolder {
                uri,
                name: name.to_string_lossy().into_owned(),
            }]),
            initialization_options: self.shared.config.initialization_options.clone(),
            capabilities: client_capabilities(),
            ..InitializeParams::default()
        };
        let reply = self
            .shared
            .request::<request::Initialize>(params, &Cancel::after(START_LIMIT))?;
        let encoding = Encoding::negotiated(reply.capabilities.position_encoding.as_ref());
        let _ = self
            .shared
            .negotiated
            .set((Capabilities::from(&reply.capabilities), encoding));
        self.shared
            .notify::<notification::Initialized>(lsp_types::InitializedParams {});
        Ok(())
    }

    pub fn capabilities(&self) -> Capabilities {
        self.shared.negotiated().0
    }

    /// Work in progress, for display.
    pub fn activity(&self) -> Vec<Progress> {
        lock(&self.shared.activity)
            .active
            .values()
            .cloned()
            .collect()
    }

    /// Waits until the server appears to have loaded the project.
    ///
    /// LSP has no standard signal for this. Servers that announce it are
    /// believed. Others count as ready once their reported work is done, or
    /// after [`ServerConfig::settle_ms`] without any. Before then, answers may
    /// be incomplete.
    pub fn wait_until_ready(&self, cancel: &Cancel) -> Result<()> {
        loop {
            if let Some(reason) = &lock(&self.shared.waiting).stopped {
                return Err(Error::Stopped(reason.clone()));
            }
            if self.is_ready() {
                return Ok(());
            }
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            thread::sleep(POLL);
        }
    }

    /// Whether the server is for files like this one.
    pub fn knows(&self, path: &Path) -> bool {
        self.shared.config.language_of(path).is_some()
    }

    /// Whether the project appears to be loaded, without waiting.
    pub fn is_ready(&self) -> bool {
        let settle = Duration::from_millis(self.shared.config.settle_ms);
        lock(&self.shared.activity).is_ready(settle)
    }

    /// Gives the server a document's text, which then takes precedence over
    /// the file on disk until the returned [`Document`] is dropped.
    pub fn open(&self, path: &Path, text: String) -> Result<Document> {
        let path = uri::normalize(path.into());
        let uri = uri::from_path(&path).ok_or_else(|| Error::RelativePath(path.clone()))?;
        let language = self
            .shared
            .config
            .language_of(&path)
            .ok_or_else(|| Error::UnknownLanguage(path.clone()))?;
        // Notify while holding the lock, so the server sees changes to a
        // document in the order they were made.
        let mut documents = lock(&self.shared.documents);
        if documents.contains_key(&path) {
            return Err(Error::AlreadyOpen(path));
        }
        self.shared.notify::<notification::DidOpenTextDocument>(
            lsp_types::DidOpenTextDocumentParams {
                text_document: lsp_types::TextDocumentItem::new(
                    uri.clone(),
                    language.to_owned(),
                    0,
                    text.clone(),
                ),
            },
        );
        let open = OpenDocument {
            version: 0,
            text: Arc::new(Text::new(text.into_bytes())),
        };
        documents.insert(path.clone(), open);
        Ok(Document {
            shared: self.shared.clone(),
            path,
            uri,
        })
    }

    /// Asks the server to save its state and exit, and ends it if it does not
    /// do so within a few seconds.
    pub fn shutdown(mut self) {
        let limit = Cancel::after(STOP_LIMIT);
        // A server that fails to answer is ended below all the same.
        let _ = self.shared.request::<request::Shutdown>((), &limit);
        self.shared.notify::<notification::Exit>(());
        lock(&self.shared.outgoing).take();
        if let Some(child) = &mut self.child {
            while !limit.is_cancelled() && matches!(child.try_wait(), Ok(None)) {
                thread::sleep(POLL);
            }
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        lock(&self.shared.outgoing).take();
        if let Some(child) = &mut self.child {
            // Both fail harmlessly if the server has already exited.
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// A document the server has open. Dropping it closes the document.
pub struct Document {
    pub(crate) shared: Arc<Shared>,
    path: PathBuf,
    pub(crate) uri: Uri,
}

impl Document {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Replaces the document's text. Queries still waiting for an answer about
    /// the old text fail with [`Error::Outdated`].
    pub fn replace(&self, text: String) {
        let mut documents = lock(&self.shared.documents);
        let Some(document) = documents.get_mut(&self.path) else {
            return;
        };
        document.version += 1;
        document.text = Arc::new(Text::new(text.clone().into_bytes()));
        self.shared.edits.fetch_add(1, Ordering::SeqCst);
        self.shared.notify::<notification::DidChangeTextDocument>(
            lsp_types::DidChangeTextDocumentParams {
                text_document: lsp_types::VersionedTextDocumentIdentifier::new(
                    self.uri.clone(),
                    document.version,
                ),
                content_changes: vec![lsp_types::TextDocumentContentChangeEvent {
                    range: None,
                    range_length: None,
                    text,
                }],
            },
        );
    }
}

impl Drop for Document {
    fn drop(&mut self) {
        let mut documents = lock(&self.shared.documents);
        documents.remove(&self.path);
        self.shared.notify::<notification::DidCloseTextDocument>(
            lsp_types::DidCloseTextDocumentParams {
                text_document: lsp_types::TextDocumentIdentifier::new(self.uri.clone()),
            },
        );
    }
}

impl Shared {
    pub(crate) fn negotiated(&self) -> (Capabilities, Encoding) {
        let default = (Capabilities::default(), Encoding::Utf16);
        self.negotiated.get().copied().unwrap_or(default)
    }

    pub(crate) fn edits(&self) -> u64 {
        self.edits.load(Ordering::SeqCst)
    }

    pub(crate) fn open_text(&self, path: &Path) -> Option<Arc<Text>> {
        lock(&self.documents).get(path).map(|d| d.text.clone())
    }

    pub(crate) fn request<R: Request>(
        &self,
        params: R::Params,
        cancel: &Cancel,
    ) -> Result<R::Result> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (reply, replies) = mpsc::channel();
        {
            let mut waiting = lock(&self.waiting);
            if let Some(reason) = &waiting.stopped {
                return Err(Error::Stopped(reason.clone()));
            }
            waiting.replies.insert(id, reply);
        }
        self.send(message::<R::Params>(R::METHOD, params, Some(id)));
        let reply = loop {
            match replies.recv_timeout(POLL) {
                Ok(reply) => break reply,
                Err(RecvTimeoutError::Timeout) if cancel.is_cancelled() => {
                    lock(&self.waiting).replies.remove(&id);
                    self.notify::<notification::Cancel>(lsp_types::CancelParams {
                        id: lsp_types::NumberOrString::Number(id as i32),
                    });
                    return Err(Error::Cancelled);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    let reason = lock(&self.waiting).stopped.clone();
                    return Err(Error::Stopped(reason.unwrap_or_default()));
                }
            }
        };
        match reply {
            Ok(value) => serde_json::from_value(value).map_err(|source| Error::Reply {
                method: R::METHOD,
                source,
            }),
            // ServerCancelled and ContentModified.
            Err(ServerError {
                code: -32802 | -32801,
                ..
            }) => Err(Error::Outdated),
            Err(ServerError { code, message }) => Err(Error::Server {
                method: R::METHOD,
                code,
                message,
            }),
        }
    }

    pub(crate) fn notify<N: Notification>(&self, params: N::Params) {
        self.send(message::<N::Params>(N::METHOD, params, None));
    }

    /// Queues a message. If the server has gone, waiting requests learn of it
    /// from the reader thread.
    fn send(&self, message: Value) {
        if let Some(outgoing) = &*lock(&self.outgoing) {
            let _ = outgoing.send(message);
        }
    }

    fn read_messages(&self, mut output: impl BufRead) {
        let problem = loop {
            match transport::read(&mut output) {
                Ok(Some(message)) => self.receive(message),
                Ok(None) => break None,
                Err(error) => break Some(error.to_string()),
            }
        };
        let reason = problem.unwrap_or_else(|| {
            // Its last words may still be on their way.
            thread::sleep(POLL);
            let stderr = lock(&self.stderr);
            match stderr.is_empty() {
                true => "it closed the connection".to_owned(),
                false => Vec::from_iter(stderr.iter().cloned()).join("\n"),
            }
        });
        let mut waiting = lock(&self.waiting);
        waiting.stopped = Some(reason);
        waiting.replies.clear();
    }

    fn receive(&self, mut message: Value) {
        let id = message.get("id").cloned();
        let params = message.get_mut("params").map(Value::take);
        match (message.get("method").and_then(Value::as_str), id) {
            (Some(method), Some(id)) => {
                let reply = match self.answer(method, params.unwrap_or_default()) {
                    Some(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
                    None => json!({"jsonrpc": "2.0", "id": id, "error": {
                        "code": -32601, "message": format!("{method} is not supported"),
                    }}),
                };
                self.send(reply);
            }
            (Some(method), None) => {
                self.observe(method, &params.unwrap_or_default());
            }
            (None, Some(id)) => {
                let reply = match message.get_mut("error").map(Value::take) {
                    Some(error) => Err(ServerError {
                        code: error["code"].as_i64().unwrap_or_default(),
                        message: error["message"].as_str().unwrap_or_default().to_owned(),
                    }),
                    None => Ok(message["result"].take()),
                };
                let sender = id
                    .as_i64()
                    .and_then(|id| lock(&self.waiting).replies.remove(&id));
                // Replies to cancelled requests have no one waiting.
                if let Some(sender) = sender {
                    let _ = sender.send(reply);
                }
            }
            (None, None) => {}
        }
    }

    /// Answers a request from the server, or `None` if it is not supported.
    fn answer(&self, method: &str, params: Value) -> Option<Value> {
        match method {
            request::WorkspaceConfiguration::METHOD => {
                let items = params["items"].as_array()?;
                let section = |item: &Value| self.config.section(item["section"].as_str());
                Some(items.iter().map(section).collect())
            }
            request::WorkDoneProgressCreate::METHOD
            | request::RegisterCapability::METHOD
            | request::UnregisterCapability::METHOD => Some(Value::Null),
            _ => None,
        }
    }

    fn observe(&self, method: &str, params: &Value) {
        let mut activity = lock(&self.activity);
        match method {
            notification::Progress::METHOD => {
                activity.progress(&params["token"], &params["value"]);
            }
            "experimental/serverStatus" => activity.quiescent = params["quiescent"].as_bool(),
            _ => return,
        }
        activity.changed = Instant::now();
    }

    /// Keeps the end of the server's log to explain an unexpected exit.
    fn collect_stderr(&self, stderr: impl Read) {
        for line in BufReader::new(stderr).split(b'\n').map_while(Result::ok) {
            let mut lines = lock(&self.stderr);
            if lines.len() == STDERR_LINES {
                lines.pop_front();
            }
            lines.push_back(String::from_utf8_lossy(&line).trim_end().to_owned());
        }
    }
}

impl Activity {
    fn progress(&mut self, token: &Value, value: &Value) {
        let token = token.to_string();
        let text = |key: &str| value[key].as_str().map(str::to_owned);
        match value["kind"].as_str() {
            Some("begin") => {
                let progress = Progress {
                    title: text("title").unwrap_or_default(),
                    message: text("message"),
                    percentage: value["percentage"].as_u64(),
                };
                self.active.insert(token, progress);
                self.worked = true;
            }
            Some("report") => {
                if let Some(progress) = self.active.get_mut(&token) {
                    // Omitted fields keep their previous value.
                    progress.message = text("message").or(progress.message.take());
                    progress.percentage = value["percentage"].as_u64().or(progress.percentage);
                }
            }
            Some("end") => {
                self.active.remove(&token);
            }
            _ => {}
        }
    }

    fn is_ready(&self, settle: Duration) -> bool {
        let quiet = if self.worked { QUIET } else { settle };
        self.quiescent
            .unwrap_or_else(|| self.active.is_empty() && self.changed.elapsed() >= quiet)
    }
}

impl From<&ServerCapabilities> for Capabilities {
    fn from(server: &ServerCapabilities) -> Self {
        fn enabled<T>(option: &Option<OneOf<bool, T>>) -> bool {
            !matches!(option, None | Some(OneOf::Left(false)))
        }
        use lsp_types::CallHierarchyServerCapability as CallHierarchy;
        Self {
            definition: enabled(&server.definition_provider),
            references: enabled(&server.references_provider),
            symbols: enabled(&server.workspace_symbol_provider),
            callers: !matches!(
                server.call_hierarchy_provider,
                None | Some(CallHierarchy::Simple(false))
            ),
        }
    }
}

fn client_capabilities() -> ClientCapabilities {
    ClientCapabilities {
        general: Some(GeneralClientCapabilities {
            // UTF-8 comes first because it needs no conversion.
            position_encodings: Some(vec![
                PositionEncodingKind::UTF8,
                PositionEncodingKind::UTF16,
            ]),
            ..GeneralClientCapabilities::default()
        }),
        window: Some(WindowClientCapabilities {
            work_done_progress: Some(true),
            ..WindowClientCapabilities::default()
        }),
        workspace: Some(WorkspaceClientCapabilities {
            configuration: Some(true),
            workspace_folders: Some(true),
            ..WorkspaceClientCapabilities::default()
        }),
        experimental: Some(json!({"serverStatusNotification": true})),
        ..ClientCapabilities::default()
    }
}

fn message<P: serde::Serialize>(method: &str, params: P, id: Option<i64>) -> Value {
    let params = serde_json::to_value(params).expect("LSP parameters are valid JSON");
    let mut message = json!({"jsonrpc": "2.0", "method": method});
    // JSON-RPC does not allow null parameters, only absent ones.
    if !params.is_null() {
        message["params"] = params;
    }
    if let Some(id) = id {
        message["id"] = id.into();
    }
    message
}

/// Locks a mutex even if another thread panicked while holding it. Every
/// critical section here leaves its data usable.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests;
