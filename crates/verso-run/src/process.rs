//! Starts programs, reads what they write, and stops them together with
//! everything they started.

use crate::{Step, visual_studio};
use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;
use verso_core::background_command;

/// How long a program may take to end by itself.
const PATIENCE: Duration = Duration::from_secs(2);
/// A longer line is cut into pieces of this many bytes.
const LONGEST: u64 = 16 << 10;

/// Stops what runs, from any thread.
#[derive(Clone, Default)]
pub struct Control(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    stopped: bool,
    child: Option<Child>,
}

impl Control {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn is_stopped(&self) -> bool {
        self.state().stopped
    }

    /// Asks the program to end, and ends it if it does not. Nothing starts
    /// after this.
    pub fn stop(&self) {
        let mut state = self.state();
        state.stopped = true;
        let Some(child) = &mut state.child else {
            return;
        };
        end(child, false);
        let control = self.clone();
        thread::spawn(move || {
            thread::sleep(PATIENCE);
            if let Some(child) = &mut control.state().child {
                end(child, true);
            }
        });
    }

    /// Ends the program at once.
    pub fn kill(&self) {
        let mut state = self.state();
        state.stopped = true;
        if let Some(child) = &mut state.child {
            end(child, true);
        }
    }
}

/// Ends a program and what it started. Fails if they have ended already.
#[cfg(unix)]
fn end(child: &mut Child, now: bool) {
    use rustix::process::{Pid, Signal, kill_process_group};
    let signal = if now { Signal::KILL } else { Signal::TERM };
    // It leads a group of its own.
    let _ = kill_process_group(Pid::from_child(child), signal);
}

#[cfg(not(unix))]
fn end(child: &mut Child, _: bool) {
    let id = child.id().to_string();
    let mut command = background_command("taskkill");
    command.args(["/T", "/F", "/PID", &id]);
    let ended = command.stdout(Stdio::null()).stderr(Stdio::null()).status();
    if !ended.is_ok_and(|status| status.success()) {
        let _ = child.kill();
    }
}

/// Takes out what Cargo tells the programs it runs, as Verso may be one of
/// them. It would build others anew.
fn clean(command: &mut Command) {
    for (name, _) in std::env::vars_os() {
        let text = name.to_string_lossy();
        if ["CARGO_PKG_", "CARGO_MANIFEST_", "CARGO_BIN_"]
            .iter()
            .any(|start| text.starts_with(start))
        {
            command.env_remove(&name);
        }
    }
}

/// Everything but where the output goes. This can take seconds.
pub(crate) fn set_up(command: &mut Command, step: &Step) {
    command.args(&step.arguments).current_dir(&step.folder);
    if let Some(target) = &step.visual_studio {
        command.envs(visual_studio::environment(target));
    }
    clean(command);
}

/// Runs one step to its end. Returns whether it succeeded.
pub fn run(step: &Step, control: &Control, line: &mut dyn FnMut(String)) -> Result<bool, String> {
    let failed = |error: std::io::Error| format!("Could not start {}: {error}", step.program);
    let (output, input) = std::io::pipe().map_err(failed)?;
    let mut command = background_command(&step.program);
    set_up(&mut command, step);
    command
        .stdin(Stdio::null())
        .stdout(input.try_clone().map_err(failed)?)
        .stderr(input);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    {
        // Held while it starts, so that stopping cannot miss it.
        let mut state = control.state();
        if state.stopped {
            return Ok(false);
        }
        state.child = Some(command.spawn().map_err(failed)?);
    }
    // It holds the ends of the pipe that are written to.
    drop(command);
    let mut output = BufReader::new(output);
    let mut bytes = Vec::new();
    loop {
        bytes.clear();
        let mut piece = (&mut output).take(LONGEST);
        match piece.read_until(b'\n', &mut bytes) {
            Ok(0) | Err(_) => break,
            Ok(_) => line(plain(&String::from_utf8_lossy(&bytes))),
        }
    }
    loop {
        // Checking instead of waiting leaves it open to being stopped.
        let mut state = control.state();
        let child = state.child.as_mut().ok_or("The program was lost.")?;
        match child.try_wait() {
            Ok(None) => {}
            ended => {
                state.child = None;
                let status = ended.map_err(|error| error.to_string())?;
                return Ok(status.is_some_and(|status| status.success()));
            }
        }
        drop(state);
        thread::sleep(Duration::from_millis(10));
    }
}

/// Takes out colours, and what a line shows only until it is written over.
fn plain(line: &str) -> String {
    let line = line.trim_end_matches(['\n', '\r']);
    let line = line.rsplit('\r').next().unwrap_or(line);
    let mut text = String::with_capacity(line.len());
    let mut letters = line.chars();
    while let Some(letter) = letters.next() {
        match letter {
            '\u{1b}' => match letters.next() {
                Some('[') => drop(letters.find(|c| ('@'..='~').contains(c))),
                // Titles and links end with a bell or a backslash.
                Some(']') => drop(letters.find(|c| matches!(c, '\u{7}' | '\\'))),
                _ => {}
            },
            '\t' => text.push_str("    "),
            letter if letter.is_control() => {}
            letter => text.push(letter),
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn lines_are_made_plain() {
        assert_eq!(plain("\u{1b}[1;31merror\u{1b}[0m:\tno\r\n"), "error:    no");
        assert_eq!(plain("10%\r20%\rdone\n"), "done");
        assert_eq!(plain("\u{1b}]8;;http://a\u{1b}\\link"), "link");
    }

    #[cfg(unix)]
    #[test]
    fn programs_end_with_what_they_started() {
        let folder = std::env::temp_dir();
        let shell = |command: &str| crate::Task::custom(command, &folder, false).steps[0].clone();
        let mut lines = Vec::new();
        let both = shell("echo out; echo err >&2; exit 3");
        let ran = run(&both, &Control::default(), &mut |line| lines.push(line));
        assert_eq!(ran, Ok(false));
        assert_eq!(lines, ["out", "err"]);

        // The inner one ignores being asked, and keeps the pipe open.
        let stubborn = shell("sh -c 'trap \"\" TERM; echo up; while true; do sleep 1; done'; true");
        let control = Control::default();
        let started = Instant::now();
        let ran = run(&stubborn, &control, &mut |_| control.stop());
        assert!(ran.is_ok());
        assert!(started.elapsed() < PATIENCE * 3);
        assert_eq!(run(&both, &control, &mut |_| panic!()), Ok(false));
        let missing = Step::new("no-such-program", [""; 0], &folder, false);
        assert!(run(&missing, &Control::default(), &mut |_| {}).is_err());
    }
}
