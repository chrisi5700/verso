//! Shells that are there again when a worktree is opened the next time: each in
//! its folder, with what it showed and what was typed.

use crate::jobs::keep;
use crate::reviewed::Fingerprint;
use crate::window::VersoWindow;
use gpui::{Context, Task, Window};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::Duration;
use verso_terminal::{Kept, Terminal};

/// Several commands can end soon after each other.
const SAVE_DELAY: Duration = Duration::from_secs(1);

/// The shells of a worktree as they were left.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Left {
    /// Whether the panel was visible.
    open: bool,
    current: usize,
    shells: Vec<Kept>,
}

#[derive(Default)]
pub(crate) struct KeptShells {
    /// `None` if nothing is kept, as in tests or if another Verso does it.
    file: Option<PathBuf>,
    /// Held for as long as the worktree is open here.
    _lock: Option<File>,
    /// Those that were not started again yet.
    left: Option<Left>,
    /// What was known of the shells when it was last written.
    last: Option<State>,
    saving: Option<Task<()>>,
}

/// Which shells there are and how much happened in each, which one is shown,
/// and whether the panel is.
type State = (Vec<(u64, u64)>, usize, bool);

/// Only for the reader, as it can hold anything that a program has shown.
fn write(file: &Path, left: &Left) -> std::io::Result<()> {
    #[cfg(unix)]
    if let Some(folder) = file.parent() {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(folder)?;
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700))?;
    }
    keep(file, left)
}

fn open_lock(file: &Path) -> std::io::Result<File> {
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let lock = file.with_extension("lock");
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(lock)?;
    // Programs that are being started just now hold it for a moment.
    for _ in 0..10 {
        if lock.try_lock().is_ok() {
            return Ok(lock);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    lock.try_lock()?;
    Ok(lock)
}

impl KeptShells {
    pub(crate) fn open(directory: Option<&Path>, root: &Path) -> Self {
        let name = Fingerprint::new([root.as_os_str().as_encoded_bytes()]);
        let file = directory.map(|directory| directory.join(format!("{name}.json")));
        let Some((file, lock)) = file.and_then(|file| {
            let lock = open_lock(&file).ok()?;
            Some((file, lock))
        }) else {
            return Self::default();
        };
        let left = std::fs::read(&file).ok();
        let left = left.and_then(|text| serde_json::from_slice::<Left>(&text).ok());
        Self {
            file: Some(file),
            _lock: Some(lock),
            left: left.filter(|left| !left.shells.is_empty()),
            ..Self::default()
        }
    }

    pub(crate) fn wait(&self) -> bool {
        self.left.is_some()
    }
}

fn leave(terminals: &[Terminal], current: usize, open: bool) -> Left {
    let shells = terminals.iter().filter_map(Terminal::kept);
    Left {
        open,
        current,
        // The file can only hold paths that are text.
        shells: shells
            .filter(|kept| kept.folder.to_str().is_some())
            .collect(),
    }
}

impl VersoWindow {
    /// Starts the shells again that the reader left here, without moving the
    /// focus to them.
    pub(crate) fn restore_shells(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(left) = self.kept_shells.left.take() else {
            return;
        };
        for kept in left.shells {
            self.add_shell(kept, window, cx);
        }
        self.choose_shell(left.current);
        cx.notify();
    }

    /// Shows them at once if they were visible.
    pub(crate) fn restore_visible_shells(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.kept_shells.left.as_ref().is_some_and(|left| left.open) {
            self.restore_shells(window, cx);
            self.open_panel();
        }
    }

    /// Notes soon what has changed, if anything.
    pub(crate) fn keep_shells(&mut self, cx: &mut Context<Self>) {
        // Those that were not started again are still in the file.
        if self.kept_shells.file.is_none() || self.kept_shells.wait() {
            return;
        }
        let state = self.shells_state();
        if self.kept_shells.last.as_ref() == Some(&state) {
            return;
        }
        // None have been there yet.
        let first = self.kept_shells.last.is_none() && state.0.is_empty();
        self.kept_shells.last = Some(state);
        if first {
            return;
        }
        self.kept_shells.saving = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            // Fails only if the window has closed, which writes it too.
            let save = this.read_with(cx, |this, _| this.shells_to_save());
            if let Ok(Some(save)) = save {
                cx.background_executor().spawn(async move { save() }).await;
            }
        }));
    }

    fn shells_to_save(&self) -> Option<impl FnOnce() + Send + use<>> {
        let file = self.kept_shells.file.clone()?;
        let (terminals, current) = self.shells();
        let open = self.shows_output();
        Some(move || {
            // Without it, there are fewer shells next time.
            let _ = write(&file, &leave(&terminals, current, open));
        })
    }

    /// Notes the shells before they end with Verso or with the worktree.
    pub(crate) fn leave_shells(&mut self) {
        if self.kept_shells.wait()
            || (self.kept_shells.last.is_none() && self.shells().0.is_empty())
        {
            return;
        }
        if let Some(save) = self.shells_to_save() {
            save();
        }
        // That they end now must not be noted.
        self.kept_shells = KeptShells::default();
    }

    /// Forgets the shells of a worktree that is gone.
    pub(crate) fn forget_shells(&mut self) {
        let kept = std::mem::take(&mut self.kept_shells);
        if let Some(file) = kept.file {
            // Nobody reads it any more.
            let _ = std::fs::remove_file(&file);
            let _ = std::fs::remove_file(file.with_extension("lock"));
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::code::tests::{open, settle};
    use crate::command::Command;
    use crate::runs::tests::wait;
    use crate::settings;
    use gpui::{Entity, TestAppContext, VisualTestContext};

    #[gpui::test]
    fn shells_are_there_again(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let (view, cx) = open(directory.path(), ["old\n", "new\n"], cx);
        cx.executor().allow_parking();
        cx.update(|_, cx| {
            settings::set(Some("shell"), "command", Some("/bin/sh".into()), cx);
            let arguments = toml_edit::Array::from_iter(["-i"]);
            settings::set(Some("shell"), "arguments", Some(arguments.into()), cx);
        });
        let run = |command, cx: &mut VisualTestContext| {
            view.update_in(cx, |view, window, cx| view.run(command, window, cx));
            settle(cx);
        };
        let reopen = |cx: &mut VisualTestContext| {
            view.update_in(cx, |view, window, cx| {
                view.leave_shells();
                view.stop_all_runs();
                view.forget_runs();
                // It would still be held.
                view.kept_shells = KeptShells::default();
                view.kept_shells = KeptShells::open(Some(data.path()), directory.path());
                view.restore_visible_shells(window, cx);
            });
            settle(cx);
        };
        let count = |view: &Entity<VersoWindow>, cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| view.shells().0.len())
        };
        reopen(cx);
        assert_eq!(count(&view, cx), 0);
        run(Command::NewTerminal, cx);
        cx.simulate_input("mkdir sub; cd sub; echo one$((1+1))");
        cx.simulate_keystrokes("enter");
        let says = |view: &VersoWindow, text: &str| {
            let (shells, current) = view.shells();
            let shown = shells.get(current).map(Terminal::text).unwrap_or_default();
            shown.iter().any(|line| line == text)
        };
        wait(&view, cx, |view| says(view, "one2"));
        run(Command::NewTerminal, cx);
        assert_eq!(count(&view, cx), 2);
        view.update(cx, |view, _| view.choose_shell(0));
        reopen(cx);
        view.read_with(cx, |view, _| {
            assert!(view.shows_output() && says(view, "one2"));
            assert!(says(view, "Restored. What ran here has ended."));
        });
        assert_eq!(count(&view, cx), 2);
        run(Command::ToggleOutput, cx);
        reopen(cx);
        // Out of view, they wait until somebody wants to see them.
        assert_eq!(count(&view, cx), 0);
        reopen(cx);
        run(Command::ToggleOutput, cx);
        assert_eq!(count(&view, cx), 2);
        cx.simulate_input("pwd | sed 's/.*sub/in sub/'");
        cx.simulate_keystrokes("enter");
        wait(&view, cx, |view| says(view, "in sub"));
    }
}
