//! Committing from beside the changes, where the files can be looked at.

use crate::compare::Look;
use crate::project::Base;
use crate::theme::{self, rgb, ui};
use crate::window::{Files, VersoWindow, count, ellipsis, muted, segment, segments};
use gpui::{
    AnyElement, Context, Entity, IntoElement, SharedString, Subscription, Window, div, prelude::*,
    px,
};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use std::collections::HashSet;
use verso_core::RepoPath;

pub(crate) struct NewCommit {
    pub message: Entity<TextareaState>,
    /// Files the reader wants to leave out. They stay that way.
    without: HashSet<RepoPath>,
    /// Whether to take what is staged instead of whole files, if the reader has
    /// chosen.
    staged: Option<bool>,
    /// What Git is doing.
    running: Option<&'static str>,
    said: Option<Said>,
    _events: Subscription,
}

/// How the last commit went.
struct Said {
    text: SharedString,
    failed: bool,
    /// The commit and its message, if it can be taken back.
    undo: Option<(String, String)>,
}

impl NewCommit {
    pub fn new(window: &mut Window, cx: &mut Context<VersoWindow>) -> Self {
        let message = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 8)
                .placeholder("What changes, and why")
        });
        let events = cx.subscribe_in(&message, window, |this, _, event, window, cx| match event {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter {
                secondary: true, ..
            } => this.commit_files(window, cx),
            _ => {}
        });
        Self {
            message,
            without: HashSet::new(),
            staged: None,
            running: None,
            said: None,
            _events: events,
        }
    }
}

impl VersoWindow {
    /// Shows what is not committed yet and has the reader write a message.
    pub(crate) fn start_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_base(Base::LastCommit, cx);
        let message = self.new_commit.message.clone();
        message.update(cx, |message, cx| message.focus(window, cx));
    }

    /// Whether only what is staged goes into the commit.
    fn takes_staged(&self) -> bool {
        let any = self.snapshot.as_ref().is_some_and(|s| s.staged > 0);
        any && self.new_commit.staged.unwrap_or(true)
    }

    fn ticked(&self) -> Vec<RepoPath> {
        let paths = self.working_files().iter().map(|file| &file.path);
        let ticked = paths.filter(|path| !self.new_commit.without.contains(path));
        ticked.cloned().collect()
    }

    /// The box that says whether a file goes into the commit, where that can
    /// be chosen.
    pub(crate) fn tick(
        &self,
        path: &RepoPath,
        index: usize,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let lists = matches!(self.panel, Files::List | Files::Tree);
        if !lists || self.look() != Look::Uncommitted || self.takes_staged() {
            return None;
        }
        let path = path.clone();
        let tick = Checkbox::new(("tick", index))
            .checked(!self.new_commit.without.contains(&path))
            .on_click(cx.listener(move |this, on: &bool, _, cx| {
                match on {
                    true => this.new_commit.without.remove(&path),
                    false => this.new_commit.without.insert(path.clone()),
                };
                cx.notify();
            }));
        let selector = format!("tick-{index}");
        Some(div().flex_none().debug_selector(|| selector).child(tick))
    }

    /// Why nothing can be committed now, if so.
    fn cannot_commit(&self, cx: &Context<Self>) -> Option<&'static str> {
        let snapshot = self.snapshot.as_ref()?;
        let message = self.new_commit.message.read(cx).value();
        match () {
            _ if self.new_commit.running.is_some() => Some(""),
            _ if snapshot.branch.is_none() => Some("Check out a branch to commit to first."),
            _ if !self.takes_staged() && self.ticked().is_empty() => Some("No file is ticked."),
            _ if message.trim().is_empty() => Some(""),
            _ => None,
        }
    }

    pub(crate) fn commit_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The files listed may still be those of the whole branch.
        if self.is_reading_changes() || self.cannot_commit(cx).is_some() {
            return;
        }
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        let Some(branch) = snapshot.branch.clone() else {
            return;
        };
        let files = match self.takes_staged() {
            true => verso_worktree::Files::Staged,
            false => verso_worktree::Files::Listed(self.ticked()),
        };
        let message = self.new_commit.message.read(cx).value().trim().to_owned();
        // There is nothing to go back to from the first one.
        let first = snapshot.commits.is_empty();
        let root = self.repository.root().to_owned();
        let text = message.clone();
        let work = move || verso_worktree::commit(&root, &branch, &text, &files);
        self.with_git(
            "Committing\u{2026}",
            work,
            window,
            cx,
            move |this, commit, window, cx| {
                let field = this.new_commit.message.clone();
                field.update(cx, |field, cx| field.set_value("", window, cx));
                this.new_commit.staged = None;
                let name = commit.get(..8).unwrap_or(&commit);
                Said {
                    text: format!("Committed as {name}").into(),
                    failed: false,
                    undo: (!first).then_some((commit, message)),
                }
            },
        );
    }

    fn undo_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let said = self.new_commit.said.as_ref();
        let Some((commit, message)) = said.and_then(|said| said.undo.clone()) else {
            return;
        };
        let root = self.repository.root().to_owned();
        let work = move || verso_worktree::uncommit(&root, &commit);
        self.with_git(
            "Taking it back\u{2026}",
            work,
            window,
            cx,
            move |this, (), window, cx| {
                let field = this.new_commit.message.clone();
                field.update(cx, |field, cx| {
                    if field.value().trim().is_empty() {
                        field.set_value(message, window, cx);
                    }
                });
                Said {
                    text: "The commit was taken back. Its files are as they were".into(),
                    failed: false,
                    undo: None,
                }
            },
        );
    }

    fn with_git<T: Send + 'static>(
        &mut self,
        what: &'static str,
        work: impl FnOnce() -> Result<T, String> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) -> Said + 'static,
    ) {
        if self.new_commit.running.is_some() {
            return;
        }
        self.new_commit.running = Some(what);
        self.new_commit.said = None;
        let work = cx.background_executor().spawn(async move { work() });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            // Fails only if the window has closed.
            let _ = this.update_in(cx, |this, window, cx| {
                this.new_commit.running = None;
                let said = match result {
                    Ok(result) => done(this, result, window, cx),
                    Err(why) => Said {
                        text: why.into(),
                        failed: true,
                        undo: None,
                    },
                };
                this.new_commit.said = Some(said);
                // It need not wait until it looks by itself.
                this.watch(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The message and the button below the uncommitted files.
    pub(crate) fn commit_box(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let new = &self.new_commit;
        let snapshot = self.snapshot.as_ref()?;
        let shown = self.panel.shows_changes() && self.look() == Look::Uncommitted;
        let some = snapshot.uncommitted > 0;
        if !shown || (!some && new.said.is_none() && new.running.is_none()) {
            return None;
        }
        let said = new.said.as_ref().map(|said| {
            let undo = said.undo.is_some().then(|| {
                div()
                    .id("undo-commit")
                    .debug_selector(|| "undo-commit".into())
                    .flex_none()
                    .cursor_pointer()
                    .text_color(rgb(theme::LINK))
                    .hover(|text| text.underline())
                    .child("Undo")
                    .on_click(cx.listener(|this, _, window, cx| this.undo_commit(window, cx)))
            });
            let colour = if said.failed {
                theme::REMOVED
            } else {
                theme::ADDED
            };
            div()
                .id("said")
                .max_h(ui(120.))
                .overflow_y_scroll()
                .flex()
                .gap_2()
                .text_size(ui(12.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(rgb(colour))
                        .child(said.text.clone()),
                )
                .children(undo)
        });
        let fields = (some || new.running.is_some()).then(|| self.commit_fields(cx));
        Some(
            div()
                .flex_none()
                .px_3()
                .py_2()
                .flex()
                .flex_col()
                .gap_2()
                .border_t_1()
                .border_color(rgb(theme::BORDER))
                .children(said)
                .children(fields)
                .into_any_element(),
        )
    }

    fn commit_fields(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let new = &self.new_commit;
        let staged = self.snapshot.as_ref().map_or(0, |s| s.staged);
        let takes_staged = self.takes_staged();
        let ticked = self.ticked().len();
        let all = self.working_files().len();
        let choice = |label: String, wanted: bool, cx: &mut Context<Self>| {
            segment(label, takes_staged == wanted).on_click(cx.listener(move |this, _, _, cx| {
                this.new_commit.staged = Some(wanted);
                cx.notify();
            }))
        };
        let choices = (staged > 0).then(|| {
            div().flex().child(
                segments()
                    .child(choice(format!("Staged {staged}"), true, cx))
                    .child(choice(format!("Ticked {ticked}"), false, cx)),
            )
        });
        let turn = |label: &'static str, on: bool, cx: &mut Context<Self>| {
            div()
                .id(label)
                .cursor_pointer()
                .text_color(rgb(theme::LINK))
                .hover(|text| text.underline())
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let paths = this.working_files().iter().map(|file| file.path.clone());
                    let paths: HashSet<_> = paths.collect();
                    this.new_commit.without = if on { HashSet::new() } else { paths };
                    cx.notify();
                }))
        };
        let which = (!takes_staged).then(|| {
            div()
                .flex()
                .gap_2()
                .text_size(ui(12.))
                .child(
                    ellipsis(format!("{ticked} of {} ticked", count(all, "file")))
                        .text_color(rgb(theme::MUTED)),
                )
                .children((ticked < all).then(|| turn("All", true, cx)))
                .children((ticked > 0).then(|| turn("None", false, cx)))
        });
        let warning = self.is_occupied(cx).map(|why| match why {
            crate::map::AGENT_WORKING => "An agent is still working here.",
            _ => "Unsaved edits are not part of it.",
        });
        let why = self.cannot_commit(cx);
        let label = match (new.running, takes_staged) {
            (Some(running), _) => running.to_owned(),
            (None, true) => "Commit what is staged".to_owned(),
            (None, false) => format!("Commit {}", count(ticked, "file")),
        };
        let ready = why.is_none() && !self.is_reading_changes();
        let button = div()
            .id("commit-files")
            .debug_selector(|| "commit-files".into())
            .h(ui(28.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .bg(rgb(if ready {
                theme::PRESSED
            } else {
                theme::HOVERED
            }))
            .child(label)
            .map(|button| match ready {
                true => button
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(theme::SELECTED)))
                    .on_click(cx.listener(|this, _, window, cx| this.commit_files(window, cx))),
                // Most often the message is what is missing.
                false => button.text_color(rgb(theme::MUTED)).on_click(cx.listener(
                    |this, _, window, cx| {
                        let message = this.new_commit.message.clone();
                        message.update(cx, |message, cx| message.focus(window, cx));
                    },
                )),
            });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .children(choices)
            .children(which)
            .child(Textarea::new(&new.message).disabled(new.running.is_some()))
            .children(warning.map(|text| {
                let text = div().text_color(rgb(theme::REMOVED)).child(text);
                text.text_size(ui(12.))
            }))
            .children(
                why.filter(|why| !why.is_empty())
                    .map(|why| muted(why).flex_shrink(1.).text_size(ui(12.))),
            )
            .child(button)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::tests::{git, open, settle};
    use crate::command::Command;
    use crate::window::REFRESH;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use std::path::Path;

    fn refresh(cx: &mut VisualTestContext) {
        for _ in 0..2 {
            cx.executor().advance_clock(REFRESH);
            settle(cx);
        }
    }

    fn click(cx: &mut VisualTestContext, what: &'static str) {
        let place = cx.debug_bounds(what).expect(what).center();
        cx.simulate_click(place, Modifiers::default());
        refresh(cx);
    }

    /// The names of the files in the last commit.
    fn last(root: &Path) -> String {
        let mut git = verso_core::git_command(root);
        let output = git
            .args(["show", "--format=%s", "--name-only", "HEAD"])
            .output();
        String::from_utf8(output.unwrap().stdout).unwrap()
    }

    #[gpui::test]
    fn ticked_files_are_committed_beside_the_changes(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let (view, cx) = open(root, ["one\n", "two\n"], cx);
        for (key, value) in [("user.name", "T"), ("user.email", "t@example.invalid")] {
            git(root, &["config", key, value]);
        }
        std::fs::write(root.join("b.txt"), "new\n").unwrap();
        refresh(cx);
        // Whatever is on screen, the command leads there.
        view.update_in(cx, |view, window, cx| {
            view.run(Command::ShowCommits, window, cx);
        });
        refresh(cx);
        view.read_with(cx, |view, _| assert_eq!(view.look(), Look::Commits));
        assert!(cx.debug_bounds("commit-files").is_none());
        view.update_in(cx, |view, window, cx| view.run(Command::Commit, window, cx));
        refresh(cx);
        view.read_with(cx, |view, _| {
            assert_eq!(view.look(), Look::Uncommitted);
            assert_eq!(view.ticked().len(), 2);
        });
        // Not without a message.
        click(cx, "commit-files");
        assert!(last(root).starts_with("base\n"));
        cx.simulate_input("Better");
        click(cx, "tick-1");
        click(cx, "commit-files");
        assert_eq!(last(root), "Better\n\na.txt\n");
        view.read_with(cx, |view, cx| {
            assert_eq!(view.working_files().len(), 1);
            assert_eq!(view.new_commit.message.read(cx).value(), "");
            // What was left out is not taken by accident next time.
            assert!(view.ticked().is_empty());
        });

        click(cx, "undo-commit");
        assert!(last(root).starts_with("base\n"));
        view.read_with(cx, |view, cx| {
            assert_eq!(view.working_files().len(), 2);
            assert_eq!(view.new_commit.message.read(cx).value(), "Better");
            // Only that is staged now.
            assert!(view.takes_staged());
        });
        click(cx, "commit-files");
        assert_eq!(last(root), "Better\n\na.txt\n");
    }
}
