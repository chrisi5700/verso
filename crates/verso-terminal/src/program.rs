//! Starts programs in a terminal, and stops them together with everything they
//! started.

use crate::lines::Lines;
use crate::{Size, Terminal, lock};
use alacritty_terminal::term::TermMode;
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, SlavePty, native_pty_system};
use std::io::{ErrorKind, Read, Write};
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// How long a program may take to end by itself.
const PATIENCE: Duration = Duration::from_secs(2);
/// How long output is waited for after a program has ended. Something that it
/// left running keeps the terminal open.
const GRACE: Duration = Duration::from_millis(500);

/// What other terminals tell the programs in them, one of which can be Verso.
const OTHERS: &[&str] = &[
    "ALACRITTY_WINDOW_ID",
    "COLUMNS",
    "KITTY_WINDOW_ID",
    "LINES",
    "TERM_PROGRAM_VERSION",
    "VTE_VERSION",
    "WEZTERM_PANE",
    "WT_SESSION",
];

/// The program that runs, if any.
pub struct Program {
    size: Size,
    shell: bool,
    stopped: bool,
    /// Set while it runs.
    id: Option<u32>,
    /// Whether a program that something else started uses it.
    lent: bool,
    terminal: Option<Box<dyn MasterPty + Send>>,
    input: Option<Sender<Vec<u8>>>,
}

fn pty_size(size: Size) -> PtySize {
    PtySize {
        rows: size.rows,
        cols: size.columns,
        ..PtySize::default()
    }
}

impl Program {
    pub fn new(size: Size, shell: bool) -> Self {
        Self {
            size,
            shell,
            stopped: false,
            id: None,
            lent: false,
            terminal: None,
            input: None,
        }
    }

    /// Passes on what is typed from now on.
    fn connect(&mut self, terminal: Box<dyn MasterPty + Send>, mut input: Box<dyn Write + Send>) {
        self.terminal = Some(terminal);
        let (sender, typed) = channel::<Vec<u8>>();
        self.input = Some(sender);
        // A program that does not read what is typed must not block anything.
        thread::spawn(move || {
            for bytes in typed {
                let written = input.write_all(&bytes);
                if written.and_then(|()| input.flush()).is_err() {
                    break;
                }
            }
        });
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped
    }

    pub fn is_running(&self) -> bool {
        self.id.is_some() || self.lent
    }

    pub fn is_busy(&self) -> bool {
        let Some(id) = self.id else {
            return false;
        };
        #[cfg(unix)]
        {
            // The shell itself reads the terminal while it waits for a command.
            let reads = self.terminal.as_ref();
            let reads = reads.and_then(|terminal| terminal.process_group_leader());
            reads.is_none_or(|reads| reads.unsigned_abs() != id)
        }
        #[cfg(not(unix))]
        {
            let _ = id;
            true
        }
    }

    /// Where it is now, if the system tells.
    pub fn folder(&self) -> Option<PathBuf> {
        #[cfg(target_os = "linux")]
        return std::fs::read_link(format!("/proc/{}/cwd", self.id?)).ok();
        #[cfg(not(target_os = "linux"))]
        None
    }

    pub fn resize(&mut self, size: Size) {
        self.size = size;
        if let Some(terminal) = &self.terminal {
            // Fails if it has just ended.
            let _ = terminal.resize(pty_size(size));
        }
    }

    pub fn write(&self, bytes: Vec<u8>) {
        if let Some(input) = &self.input {
            // Fails if it has just ended.
            let _ = input.send(bytes);
        }
    }
}

/// How firmly a program is ended.
#[derive(Clone, Copy, PartialEq, Eq)]
enum End {
    Ask,
    /// The terminal is gone. Shells ignore being asked.
    HangUp,
    Now,
}

/// Ends a program and what it started. Fails if they have ended already.
#[cfg(unix)]
fn end(id: u32, how: End) {
    use rustix::process::{Pid, Signal, kill_process_group};
    let signal = match how {
        End::Ask => Signal::TERM,
        End::HangUp => Signal::HUP,
        End::Now => Signal::KILL,
    };
    // It leads a group of its own.
    if let Some(id) = i32::try_from(id).ok().and_then(Pid::from_raw) {
        let _ = kill_process_group(id, signal);
    }
}

#[cfg(not(unix))]
fn end(id: u32, _: End) {
    use std::process::Stdio;
    let mut command = verso_core::background_command("taskkill");
    command.args(["/T", "/F", "/PID", &id.to_string()]);
    // Fails if it has just ended.
    let _ = command.stdout(Stdio::null()).stderr(Stdio::null()).status();
}

pub fn stop(program: &Arc<Mutex<Program>>) {
    let mut state = lock(program);
    state.stopped = true;
    let Some(id) = state.id else {
        return;
    };
    end(id, if state.shell { End::HangUp } else { End::Ask });
    let program = program.clone();
    thread::spawn(move || {
        thread::sleep(PATIENCE);
        // Held, so that the number cannot come to mean another program.
        let state = lock(&program);
        if state.id == Some(id) {
            end(id, End::Now);
        }
    });
}

/// Waits for the end of a program, but leaves its number in use.
#[cfg(unix)]
fn wait_for(child: &mut Box<dyn Child + Send + Sync>) {
    use rustix::process::{Pid, WaitId, WaitIdOptions, waitid};
    let id = child.process_id().and_then(|id| i32::try_from(id).ok());
    let Some(id) = id.and_then(Pid::from_raw) else {
        return;
    };
    let options = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT;
    while let Err(rustix::io::Errno::INTR) = waitid(WaitId::Pid(id), options) {}
}

#[cfg(not(unix))]
fn wait_for(child: &mut Box<dyn Child + Send + Sync>) {
    // Its number stays in use until `child` is dropped.
    let _ = child.wait();
}

enum News {
    Output(Vec<u8>),
    /// With whether it succeeded.
    Ended(bool),
    /// Nobody can write any more.
    Closed,
}

/// The same command for a terminal.
fn builder(command: &Command) -> CommandBuilder {
    let mut builder = CommandBuilder::new(command.get_program());
    builder.args(command.get_args());
    if let Some(folder) = command.get_current_dir() {
        builder.cwd(folder);
    }
    for name in OTHERS {
        builder.env_remove(name);
    }
    builder.env("TERM", "xterm-256color");
    builder.env("COLORTERM", "truecolor");
    builder.env("TERM_PROGRAM", "Verso");
    for (name, value) in command.get_envs() {
        match value {
            Some(value) => builder.env(name, value),
            None => builder.env_remove(name),
        }
    }
    builder
}

fn read(mut output: Box<dyn Read + Send>, news: SyncSender<News>) {
    let mut bytes = vec![0; 32 << 10];
    loop {
        match output.read(&mut bytes) {
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Ok(0) | Err(_) => break,
            Ok(count) => {
                // Fails once nobody waits for it any more.
                if news.send(News::Output(bytes[..count].to_vec())).is_err() {
                    return;
                }
            }
        }
    }
    let _ = news.send(News::Closed);
}

/// A program that has started in a terminal. Its output waits for
/// [`Self::show`].
pub struct Started {
    /// Its number, if that is known.
    pub id: Option<u32>,
    terminal: Terminal,
    told: Receiver<News>,
}

impl Started {
    /// Shows its output until it ends. Returns whether it succeeded.
    pub fn show(self, heard: &mut dyn FnMut(Vec<String>)) -> bool {
        show(&self.terminal, &self.told, self.id, heard)
    }
}

/// `None` if the terminal was stopped already.
pub fn start(terminal: &Terminal, command: &Command) -> Result<Option<Started>, String> {
    let name = command.get_program().to_string_lossy();
    let failed = |problem: &str| {
        // The library lists every folder it looked in.
        let problem = match problem.contains("No viable candidates") {
            true => "It was not found.",
            false => problem,
        };
        format!("Could not start {name}: {problem}")
    };
    // It would start in the home folder instead.
    if let Some(folder) = command.get_current_dir().filter(|folder| !folder.is_dir()) {
        return Err(failed(&format!("There is no folder {}.", folder.display())));
    }
    let mut builder = builder(command);
    if let Some(shell) = &terminal.shell {
        lock(shell).prepare(command, &mut builder);
    }
    let (news, told) = sync_channel(4);
    let id;
    {
        // Held while it starts, so that stopping cannot miss it.
        let mut state = lock(&terminal.program);
        if state.stopped {
            return Ok(None);
        }
        let start = || {
            let pair = native_pty_system().openpty(pty_size(state.size))?;
            let output = pair.master.try_clone_reader()?;
            let input = pair.master.take_writer()?;
            let child = pair.slave.spawn_command(builder)?;
            // Dropping the other end lets reading end with the program.
            Ok((child, output, input, pair.master))
        };
        let started: Result<_, Box<dyn std::error::Error + Send + Sync>> = start();
        let started = started.map_err(|error| failed(&error.to_string()));
        let (mut child, output, input, master) = started?;
        id = child.process_id();
        state.id = id;
        state.connect(master, input);
        let ended = news.clone();
        thread::spawn(move || read(output, news));
        let program = terminal.program.clone();
        thread::spawn(move || {
            wait_for(&mut child);
            let good = {
                let mut state = lock(&program);
                state.id = None;
                child.wait().is_ok_and(|status| status.success())
            };
            // Fails if nobody waits for it any more.
            let _ = ended.send(News::Ended(good));
        });
    }
    Ok(Some(Started {
        id,
        terminal: terminal.clone(),
        told,
    }))
}

/// A terminal that a program started by something else can use, such as one in
/// a debugger. It is taken back when this is dropped.
pub struct Lent {
    /// The file that is the terminal.
    pub path: PathBuf,
    terminal: Terminal,
    /// Keeps it open between programs.
    end: Option<Box<dyn SlavePty + Send>>,
    news: SyncSender<News>,
    showing: Option<thread::JoinHandle<()>>,
}

impl Drop for Lent {
    fn drop(&mut self) {
        self.end = None;
        // Fails if it was closed already.
        let _ = self.news.send(News::Ended(true));
        if let Some(showing) = self.showing.take() {
            let _ = showing.join();
        }
        lock(&self.terminal.program).lent = false;
    }
}

/// `None` where terminals are not files, as on Windows.
pub fn lend(
    terminal: &Terminal,
    mut heard: impl FnMut(Vec<String>) + Send + 'static,
) -> Option<Lent> {
    let mut state = lock(&terminal.program);
    let pair = native_pty_system().openpty(pty_size(state.size)).ok()?;
    #[cfg(unix)]
    let path = pair.master.tty_name();
    #[cfg(not(unix))]
    let path: Option<PathBuf> = None;
    let path = path?;
    let output = pair.master.try_clone_reader().ok()?;
    let input = pair.master.take_writer().ok()?;
    state.connect(pair.master, input);
    state.lent = true;
    let (news, told) = sync_channel(4);
    let sender = news.clone();
    thread::spawn(move || read(output, sender));
    let shown = terminal.clone();
    let showing = thread::spawn(move || {
        show(&shown, &told, None, &mut heard);
    });
    Some(Lent {
        path,
        terminal: terminal.clone(),
        end: Some(pair.slave),
        news,
        showing: Some(showing),
    })
}

/// Shows output until the program has ended. Returns whether it succeeded.
fn show(
    terminal: &Terminal,
    told: &Receiver<News>,
    id: Option<u32>,
    heard: &mut dyn FnMut(Vec<String>),
) -> bool {
    let mut lines = Lines::default();
    let mut good = None;
    let mut closed = false;
    let mut until: Option<Instant> = None;
    while good.is_none() || !closed {
        let held = lock(&terminal.screen).held_until();
        let next = match until.into_iter().chain(held).min() {
            Some(time) => told.recv_timeout(time.saturating_duration_since(Instant::now())),
            None => told.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match next {
            Ok(News::Output(bytes)) => {
                terminal.hear(&bytes);
                // The lines of an editor are not output.
                let full = lock(&terminal.screen).mode().contains(TermMode::ALT_SCREEN);
                let complete = lines.read(&bytes);
                match full {
                    true => {
                        lines.clear();
                        heard(Vec::new());
                    }
                    false => heard(complete),
                }
            }
            Ok(News::Ended(success)) => {
                good = Some(success);
                let stopped = lock(&terminal.program).stopped;
                until = Some(Instant::now() + if stopped { PATIENCE } else { GRACE });
                // Windows only closes the output when the terminal is dropped,
                // which can wait until everything has been read.
                let master = lock(&terminal.program).terminal.take();
                thread::spawn(move || drop(master));
            }
            Ok(News::Closed) => closed = true,
            Err(RecvTimeoutError::Timeout) => {
                if held.is_some_and(|held| held <= Instant::now()) {
                    let events = lock(&terminal.screen).let_go();
                    terminal.answer(events);
                    heard(Vec::new());
                }
                if until.is_some_and(|until| until <= Instant::now()) {
                    break;
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    // What it left running goes too if all of it was to stop.
    if !closed && lock(&terminal.program).stopped {
        id.into_iter().for_each(|id| end(id, End::Now));
    }
    // Not earlier, as closing it types an empty line, which would be shown.
    lock(&terminal.program).input = None;
    lock(&terminal.screen).tidy();
    heard(lines.rest().into_iter().collect());
    good.unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::Held;
    use crate::Palette;

    fn terminal(shell: bool) -> Terminal {
        let palette = Palette {
            text: 0xffffff,
            background: 0,
            basic: [0; 16],
        };
        match shell {
            true => Terminal::for_shell(palette, None),
            false => Terminal::new(palette),
        }
    }

    #[test]
    fn a_missing_program_is_told() {
        let terminal = terminal(false);
        let ran = terminal.run(&Command::new("no-such-program"), &mut |_| {});
        let problem = ran.unwrap_err();
        if cfg!(unix) {
            assert_eq!(
                problem,
                "Could not start no-such-program: It was not found."
            );
        }
        let mut lost = Command::new("ls");
        lost.current_dir("/no/such/folder");
        assert!(terminal.run(&lost, &mut |_| {}).is_err());
    }

    #[cfg(unix)]
    fn shell(command: &str) -> Command {
        let mut shell = Command::new("sh");
        shell.args(["-c", command]);
        shell
    }

    #[cfg(unix)]
    #[test]
    fn programs_are_answered() {
        let terminal = terminal(false);
        let ask =
            "test -t 0 && printf 'Name? ' && read name && echo \"Hi $name\"; echo no >&2; exit 3";
        let typed = terminal.clone();
        let mut lines = Vec::new();
        let mut asked = false;
        let ran = terminal.run(&shell(ask), &mut |complete| {
            lines.extend(complete);
            if !asked && typed.text().iter().any(|line| line.contains("Name?")) {
                asked = true;
                typed.type_text("Ann");
                assert!(typed.press_key("enter", None, Held::default()));
            }
        });
        assert_eq!(ran, Ok(false));
        assert_eq!(terminal.text(), ["Name? Ann", "Hi Ann", "no"]);
        assert_eq!(lines, ["Name? Ann", "Hi Ann", "no"]);
        // What was typed does not reach the next one, but size does.
        terminal.type_text("lost\n");
        terminal.resize(Size {
            columns: 70,
            rows: 9,
        });
        assert_eq!(terminal.run(&shell("stty size"), &mut |_| {}), Ok(true));
        assert_eq!(terminal.text().last().unwrap(), "9 70");
    }

    #[cfg(unix)]
    #[test]
    fn programs_end_with_what_they_started() {
        // The inner one ignores being asked, and keeps the terminal open.
        let stubborn =
            shell("sh -c 'trap \"\" TERM HUP; echo up; while true; do sleep 1; done'; true");
        let terminal = terminal(false);
        let started = Instant::now();
        let control = terminal.clone();
        let mut id = None;
        let ran = terminal.run(&stubborn, &mut |lines| {
            if lines.iter().any(|line| line == "up") {
                id = lock(&control.program).id;
                control.stop();
            }
        });
        assert!(ran.is_ok());
        assert!(started.elapsed() < PATIENCE * 3);
        let id = rustix::process::Pid::from_raw(id.unwrap() as i32).unwrap();
        // Until whoever inherited them has noticed.
        let gone = || rustix::process::test_kill_process_group(id).is_err();
        assert!((0..200).any(|_| gone() || {
            thread::sleep(Duration::from_millis(10));
            false
        }));
        assert_eq!(
            terminal.run(&shell("echo no"), &mut |_| panic!()),
            Ok(false)
        );
    }

    #[cfg(unix)]
    /// Starts a real shell in a home of its own, and ends it when dropped.
    #[cfg(unix)]
    struct Real(Terminal);

    #[cfg(unix)]
    impl Real {
        fn start(program: &str, home: &std::path::Path, kept: Option<crate::Kept>) -> Self {
            let folder = kept.as_ref().map_or(home.to_owned(), |k| k.folder.clone());
            let palette = terminal(false).screen.lock().unwrap().palette;
            let terminal = Terminal::for_shell(palette, kept);
            let mut command = Command::new(program);
            command.current_dir(folder).env("HOME", home);
            command.env("HISTFILE", home.join("history"));
            command.env_remove("ZDOTDIR");
            let started = terminal.start(&command).unwrap().unwrap();
            thread::spawn(move || started.show(&mut |_| {}));
            let this = Self(terminal);
            this.wait("a prompt", |t| t.marks() > 0);
            this
        }

        fn wait(&self, what: &str, done: impl Fn(&Terminal) -> bool) {
            let limit = Instant::now() + Duration::from_secs(10);
            while !done(&self.0) {
                let text = self.0.text().join("\n");
                assert!(Instant::now() < limit, "no {what}: {text}");
                thread::sleep(Duration::from_millis(10));
            }
        }

        /// Enters a command that ends, and waits for the next prompt.
        fn enter(&self, text: &str) {
            let marks = self.0.marks();
            self.0.type_text(&format!("{text}\r"));
            self.wait("end", |t| t.marks() == marks + 2);
        }

        fn kept(&self) -> crate::Kept {
            self.0.kept().unwrap()
        }

        fn shows(&self, line: &str) -> bool {
            self.0.text().iter().any(|other| other.trim_end() == line)
        }
    }

    #[cfg(unix)]
    impl Drop for Real {
        fn drop(&mut self) {
            self.0.stop();
        }
    }

    #[cfg(unix)]
    #[test]
    fn shells_go_on_after_a_restart() {
        for program in ["bash", "zsh"] {
            if Command::new(program).arg("--version").output().is_err() {
                continue;
            }
            let home = std::env::temp_dir().join(format!("verso-{program}-{}", std::process::id()));
            std::fs::create_dir_all(home.join("in it")).unwrap();
            let home = std::fs::canonicalize(home).unwrap();
            // What the reader has set up still counts.
            let own = "PS1='ready> '\nmine() { echo \"my $1\"; }\nHISTSIZE=100 SAVEHIST=100\n";
            std::fs::write(home.join(format!(".{program}rc")), own).unwrap();
            std::fs::write(home.join("history"), "echo before\n").unwrap();

            let shell = Real::start(program, &home, None);
            shell.enter("mine own");
            assert!(shell.shows("my own"));
            shell.enter(r"cd 'in it'; printf '\033[31mred\033[0m \303\251\n'");
            shell.enter("echo 'a\\b' \u{e9}\u{fc} ; echo \"don't\"");
            shell.0.type_text("cat -\r");
            shell.wait("cat", |t| t.kept().unwrap().running.is_some());
            shell.0.type_text("typed\r");
            shell.wait("answer", |t| {
                t.text().iter().filter(|l| *l == "typed").count() == 2
            });
            let kept = shell.kept();
            assert_eq!(kept.folder, home.join("in it"));
            assert_eq!(kept.running.as_deref(), Some("cat -"));
            assert_eq!(kept.commands.len(), 4, "{:?}", kept.commands);
            assert_eq!(
                kept.commands[2],
                "echo 'a\\b' \u{e9}\u{fc} ; echo \"don't\""
            );
            assert!(kept.output.contains("\x1b[0;38;5;1mred\x1b[0m \u{e9}"));
            drop(shell);

            // It is there again, and one key starts what ran.
            let shell = Real::start(program, &home, Some(kept.clone()));
            assert!(shell.shows("my own") && shell.shows("typed"));
            shell.wait("offer", |t| {
                t.text()
                    .iter()
                    .any(|line| line.trim_end() == "ready> cat -")
                    && t.text()
                        .last()
                        .is_some_and(|line| line.trim_end() == "ready> cat -")
            });
            assert_eq!(shell.kept(), kept);
            let marks = shell.0.marks();
            shell.0.type_text("\r");
            shell.wait("cat again", |t| t.marks() == marks + 1);
            assert_eq!(shell.kept().running.as_deref(), Some("cat -"));
            shell.0.press_key(
                "c",
                None,
                Held {
                    control: true,
                    ..Held::default()
                },
            );
            shell.wait("prompt", |t| t.marks() == marks + 2);
            shell.enter("pwd");
            assert!(shell.shows(&home.join("in it").to_string_lossy()));
            // After "pwd" and "cat -", twice, comes the one with the accents.
            shell.enter(&"\x1b[A".repeat(4));
            let kept = shell.kept();
            assert_eq!(kept.commands.last(), Some(&kept.commands[2]));
            shell.enter("history | grep -c 'echo [b]efore'");
            assert!(shell.shows("1"), "{:?}", shell.0.text());
            drop(shell);
            std::fs::remove_dir_all(home).unwrap();
        }
    }

    /// Only where it is installed. Windows comes with an older one.
    #[cfg(unix)]
    #[test]
    fn powershell_goes_on_after_a_restart() {
        if Command::new("pwsh").arg("-Version").output().is_err() {
            return;
        }
        let home = std::env::temp_dir().join(format!("verso-pwsh-{}", std::process::id()));
        let own = home.join(".config").join("powershell");
        std::fs::create_dir_all(&own).unwrap();
        let home = std::fs::canonicalize(home).unwrap();
        std::fs::write(
            own.join("profile.ps1"),
            "function prompt { 'ready> ' }\nfunction mine($a) { \"my $a\" }\n",
        )
        .unwrap();
        let shell = Real::start("pwsh", &home, None);
        shell.enter("mine own");
        assert!(shell.shows("my own"));
        shell.enter("$null = mkdir 'in it'; cd 'in it'; echo 'don''t'");
        let marks = shell.0.marks();
        shell.0.type_text("Start-Sleep 60\r");
        shell.wait("sleep", |t| t.marks() == marks + 1);
        let kept = shell.kept();
        assert_eq!(kept.folder, home.join("in it"));
        assert_eq!(kept.running.as_deref(), Some("Start-Sleep 60"));
        drop(shell);

        let shell = Real::start("pwsh", &home, Some(kept.clone()));
        assert!(shell.shows("my own"));
        shell.wait("offer", |t| {
            let text = t.text();
            text.last()
                .is_some_and(|l| l.trim_end() == "ready> Start-Sleep 60")
        });
        let marks = shell.0.marks();
        shell.0.type_text("\r");
        shell.wait("sleep", |t| t.marks() == marks + 1);
        shell.0.press_key(
            "c",
            None,
            Held {
                control: true,
                ..Held::default()
            },
        );
        shell.wait("prompt", |t| t.marks() == marks + 2);
        shell.enter("\x1b[A\x1b[A");
        let commands = shell.kept().commands;
        assert_eq!(commands.last(), Some(&kept.commands[1]), "{commands:?}");
        drop(shell);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn something_left_running_does_not_hold_it_up() {
        let started = Instant::now();
        let terminal = terminal(false);
        let left = shell("trap '' HUP; sleep 5 & echo done");
        assert_eq!(terminal.run(&left, &mut |_| {}), Ok(true));
        assert!(started.elapsed() < Duration::from_secs(4));
        assert_eq!(terminal.text(), ["done"]);
    }

    #[cfg(unix)]
    #[test]
    fn it_can_be_lent() {
        let terminal = terminal(false);
        let heard = Arc::new(Mutex::new(Vec::new()));
        let lines = heard.clone();
        let lent = terminal
            .lend(move |complete| lock(&lines).extend(complete))
            .unwrap();
        assert!(terminal.is_running());
        let open = |write: bool| {
            let mut options = std::fs::OpenOptions::new();
            options.read(!write).write(write).open(&lent.path).unwrap()
        };
        let mut other = Command::new("sh");
        other.args(["-c", "read name; echo hi $name"]);
        other.stdin(open(false)).stdout(open(true));
        terminal.type_text("Ann\n");
        assert!(other.status().unwrap().success());
        drop(other);
        drop(lent);
        assert!(!terminal.is_running());
        assert_eq!(terminal.text(), ["Ann", "hi Ann"]);
        assert_eq!(*lock(&heard), ["Ann", "hi Ann"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_shell_ends_with_its_terminal() {
        let terminal = terminal(true);
        let control = terminal.clone();
        let mut shell = Command::new("sh");
        shell.arg("-i").env("PS1", "ready> ").env_remove("ENV");
        let (mut busy, mut idle) = (false, false);
        let started = Instant::now();
        let ran = terminal.run(&shell, &mut |_| {
            let text = control.text();
            let last = text.last().map_or("", |line| line);
            if last == "ready>" && !idle {
                idle = !control.is_busy();
                control.type_text("sh -c 'echo go; sleep 30'\n");
            } else if last == "go" {
                busy |= control.is_busy();
                control.stop();
            }
        });
        let text = terminal.text();
        assert!(
            ran.is_ok() && idle && busy,
            "{ran:?} {idle} {busy} {text:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(10));
    }
}
