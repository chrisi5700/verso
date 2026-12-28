//! Uses the debuggers of this computer, and a scripted one for what those do
//! not do on purpose. Those that are missing are skipped.

use super::*;
use crate::{Debuggers, Row, RowKind, Wanted, rows};
use std::io::BufReader;
use std::net::TcpListener;
use std::process::Stdio;
use verso_core::framed;

#[derive(Default)]
struct TestHost {
    output: Mutex<String>,
}

impl Host for TestHost {
    fn changed(&self) {}

    fn output(&self, text: &str) {
        lock(&self.output).push_str(text);
    }

    fn run_in_terminal(&self, mut command: Command) -> Result<Option<u32>, String> {
        command.stdin(Stdio::null()).stdout(Stdio::null());
        command.stderr(Stdio::null());
        let mut child = command.spawn().map_err(|error| error.to_string())?;
        let id = child.id();
        thread::spawn(move || child.wait());
        Ok(Some(id))
    }

    fn terminal(&self) -> Option<PathBuf> {
        None
    }

    fn said(&self) -> Vec<String> {
        lock(&self.output).lines().map(str::to_owned).collect()
    }
}

fn wait(session: &Session, what: &str, done: impl Fn(&State) -> bool) {
    let until = Instant::now() + Duration::from_secs(40);
    while !done(&session.state()) {
        if Instant::now() > until {
            panic!("no {what}: {:#?}\n{}", session.state(), session.log());
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn wait_stop(session: &Session, after: u64) -> u64 {
    wait(session, "stop", |s| s.is_stopped() && s.version > after);
    session.state().version
}

type Ran = thread::JoinHandle<Result<Option<i64>, String>>;

fn start(debugger: &Debugger, target: Target, project: &Path, marks: Marks) -> (Session, Ran) {
    let setup = Setup {
        debugger: debugger.clone(),
        target,
        project: project.to_owned(),
        folder: project.to_owned(),
        marks,
    };
    let session = Session::new(setup, Arc::new(TestHost::default()));
    let running = session.clone();
    (session, thread::spawn(move || running.run()))
}

fn launch(program: &Path) -> Target {
    Target::Launch {
        program: program.display().to_string(),
        module: None,
        arguments: vec!["two words".into()],
        folder: program.parent().unwrap().to_owned(),
        environment: BTreeMap::from([("GIVEN".into(), "yes".into())]),
    }
}

fn row<'a>(rows: &'a [Row], name: &str) -> &'a Row {
    let found = rows.iter().find(|row| row.variable.name == name);
    found.unwrap_or_else(|| panic!("no {name} in {rows:#?}"))
}

/// The number of the line with this text, starting at zero.
fn at(text: &str, what: &str) -> usize {
    text.lines().position(|line| line.contains(what)).unwrap()
}

const RUST: &str = r#"struct Point { x: i32, list: Vec<i32> }
fn add(a: i32, b: i32) -> i32 {
    let sum = a + b; // here
    sum
}
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut point = Point { x: args.len() as i32, list: (0..250).collect() };
    for n in 0..3 {
        point.x = add(point.x, n); // call
    }
    if std::env::var("GIVEN").is_ok() && std::env::var("PATH").is_ok() { // check
        panic!("oh no");
    }
}
"#;

const CPP: &str = r#"#include <stdexcept>
struct Point { int x; int list[250]; };
int add(int a, int b) {
    int sum = a + b; // here
    return sum;
}
int main(int count, char**) {
    Point point{count, {}};
    for (int n = 0; n < 3; n++) {
        point.x = add(point.x, n); // call
    }
    point.list[0] = 1; // check
    throw std::runtime_error("oh no");
}
"#;

fn debug(name: &str) {
    let all = Debuggers::builtin();
    let debugger = all.named(name).unwrap();
    let rust = debugger.languages[0] == "rust";
    let folder = tempfile::tempdir().unwrap();
    let folder = dunce::canonicalize(folder.path()).unwrap();
    std::fs::create_dir_all(&folder).unwrap();
    let (compiler, file, text) = match rust {
        true => ("rustc", "main.rs", RUST),
        false if cfg!(windows) => ("clang++", "main.cpp", CPP),
        false => ("c++", "main.cpp", CPP),
    };
    let source = folder.join(file);
    std::fs::write(&source, text).unwrap();
    let program = folder.join("program");
    let mut compile = Command::new(compiler);
    compile
        .args(["-g", "-o"])
        .arg(&program)
        .arg(&source)
        .current_dir(&folder);
    let compiled = compile.output().is_ok_and(|output| output.status.success());
    if !compiled || debugger.installed(&folder).is_err() {
        eprintln!("{name} or {compiler} does not work here");
        return;
    }

    let mut marks = Marks::default();
    let here = At::Line {
        path: source.clone(),
        line: at(text, "// here"),
    };
    let id = marks.add(here);
    marks.get_mut(id).unwrap().condition = "b == 1".into();
    let (session, ran) = start(debugger, launch(&program), &folder, marks.clone());
    let version = wait_stop(&session, 0);
    {
        let state = session.state();
        assert_eq!(state.stop.as_ref().unwrap().title, "Breakpoint");
        assert!(state.accepted[&id].good, "{:?}", state.accepted);
        let frame = state.current_frame().unwrap();
        assert!(frame.own && frame.name.contains("add"), "{frame:?}");
        assert_eq!(frame.line, Some(at(text, "// here")));
        assert!(state.frames.len() >= 2 && state.threads.iter().any(|t| t.stopped));
    }
    let frame = session.state().current_frame().unwrap().id;
    let mut wanted = Wanted {
        watches: vec!["a".into(), "missing".into()],
        ..Wanted::default()
    };
    let first = rows(&session, frame, &wanted, &HashMap::new());
    assert_eq!(first[0].kind, RowKind::Watch(0));
    assert_eq!(row(&first, "b").variable.value, "1");
    assert!(first.iter().any(|row| row.kind == RowKind::Scope));

    // To the caller, whose values have parts.
    session.step(Step::Out, None, false).unwrap();
    let version = wait_stop(&session, version);
    session.run_to(&source, at(text, "// call")).unwrap();
    let version = wait_stop(&session, version);
    let frame = session.state().current_frame().unwrap().clone();
    assert_eq!(frame.line, Some(at(text, "// call")));
    wanted.watches.clear();
    wanted.open.insert("own/point".into());
    let open = rows(&session, frame.id, &wanted, &HashMap::new());
    let list = row(&open, "list").clone();
    assert!(row(&open, "x").depth == 1 && list.variable.reference > 0);
    wanted.open.insert(list.path.clone());
    wanted.open.insert(format!("{}/[100..199]", list.path));
    let before = HashMap::from([(row(&open, "x").path.clone(), "before".to_owned())]);
    let open = rows(&session, frame.id, &wanted, &before);
    assert!(row(&open, "x").changed && !row(&open, "list").changed);
    let groups = open.iter().filter(|row| row.kind == RowKind::Group).count();
    let deep = open
        .iter()
        .filter(|row| row.depth == list.depth + 2)
        .count();
    if row(&open, "list").variable.indexed > 0 {
        assert_eq!((groups, deep), (3, 100), "{open:#?}");
        // All elements are in groups.
        let beside = open.iter().filter(|row| row.depth == list.depth + 1);
        assert_eq!(beside.count(), 3, "{open:#?}");
    }

    // It does not run on if it cannot stop there.
    let nowhere = session.run_to(&folder.join("other.x"), 3);
    assert!(nowhere.unwrap_err().contains("cannot stop"));
    assert!(session.state().is_stopped());

    // Values can be changed.
    let x = row(&open, "x").clone();
    if session.can_set(&x.variable, x.parent) {
        session.set_value(&x.variable, x.parent, "70").unwrap();
        let changed = rows(&session, frame.id, &wanted, &HashMap::new());
        assert_eq!(row(&changed, "x").variable.value, "70");
    }
    let version = version.max(session.state().version);

    // Without breakpoints it goes on to what goes wrong.
    marks.exceptions = session.marks().exceptions;
    let kinds = marks.exceptions.values_mut().next().unwrap();
    let filter = match rust {
        true => &mut kinds[0],
        false => kinds
            .iter_mut()
            .find(|k| k.id.ends_with("throw") && k.id != "objc_throw")
            .unwrap(),
    };
    assert_eq!(filter.on, rust, "{filter:?}");
    filter.on = true;
    marks.breakpoints.clear();
    session.set_marks(marks);
    session.step(Step::Continue, None, false).unwrap();
    wait_stop(&session, version);
    {
        let state = session.state();
        let stop = state.stop.as_ref().unwrap();
        assert!(stop.bad, "{stop:?}");
        let last = if rust { "panic!" } else { "throw std" };
        let frame = state.current_frame().unwrap();
        assert_eq!(frame.line, Some(at(text, last)), "{:?}", state.frames);
    }
    assert!(session.log().contains("two words"));
    session.stop(true);
    ran.join().unwrap().unwrap();
    assert_eq!(session.state().phase, Phase::Ended);
}

#[test]
fn lldb_debugs_rust() {
    debug("LLDB for Rust");
}

#[test]
fn lldb_debugs_cpp() {
    debug("LLDB");
}

#[test]
fn gdb_debugs_rust() {
    debug("GDB for Rust");
}

#[test]
fn gdb_debugs_cpp() {
    debug("GDB");
}

/// Listens like a debugger, and answers what `answer` returns something for.
fn scripted(
    answer: impl Fn(&str, &Value) -> Option<(Result<Value, String>, Vec<Value>)> + Send + 'static,
) -> Debugger {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    thread::spawn(move || {
        let mut output = listener.accept().unwrap().0;
        let mut input = BufReader::new(output.try_clone().unwrap());
        while let Ok(Some(message)) = framed::read(&mut input) {
            let command = message["command"].as_str().unwrap();
            let Some((answer, events)) = answer(command, &message["arguments"]) else {
                return;
            };
            let mut response = json!({
                "type": "response", "request_seq": message["seq"], "success": answer.is_ok()
            });
            match answer {
                Ok(body) => response["body"] = body,
                Err(problem) => response["message"] = problem.into(),
            }
            framed::write(&mut output, &response).unwrap();
            for event in events {
                framed::write(&mut output, &event).unwrap();
            }
        }
    });
    let text = format!(
        "[[debugger]]\nname = \"Script\"\nconnect = \"{address}\"\nlanguages = [\"x\"]\n\
         [debugger.launch]\nprogram = \"${{program}}\"\nenv = \"${{full_environment}}\"\n\
         [debugger.attach]\npid = \"${{pid}}\"\n"
    );
    Debuggers::parse(&text).unwrap().all.remove(0)
}

#[test]
fn problems_are_told() {
    let folder = Path::new("/");
    let refuses = scripted(|command, _| {
        Some(match command {
            "launch" => (Err("It is not a program.".into()), Vec::new()),
            "attach" => (Err("It may not attach.".into()), Vec::new()),
            _ => (Ok(json!({})), Vec::new()),
        })
    });
    let (session, ran) = start(&refuses, launch(Path::new("/x")), folder, Marks::default());
    assert_eq!(ran.join().unwrap(), Err("It is not a program.".into()));
    assert_eq!(
        session.state().problem.as_deref(),
        Some("It is not a program.")
    );
    assert!(!session.log().contains("yes"), "{}", session.log());
    let leaves = scripted(|command, _| (command != "launch").then(|| (Ok(json!({})), Vec::new())));
    let (_, ran) = start(&leaves, launch(Path::new("/x")), folder, Marks::default());
    assert_eq!(
        ran.join().unwrap(),
        Err("The debugger ended unexpectedly.".into())
    );
    let refuses = scripted(|command, _| {
        Some(match command {
            "attach" => (Err("It may not attach.".into()), Vec::new()),
            _ => (Ok(json!({})), Vec::new()),
        })
    });
    let (_, ran) = start(&refuses, Target::Attach(1), folder, Marks::default());
    let problem = ran.join().unwrap().unwrap_err();
    assert!(problem.starts_with("It may not attach."), "{problem}");
}

/// Waits for the end, but not forever.
fn ended(ran: Ran) -> Result<Option<i64>, String> {
    let until = Instant::now() + END + Duration::from_secs(5);
    while !ran.is_finished() {
        assert!(Instant::now() < until, "it goes on");
        thread::sleep(Duration::from_millis(5));
    }
    ran.join().unwrap()
}

#[test]
fn a_debugger_that_does_not_answer_can_be_stopped() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    thread::spawn(move || {
        let mut output = listener.accept().unwrap().0;
        let mut input = BufReader::new(output.try_clone().unwrap());
        while let Ok(Some(message)) = framed::read(&mut input) {
            lock(&seen).push(message["command"].as_str().unwrap().to_owned());
            if message["command"] == "initialize" {
                let answer = json!({
                    "type": "response", "request_seq": message["seq"], "success": true
                });
                framed::write(&mut output, &answer).unwrap();
            }
        }
    });
    let text = format!(
        "[[debugger]]\nname = \"Script\"\nconnect = \"{address}\"\nlanguages = [\"x\"]\n\
         [debugger.launch]\n"
    );
    let debugger = Debuggers::parse(&text).unwrap().all.remove(0);
    let target = launch(Path::new("/x"));
    let (session, ran) = start(&debugger, target, Path::new("/"), Marks::default());
    let until = Instant::now() + Duration::from_secs(5);
    while !lock(&asked).iter().any(|command| command == "launch") {
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(5));
    }
    session.stop(true);
    assert_eq!(ended(ran), Ok(None));
}

#[test]
fn what_is_stopped_early_never_starts() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let asked = seen.clone();
    // Stops while it is being asked for the first time.
    let session: Arc<Mutex<Option<Session>>> = Arc::default();
    let stops = session.clone();
    let debugger = scripted(move |command, _| {
        lock(&asked).push(command.to_owned());
        if command == "initialize" {
            lock(&stops).as_ref().unwrap().stop(true);
        }
        Some((Ok(json!({})), Vec::new()))
    });
    let setup = |debugger: &Debugger| Setup {
        debugger: debugger.clone(),
        target: launch(Path::new("/x")),
        project: "/".into(),
        folder: "/".into(),
        marks: Marks::default(),
    };
    let started = Session::new(setup(&debugger), Arc::new(TestHost::default()));
    *lock(&session) = Some(started.clone());
    let ran = thread::spawn(move || started.run());
    assert_eq!(ended(ran), Ok(None));
    assert!(!lock(&seen).iter().any(|command| command == "launch"));
    // Or before there is anything to ask.
    let missing = Session::new(setup(&debugger), Arc::new(TestHost::default()));
    missing.stop(true);
    assert_eq!(missing.run(), Ok(None));
}

#[test]
fn values_belong_to_one_session_and_long_lists_are_grouped() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let asked = seen.clone();
    let event = |event: &str, body: Value| json!({ "type": "event", "event": event, "body": body });
    let debugger = scripted(move |command, arguments| {
        lock(&asked).push((command.to_owned(), arguments.clone()));
        let long = "x".repeat(2000);
        let list = json!({
            "name": "list", "value": long, "variablesReference": 2, "indexedVariables": u64::MAX
        });
        let (body, events) = match command {
            "initialize" => (json!({ "supportsDataBreakpoints": true }), Vec::new()),
            "launch" => (json!({}), vec![event("initialized", json!({}))]),
            "setDataBreakpoints" => {
                let stopped = json!({ "reason": "pause", "threadId": 1 });
                (
                    json!({ "breakpoints": [{ "verified": true }] }),
                    vec![event("stopped", stopped)],
                )
            }
            "threads" => (json!({ "threads": [{ "id": 1, "name": "a" }] }), Vec::new()),
            "stackTrace" => (
                json!({ "stackFrames": [{ "id": 5, "name": "f" }] }),
                Vec::new(),
            ),
            "scopes" => {
                let scope = json!({ "name": "Locals", "variablesReference": 1 });
                (json!({ "scopes": [scope] }), Vec::new())
            }
            "variables" => (json!({ "variables": [list] }), Vec::new()),
            _ => (json!({}), Vec::new()),
        };
        Some((Ok(body), events))
    });
    let session = Session::new(
        Setup {
            debugger,
            target: launch(Path::new("/x")),
            project: "/".into(),
            folder: "/".into(),
            marks: Marks::default(),
        },
        Arc::new(TestHost::default()),
    );
    let mut marks = Marks::default();
    let data = |id: &str, session| At::Data {
        name: "x".into(),
        id: id.into(),
        session,
    };
    let own = marks.add(data("mine", session.id()));
    let other = marks.add(data("other", session.id() + 1000));
    session.set_marks(marks);
    let running = session.clone();
    let ran = thread::spawn(move || running.run());
    wait_stop(&session, 0);
    let accepted = session.state().accepted.clone();
    assert!(accepted[&own].good && !accepted[&other].good);
    let set = json!([{ "dataId": "mine", "accessType": "write" }]);
    assert!(
        lock(&seen)
            .iter()
            .any(|(name, body)| { name == "setDataBreakpoints" && body["breakpoints"] == set })
    );

    let mut wanted = Wanted::default();
    let read = |wanted: &Wanted| rows(&session, 5, wanted, &HashMap::new());
    let first = read(&wanted).remove(0);
    assert_eq!(first.variable.value.len(), 2000);
    assert_eq!(first.variable.shown().chars().count(), 501);
    // Even what is not a list yet makes few rows.
    let mut path = first.path;
    for _ in 0..12 {
        wanted.open.insert(path.clone());
        let all = read(&wanted);
        assert!(all.len() < 1300, "{}", all.len());
        let last = all.iter().rfind(|row| row.kind == RowKind::Group).unwrap();
        path = last.path.clone();
    }
    session.stop(true);
    assert_eq!(ended(ran), Ok(None));
}

#[test]
fn what_a_debugger_cannot_do_is_said() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let asked = seen.clone();
    let event = |event: &str| json!({ "type": "event", "event": event, "body": {} });
    let plain = scripted(move |command, arguments| {
        lock(&asked).push((command.to_owned(), arguments.clone()));
        let events = match command {
            "launch" => vec![event("initialized")],
            "setExceptionBreakpoints" => vec![event("terminated")],
            _ => Vec::new(),
        };
        let one = json!({ "breakpoints": [{ "verified": true, "line": 8 }] });
        Some((Ok(one), events))
    });
    let mut marks = Marks::default();
    let path = PathBuf::from("/a.x");
    let line = |line| At::Line {
        path: path.clone(),
        line,
    };
    let good = marks.add(line(6));
    let picky = marks.add(line(9));
    marks.get_mut(picky).unwrap().condition = "a".into();
    let function = marks.add(At::Function("f".into()));
    let off = marks.add(line(20));
    marks.get_mut(off).unwrap().on = false;
    let (session, ran) = start(&plain, launch(Path::new("/x")), Path::new("/"), marks);
    assert_eq!(ran.join().unwrap(), Ok(None));
    let accepted = session.state().accepted.clone();
    assert_eq!(accepted[&good].line, Some(7));
    assert!(accepted[&good].good && !accepted[&picky].good && !accepted[&function].good);
    assert!(!accepted.contains_key(&off));
    let seen = lock(&seen);
    let set = seen.iter().find(|(name, _)| name == "setBreakpoints");
    assert_eq!(set.unwrap().1["breakpoints"], json!([{ "line": 7 }]));
    assert!(seen.iter().all(|(name, _)| name != "configurationDone"));
}

#[test]
fn memory_is_decoded() {
    assert_eq!(decode("aGVsbG8="), b"hello");
    assert_eq!(decode("/+8A"), [0xff, 0xef, 0]);
    assert_eq!(decode(""), b"");
}

/// The program allows any debugger, as systems often allow only the parent.
#[cfg(target_os = "linux")]
fn attach(name: &str) {
    let all = Debuggers::builtin();
    let debugger = all.named(name).unwrap();
    let folder = tempfile::tempdir().unwrap();
    let folder = dunce::canonicalize(folder.path()).unwrap();
    if let Err(problem) = debugger.installed(&folder) {
        eprintln!("skipped: {problem}");
        return;
    }
    let text = "#include <sys/prctl.h>\n#include <unistd.h>\nint count = 0;\n\
                int main() {\n    prctl(PR_SET_PTRACER, PR_SET_PTRACER_ANY);\n    \
                for (;;) {\n        usleep(1000);\n        count++; // here\n    }\n}\n";
    let (source, program) = (folder.join("main.c"), folder.join("program"));
    std::fs::write(&source, text).unwrap();
    let mut compile = Command::new("cc");
    compile.arg("-g").arg("-o").arg(&program).arg(&source);
    if !compile.status().is_ok_and(|status| status.success()) {
        eprintln!("skipped: there is no C compiler");
        return;
    }
    let mut running = Command::new(&program).spawn().unwrap();
    thread::sleep(Duration::from_millis(200));
    let mut marks = Marks::default();
    marks.add(At::Line {
        path: source,
        line: at(text, "// here"),
    });
    let (session, ran) = start(debugger, Target::Attach(running.id()), &folder, marks);
    let deadline = Instant::now() + Duration::from_secs(20);
    let here = |state: &State| {
        state
            .current_frame()
            .is_some_and(|f| f.name.contains("main"))
    };
    while !here(&session.state()) {
        assert!(
            Instant::now() < deadline,
            "{:?}\n{}",
            session.state(),
            session.log()
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert!(session.is_attached());
    session.stop(false);
    ran.join().unwrap().unwrap();
    // It goes on without the debugger.
    assert_eq!(running.try_wait().unwrap(), None);
    running.kill().unwrap();
    running.wait().unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn lldb_attaches_and_leaves() {
    attach("LLDB");
}

#[cfg(target_os = "linux")]
#[test]
fn gdb_attaches_and_leaves() {
    attach("GDB");
}
