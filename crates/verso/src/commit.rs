//! Looking at what one commit changed, in the same views as the changes in
//! the working tree. Its files open in tabs of their own, which cannot be
//! edited and close with it, so nothing happens to the files being worked on.

use crate::branches::ago;
use crate::command::Command;
use crate::project::{Base, ChangedFile, CommitChanges, Neighbours, Whole, short};
use crate::theme::{self, rgb, ui};
use crate::window::{VersoWindow, command_icon, ellipsis, hint, icon_segment, muted, warn};
use gpui::{
    Context, FontWeight, IntoElement, SharedString, Task, Window, div, prelude::*, px, svg,
};
use verso_core::RepoPath;
use verso_git::Commit;

/// The commit on screen, if there is one instead of the working tree.
pub(crate) struct Shown {
    pub changes: Option<CommitChanges>,
    /// The tab to come back to.
    back: Option<usize>,
    reading: Task<()>,
}

impl Default for Shown {
    fn default() -> Self {
        Self {
            changes: None,
            back: None,
            reading: Task::ready(()),
        }
    }
}

impl VersoWindow {
    /// The changes to look at: those of a commit or of the working tree.
    pub(crate) fn changes(&self) -> &[ChangedFile] {
        match &self.commit.changes {
            Some(commit) => &commit.files,
            None => self.snapshot.as_ref().map_or(&[], |s| &s.files),
        }
    }

    /// Shows what a commit changed, starting with the given file.
    pub(crate) fn show_commit(
        &mut self,
        commit: Commit,
        path: Option<RepoPath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.map_open = false;
        cx.notify();
        let shown = self.commit.changes.as_ref();
        if shown.is_some_and(|c| c.commit.oid == commit.oid && c.branch.is_none()) {
            // An earlier request must not replace it any more.
            self.commit.reading = Task::ready(());
            self.show_files(self.changes_panel, cx);
            self.open_from_commit(path.as_ref(), cx);
            return;
        }
        let repository = self.repository.clone();
        self.show_read(
            move || CommitChanges::read(&repository, commit),
            path,
            window,
            cx,
        );
    }

    /// Shows everything on a branch, which need not be checked out.
    pub(crate) fn show_branch(
        &mut self,
        branch: Whole,
        path: Option<RepoPath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.map_open = false;
        cx.notify();
        let repository = self.repository.clone();
        self.show_read(
            move || CommitChanges::read_branch(&repository, branch),
            path,
            window,
            cx,
        );
    }

    pub(crate) fn show_read(
        &mut self,
        read: impl FnOnce() -> verso_git::Result<CommitChanges> + Send + 'static,
        path: Option<RepoPath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let read = cx.background_executor().spawn(async move { read() });
        self.commit.reading = cx.spawn_in(window, async move |this, cx| {
            let read = read.await;
            // Fails only if the window has closed.
            let _ = this.update_in(cx, |this, window, cx| match read {
                Ok(changes) => {
                    match &this.commit.changes {
                        Some(_) => this.close_commit_tabs(),
                        None => this.commit.back = this.current_id(),
                    }
                    this.commit.changes = Some(changes);
                    this.show_files(this.changes_panel, cx);
                    this.follow_progress(cx);
                    this.open_from_commit(path.as_ref(), cx);
                }
                Err(error) => warn(
                    "These commits could not be read",
                    &error.to_string(),
                    window,
                    cx,
                ),
            });
        });
    }

    fn open_from_commit(&mut self, path: Option<&RepoPath>, cx: &mut Context<Self>) {
        let files = self.changes();
        let wanted = path.and_then(|path| files.iter().find(|file| file.path == *path));
        if let Some(file) = wanted.or(files.first()).cloned() {
            self.open(file, cx);
        }
    }

    /// Goes back to the changes in the working tree.
    pub(crate) fn leave_commit(&mut self, cx: &mut Context<Self>) {
        self.commit.reading = Task::ready(());
        if self.commit.changes.take().is_none() {
            return;
        }
        self.close_commit_tabs();
        if let Some(back) = self.commit.back.take() {
            self.go_to_tab(back);
        }
        self.arrange();
        self.follow_changes(cx);
        self.follow_progress(cx);
        cx.notify();
        self.search_again(cx);
    }

    /// Whether there is a commit before or after what is shown. The working
    /// tree comes after the last commit.
    pub(crate) fn can_step(&self, earlier: bool) -> bool {
        match (&self.commit.changes, earlier) {
            (None, _) => earlier && self.snapshot.is_some(),
            (Some(commit), true) => commit.neighbours.earlier.is_some(),
            (Some(commit), false) => commit.neighbours.later.is_some() || commit.neighbours.last,
        }
    }

    pub(crate) fn step(&mut self, earlier: bool, window: &mut Window, cx: &mut Context<Self>) {
        let next = self.commit.changes.as_ref().map(|commit| {
            let next = &commit.neighbours;
            if earlier { &next.earlier } else { &next.later }.clone()
        });
        match next {
            Some(Some(commit)) => self.show_commit(commit, None, window, cx),
            Some(None) => self.leave_commit(cx),
            None => self.show_last_commit(window, cx),
        }
    }

    fn show_last_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let repository = self.repository.clone();
        let find = cx.background_executor().spawn(async move {
            let head = repository.head()?;
            Ok::<_, verso_git::Error>(repository.commits(&[&head], &[], 1)?.pop())
        });
        self.commit.reading = cx.spawn_in(window, async move |this, cx| {
            let found = find.await;
            // Fails only if the window has closed.
            let _ = this.update_in(cx, |this, window, cx| match found {
                Ok(Some(commit)) => this.show_commit(commit, None, window, cx),
                Ok(None) => warn("There are no commits yet", "", window, cx),
                Err(error) => warn(
                    "The last commit could not be read",
                    &error.to_string(),
                    window,
                    cx,
                ),
            });
        });
    }

    /// Finds out what is around the commit on screen after something else was
    /// committed or checked out.
    pub(crate) fn follow_commit(&mut self, cx: &mut Context<Self>) {
        let shown = self.commit.changes.as_ref();
        let Some(shown) = shown.filter(|shown| shown.branch.is_none()) else {
            return;
        };
        let (repository, commit) = (self.repository.clone(), shown.commit.clone());
        cx.spawn(async move |this, cx| {
            let of = commit.oid.clone();
            let read = cx
                .background_executor()
                .spawn(async move { Neighbours::read(&repository, &commit) });
            let Ok(neighbours) = read.await else {
                return;
            };
            // Fails only if the window has closed.
            let _ = this.update(cx, |this, cx| {
                let shown = this.commit.changes.as_mut();
                if let Some(shown) = shown.filter(|shown| shown.commit.oid == of) {
                    shown.neighbours = neighbours;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Says what the changes below it are, and leads to those of commits.
    pub(crate) fn commit_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let shown = self.commit.changes.as_ref();
        let label = match (shown, &self.snapshot) {
            (Some(shown), _) => shown.name(),
            (None, None) => String::new(),
            (None, Some(snapshot)) => match (&snapshot.base, snapshot.main) {
                (Base::Branch { base, .. }, _) => format!("Changes since {base}"),
                (Base::MainBranch, Some(main)) => format!("Changes since {main}"),
                (Base::LastLook(_), _) => "New since your last look".to_owned(),
                (Base::From(commit), _) => format!("Everything from {} on", short(commit)),
                _ => "Uncommitted changes".to_owned(),
            },
        };
        let icon = |path: &'static str| {
            let icon = svg().path(path).size(ui(14.)).flex_none();
            icon.text_color(rgb(theme::MUTED))
        };
        let choose = div()
            .id("choose-commit")
            .flex_1()
            .min_w_0()
            .h(ui(24.))
            .px(ui(6.))
            .flex()
            .items_center()
            .gap_2()
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|style| style.bg(rgb(theme::HOVERED)))
            .child(ellipsis(label))
            .child(icon("icons/chevron-down.svg"));
        let choose =
            hint(choose, Command::ShowCommit).on_click(cx.listener(|this, _, window, cx| {
                this.run(Command::ShowCommit, window, cx);
            }));
        let mut step = |icon, command, earlier| {
            match self.can_step(earlier) {
                true => command_icon(icon, command, false, cx),
                false => hint(icon_segment(command.id(), icon, false), command)
                    .opacity(0.35)
                    .cursor_default(),
            }
            .px(ui(5.))
            .rounded(px(4.))
        };
        let earlier = step("chevron-left", Command::EarlierCommit, true);
        let later = step("chevron-right", Command::LaterCommit, false);
        let bar = div()
            .flex_none()
            .h(ui(32.))
            .px(ui(6.))
            .flex()
            .items_center()
            .child(choose)
            .child(earlier)
            .child(later)
            .children(shown.map(|_| {
                let close = command_icon("x", Command::ShowWorkingTree, false, cx);
                close.px(ui(5.)).rounded(px(4.))
            }));
        div()
            .flex_none()
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .child(bar)
            .children(shown.map(about))
            .children(self.progress_bar(cx))
    }
}

/// Undoes the line breaks that only keep the lines of a message short, as the
/// panel has another width. Lists and indented lines stay as they are.
fn joined(message: &str) -> String {
    let mut text = String::new();
    let mut open = false;
    for line in message.lines() {
        let own = line.is_empty() || line.starts_with([' ', '\t', '-', '*', '#', '>', '|']);
        // Such as "Co-Authored-By: someone".
        let named = line.split_once(": ");
        let trailer = named.is_some_and(|(name, _)| name.contains('-') && !name.contains(' '));
        let own = own || trailer || line.starts_with(|c: char| c.is_ascii_digit());
        if !text.is_empty() {
            text.push(if open && !own { ' ' } else { '\n' });
        }
        text.push_str(line);
        open = !line.is_empty() && !line.starts_with([' ', '\t', '#', '|']) && !trailer;
    }
    text
}

/// The title, author, time and message of a commit.
fn about(shown: &CommitChanges) -> impl IntoElement + use<> {
    let commit = &shown.commit;
    let merge = commit.parents.len() > 1 && shown.branch.is_none();
    let title = match &shown.branch {
        Some(branch) => format!("Compared with {}", branch.base),
        None => commit.title.clone(),
    };
    let message = SharedString::from(joined(&shown.message));
    div()
        .px_3()
        .pb_2()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().font_weight(FontWeight::MEDIUM).child(title))
        .child(
            muted(format!("{}, {}", commit.author, ago(commit.time)))
                .truncate()
                .text_size(ui(12.)),
        )
        .children(merge.then(|| {
            // Otherwise the many files would be a surprise.
            div()
                .text_size(ui(12.))
                .text_color(rgb(theme::MUTED))
                .child("A merge: these are all the changes it brought in.")
        }))
        .children((!message.is_empty()).then(|| {
            div()
                // Another commit starts at the top again.
                .id(SharedString::from(format!("message-{}", commit.oid)))
                .max_h(ui(110.))
                .overflow_y_scroll()
                .text_size(ui(12.))
                .child(message)
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::tests::{git, open, settle};
    use crate::window::Files;
    use gpui::{TestAppContext, VisualTestContext};
    use std::path::Path;
    use std::time::Duration;

    /// The commit on screen, the open files and the text of the current one.
    fn state(view: &VersoWindow) -> (Option<String>, Vec<String>, String) {
        let commit = view.commit.changes.as_ref();
        let tabs = view.tabs.iter().map(|tab| match &tab.file.commit {
            Some(_) => format!("old {}", tab.file.path),
            None => tab.file.path.to_string(),
        });
        let text = view.code().document();
        let text = text.map(|document| document.after.buffer.text().to_string());
        let title = commit.map(|shown| shown.commit.title.clone());
        (title, tabs.collect(), text.unwrap_or_default())
    }

    fn check(
        view: &gpui::Entity<VersoWindow>,
        cx: &mut VisualTestContext,
        (title, tabs, text): (Option<&str>, &[&str], &str),
    ) {
        settle(cx);
        view.read_with(cx, |view, _| {
            let tabs = tabs.iter().map(|tab| (*tab).to_owned()).collect();
            let wanted = (title.map(String::from), tabs, text.to_owned());
            assert_eq!(state(view), wanted);
        });
    }

    fn commit(directory: &Path, name: &str, text: &str, title: &str) {
        std::fs::write(directory.join(name), text).unwrap();
        git(directory, &["add", name]);
        git(directory, &["commit", "-qm", title]);
    }

    #[test]
    fn only_line_breaks_for_width_are_undone() {
        let message =
            "One long\nsentence.\n\n- a\n  b\n- c\nd\n\nSigned-off-by: A\nCo-Authored-By: B";
        let wanted = "One long sentence.\n\n- a\n  b\n- c d\n\nSigned-off-by: A\nCo-Authored-By: B";
        assert_eq!(joined(message), wanted);
    }

    #[gpui::test]
    fn commits_are_walked_through_and_edits_stay(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let (view, cx) = open(root, ["one\n", "one\n"], cx);
        commit(root, "a.txt", "two\n", "Second");
        commit(root, "b.txt", "new\n", "Third");
        cx.executor().advance_clock(Duration::from_secs(3));
        settle(cx);
        view.update(cx, |view, cx| view.open_path(&RepoPath::new("a.txt"), cx));
        settle(cx);
        cx.simulate_input("x");
        check(&view, cx, (None, &["a.txt"], "xtwo\n"));

        let run = |cx: &mut VisualTestContext, command| {
            view.update_in(cx, |view, window, cx| view.run(command, window, cx));
        };
        run(cx, Command::EarlierCommit);
        check(&view, cx, (Some("Third"), &["a.txt", "old b.txt"], "new\n"));
        // An added file has nothing to compare with.
        view.read_with(cx, |view, _| assert!(!view.code().can_compare()));

        run(cx, Command::EarlierCommit);
        check(
            &view,
            cx,
            (Some("Second"), &["a.txt", "old a.txt"], "two\n"),
        );
        view.update(cx, |view, cx| {
            assert!(view.code().can_compare() && view.code().has_changes());
            assert!(!view.code().can_edit() && !view.can_ask_language());
            assert_eq!(view.files().len(), 1);
            // All files are those on disk.
            view.show_files(Files::All, cx);
            assert!(view.files().is_empty());
        });
        cx.simulate_input("y");
        check(
            &view,
            cx,
            (Some("Second"), &["a.txt", "old a.txt"], "two\n"),
        );

        run(cx, Command::EarlierCommit);
        check(&view, cx, (Some("base"), &["a.txt", "old a.txt"], "one\n"));
        view.read_with(cx, |view, _| {
            assert!(!view.can_step(true) && view.can_step(false));
        });

        for (title, name, text) in [
            ("Second", "old a.txt", "two\n"),
            ("Third", "old b.txt", "new\n"),
        ] {
            run(cx, Command::LaterCommit);
            check(&view, cx, (Some(title), &["a.txt", name], text));
        }
        // After the last commit comes the working tree, with the edits.
        run(cx, Command::LaterCommit);
        check(&view, cx, (None, &["a.txt"], "xtwo\n"));
        view.read_with(cx, |view, _| {
            assert!(view.code().is_unsaved() && view.code().can_edit());
        });
    }

    #[gpui::test]
    fn every_way_to_list_changes_opens_the_version_in_the_commit(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let (view, cx) = open(root, ["one\n", "one\n"], cx);
        std::fs::create_dir(root.join("src")).unwrap();
        commit(root, "src/b.txt", "then\n", "Second");
        // Both differ from the commit now, and only one of them was in it.
        std::fs::write(root.join("src/b.txt"), "now\n").unwrap();
        std::fs::write(root.join("a.txt"), "now\n").unwrap();
        cx.executor().advance_clock(Duration::from_secs(3));
        settle(cx);
        view.update_in(cx, |view, window, cx| {
            view.tabs.clear();
            view.run(Command::EarlierCommit, window, cx);
        });
        let opened = (Some("Second"), &["old src/b.txt"][..], "then\n");
        check(&view, cx, opened);
        for command in [
            Command::ChangesAsList,
            Command::ChangesAsTree,
            Command::ChangesByPurpose,
        ] {
            view.update_in(cx, |view, window, cx| {
                view.close_commit_tabs();
                view.run(command, window, cx);
            });
            settle(cx);
            // The first file, below the headings and folders.
            let bounds = cx.debug_bounds("changed-file").expect("a file is listed");
            cx.simulate_click(bounds.center(), gpui::Modifiers::default());
            check(&view, cx, opened);
        }
    }

    #[gpui::test]
    fn a_commit_is_found_by_title_and_followed_by_new_ones(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let (view, cx) = open(root, ["one\n", "one\n"], cx);
        commit(root, "a.txt", "two\n", "Make it better");
        cx.simulate_keystrokes("ctrl-shift-h");
        settle(cx);
        cx.simulate_input("better");
        cx.simulate_keystrokes("enter");
        check(&view, cx, (Some("Make it better"), &["old a.txt"], "two\n"));

        // An agent goes on committing meanwhile.
        commit(root, "a.txt", "three\n", "Even better");
        cx.executor().advance_clock(Duration::from_secs(3));
        check(&view, cx, (Some("Make it better"), &["old a.txt"], "two\n"));
        view.update_in(cx, |view, window, cx| {
            view.run(Command::LaterCommit, window, cx)
        });
        check(&view, cx, (Some("Even better"), &["old a.txt"], "three\n"));
        view.update_in(cx, |view, window, cx| {
            view.run(Command::ShowWorkingTree, window, cx);
        });
        check(&view, cx, (None, &[], ""));
    }

    #[gpui::test]
    fn a_merge_shows_what_it_brought_in(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let (view, cx) = open(root, ["one\n", "one\n"], cx);
        git(root, &["switch", "-qc", "side"]);
        commit(root, "b.txt", "b\n", "On the side");
        git(root, &["switch", "-q", "main"]);
        commit(root, "a.txt", "two\n", "On main");
        git(
            root,
            &["merge", "-q", "--no-ff", "-m", "Merge side", "side"],
        );
        let run = |cx: &mut VisualTestContext, command| {
            view.update_in(cx, |view, window, cx| view.run(command, window, cx));
        };
        run(cx, Command::EarlierCommit);
        check(&view, cx, (Some("Merge side"), &["old b.txt"], "b\n"));
        run(cx, Command::EarlierCommit);
        check(&view, cx, (Some("On main"), &["old a.txt"], "two\n"));
        run(cx, Command::LaterCommit);
        check(&view, cx, (Some("Merge side"), &["old b.txt"], "b\n"));
    }
}
