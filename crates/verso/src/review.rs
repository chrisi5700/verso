//! How much of what is on screen has been reviewed, and up to which commit the
//! reader has looked at everything.

use crate::command::Command;
use crate::document::Document;
use crate::project::{ChangedFile, CommitChanges, short};
use crate::reviewed::{Fingerprint, Reviewed};
use crate::theme::{self, rgb, ui};
use crate::window::{VersoWindow, command_button, count, ellipsis, muted, segments, warn};
use gpui::{Context, IntoElement, Task, Window, div, prelude::*};
use std::collections::HashMap;
use std::sync::Arc;
use verso_git::{Oid, Repository, Result};

/// Files read before the result is shown.
const AT_ONCE: usize = 16;

/// The changes in the files on screen.
pub(crate) struct Progress {
    /// By the version of the file.
    known: HashMap<Fingerprint, Arc<[Fingerprint]>>,
    reading: Task<()>,
    looking: Task<()>,
}

impl Default for Progress {
    fn default() -> Self {
        Self {
            known: HashMap::new(),
            reading: Task::ready(()),
            looking: Task::ready(()),
        }
    }
}

impl VersoWindow {
    /// Reads which changes there are in the files on screen.
    pub(crate) fn follow_progress(&mut self, cx: &mut Context<Self>) {
        let known = &self.progress.known;
        let new = self.changes().iter();
        let new = new.filter(|file| !known.contains_key(&file.fingerprint()));
        let new: Vec<_> = new.cloned().collect();
        let repository = self.repository.clone();
        self.progress.reading = cx.spawn(async move |this, cx| {
            for files in new.chunks(AT_ONCE) {
                let (files, repository) = (files.to_vec(), repository.clone());
                let read = cx.background_executor().spawn(async move {
                    let files = files.iter();
                    let read = files.map(|file| {
                        let changes = Document::fingerprints(&repository, file);
                        (file.fingerprint(), changes.into())
                    });
                    read.collect::<Vec<_>>()
                });
                let read = read.await;
                let shown = this.update(cx, |this, cx| {
                    this.progress.known.extend(read);
                    cx.notify();
                });
                if shown.is_err() {
                    return;
                }
            }
            // Fails only if the window has closed.
            let _ = this.update(cx, |this, cx| this.note_look(cx));
        });
    }

    /// The marks that make a file count as reviewed: one for every change, or
    /// one for the file if it has none, such as a picture.
    fn marks_of(&self, file: &ChangedFile) -> Vec<Fingerprint> {
        let version = file.fingerprint();
        match self.progress.known.get(&version) {
            Some(changes) if !changes.is_empty() => changes.to_vec(),
            _ => vec![version],
        }
    }

    pub(crate) fn is_done(&self, file: &ChangedFile) -> bool {
        let marks = self.marks_of(file);
        marks.into_iter().all(|mark| self.reviewed.contains(mark))
    }

    /// How many changes are reviewed, and how many there are. `None` until all
    /// files have been read.
    pub(crate) fn progress(&self) -> Option<(usize, usize)> {
        let (mut done, mut all) = (0, 0);
        for file in self.changes() {
            if !self.progress.known.contains_key(&file.fingerprint()) {
                return None;
            }
            let marks = self.marks_of(file);
            all += marks.len();
            let marks = marks.into_iter();
            done += marks.filter(|mark| self.reviewed.contains(*mark)).count();
        }
        Some((done, all))
    }

    /// Marks all changes in a folder, or everywhere if it is empty.
    pub(crate) fn mark_all(&mut self, folder: &str, window: &mut Window, cx: &mut Context<Self>) {
        let changes = self.changes().iter();
        let inside = changes.filter(|file| file.path.as_bytes().starts_with(folder.as_bytes()));
        let marks = inside.flat_map(|file| self.marks_of(file));
        let marks: Vec<_> = marks.collect();
        if let Err(error) = self.reviewed.set(marks, true) {
            let error = error.to_string();
            warn("The marks could not be saved", &error, window, cx);
        }
        self.note_look(cx);
        cx.notify();
    }

    /// Opens the next file with something left to review.
    pub(crate) fn next_open_file(&mut self, cx: &mut Context<Self>) {
        let files = self.changes();
        let here = self.file();
        let here = files
            .iter()
            .position(|file| here.is_some_and(|here| here.is_same(file)));
        let Some(here) = here else {
            return;
        };
        let after = files[here + 1..].iter().chain(&files[..here]);
        let next = after.into_iter().find(|file| !self.is_done(file)).cloned();
        if let Some(next) = next {
            self.remember_place();
            self.open(next, cx);
        }
    }

    /// Remembers how far the reader has looked. That is as far as what is on
    /// screen if all of it is reviewed and nothing before it is left out, or
    /// up to the last commit if they reviewed the changes before they were
    /// committed.
    pub(crate) fn note_look(&mut self, cx: &mut Context<Self>) {
        let done = self.progress().is_some_and(|(done, all)| done == all);
        let Some(snapshot) = self.snapshot.as_ref() else {
            return;
        };
        let looked = snapshot.looked.clone();
        let Some(looked) = looked.filter(|looked| *looked != snapshot.head) else {
            return;
        };
        let (start, end) = match &self.commit.changes {
            Some(shown) => (shown.start.clone(), shown.commit.oid.clone()),
            None => (snapshot.start.clone(), snapshot.head.clone()),
        };
        let head = snapshot.head.clone();
        let branch = snapshot.branch.clone().unwrap_or_default();
        let (repository, reviewed) = (self.repository.clone(), self.reviewed.clone());
        let check: Task<Result<Option<Oid>>> = cx.background_executor().spawn(async move {
            if done && goes_on(&repository, &looked, (&start, &end), &head)? {
                return Ok(Some(end));
            }
            let known = is_known(&repository, &looked, &head, &reviewed)?;
            Ok(known.then_some(head))
        });
        self.progress.looking = cx.spawn(async move |this, cx| {
            let Ok(Some(to)) = check.await else {
                return;
            };
            // Fails only if the window has closed.
            let _ = this.update(cx, |this, cx| {
                // It is only a convenience, so a failure is not worth a message.
                let _ = this.reviewed.set_looked(&branch, to.as_str());
                this.watch(cx);
            });
        });
    }

    /// Notes where to begin on a branch that was not looked at before: with
    /// its own commits.
    pub(crate) fn begin_looking(&mut self) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        if snapshot.looked.is_none() {
            let start = snapshot.fork.as_ref().unwrap_or(&snapshot.head);
            let branch = snapshot.branch.as_deref().unwrap_or_default();
            let _ = self.reviewed.set_looked(branch, start.as_str());
        }
    }

    /// Says what is new and how much is reviewed.
    pub(crate) fn progress_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let new = self.snapshot.as_ref().map_or(0, |s| s.new_commits);
        // Beside another commit or branch it would seem to be about that.
        let here = self.commit.changes.is_none() && self.can_show_new();
        let new = here.then(|| {
            let commits = match new {
                crate::project::Snapshot::MOST_NEW => format!("At least {new} new commits"),
                new => count(new, "new commit"),
            };
            div()
                .id("new-commits")
                .cursor_pointer()
                .text_color(rgb(theme::LINK))
                .hover(|text| text.underline())
                .child(format!("{commits} since your last look"))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.run(Command::ShowNew, window, cx);
                }))
        });
        let progress = self.progress().filter(|(_, all)| *all > 0);
        let progress = progress.map(|(done, all)| {
            let text = match done {
                _ if done == all => "Everything is reviewed".to_owned(),
                _ => format!("{done} of {all} reviewed"),
            };
            let mark = (done < all)
                .then(|| segments().child(command_button("Mark all", Command::MarkAll, false, cx)));
            div()
                .min_h(ui(26.))
                .flex()
                .items_center()
                .child(ellipsis(text).text_color(rgb(theme::MUTED)))
                .children(mark)
        });
        let whole = self.commit.changes.as_ref().filter(|c| c.branch.is_none());
        let from = whole.filter(|_| self.can_run(Command::ShowFrom, cx));
        let from = from.map(|shown| {
            div()
                .id("from-commit")
                .cursor_pointer()
                .text_color(rgb(theme::LINK))
                .hover(|text| text.underline())
                .child(format!("Everything from {} on", short(&shown.commit.oid)))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.run(Command::ShowFrom, window, cx);
                }))
        });
        let empty = new.is_none() && progress.is_none() && from.is_none();
        let reading = (self.progress().is_none()).then(|| muted("Reading the changes"));
        (!empty || reading.is_some()).then(|| {
            div()
                .px_3()
                .pb_2()
                .flex()
                .flex_col()
                .gap_1()
                .text_size(ui(12.))
                .children(from)
                .children(new)
                .children(progress)
                .children(reading)
        })
    }
}

/// Whether having seen everything from `start` to `end` moves the place up to
/// which the reader has looked, without passing over other commits.
fn goes_on(
    repository: &Repository,
    looked: &Oid,
    (start, end): (&Oid, &Oid),
    head: &Oid,
) -> Result<bool> {
    // Another branch says nothing about this one.
    if repository.merge_base(end, head)? != *end {
        return Ok(false);
    }
    let seen = repository.merge_base(looked, end)?;
    if seen == *end {
        return Ok(false);
    }
    let from_the_first = *start == repository.empty_tree()?;
    Ok(from_the_first || repository.merge_base(start, &seen)? == *start)
}

/// Whether everything committed since the last look was reviewed already.
fn is_known(
    repository: &Repository,
    looked: &Oid,
    head: &Oid,
    reviewed: &Reviewed,
) -> Result<bool> {
    // The commit looked at may have been replaced since.
    let start = repository.merge_base(looked, head)?;
    if start == *head {
        return Ok(false);
    }
    let files = CommitChanges::files(repository, &start, head)?;
    // Most often the first file already says no.
    Ok(files.iter().all(|file| {
        let changes = Document::fingerprints(repository, file);
        match changes.is_empty() {
            true => reviewed.contains(file.fingerprint()),
            false => changes.into_iter().all(|change| reviewed.contains(change)),
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::tests::{git, open, settle};
    use crate::project::{Base, Whole};
    use crate::window::REFRESH;
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use std::path::Path;

    fn commit(directory: &Path, name: &str, text: &str) {
        std::fs::write(directory.join(name), text).unwrap();
        git(directory, &["add", name]);
        git(directory, &["commit", "-qm", name]);
    }

    fn refresh(cx: &mut VisualTestContext) {
        for _ in 0..2 {
            cx.executor().advance_clock(REFRESH);
            settle(cx);
        }
    }

    fn run(view: &Entity<VersoWindow>, cx: &mut VisualTestContext, command: Command) {
        view.update_in(cx, |view, window, cx| view.run(command, window, cx));
        refresh(cx);
    }

    fn names(view: &VersoWindow) -> Vec<String> {
        let files = view.changes().iter();
        files.map(|file| file.path.to_string()).collect()
    }

    #[gpui::test]
    fn reviewed_work_stays_reviewed_and_only_new_commits_are_shown(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let (view, cx) = open(root, ["one\n", "two\n"], cx);
        refresh(cx);
        let state = |cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| {
                let new = view.snapshot.as_ref().unwrap().new_commits;
                (view.progress(), new)
            })
        };
        assert_eq!(state(cx), (Some((0, 1)), 0));
        run(&view, cx, Command::MarkAll);
        assert_eq!(state(cx), (Some((1, 1)), 0));

        // What was reviewed is committed, and more is done after it.
        commit(root, "a.txt", "two\n");
        commit(root, "b.txt", "new\n");
        refresh(cx);
        assert_eq!(state(cx), (Some((0, 0)), 2));
        run(&view, cx, Command::ShowNew);
        view.read_with(cx, |view, _| assert_eq!(names(view), ["a.txt", "b.txt"]));
        assert_eq!(state(cx), (Some((1, 2)), 2));

        // Having seen the rest, nothing is new. The list stays.
        run(&view, cx, Command::MarkAll);
        assert_eq!(state(cx), (Some((2, 2)), 0));

        // One commit alone does not stand for those before it.
        commit(root, "c.txt", "new\n");
        commit(root, "d.txt", "new\n");
        refresh(cx);
        run(&view, cx, Command::EarlierCommit);
        view.read_with(cx, |view, _| assert_eq!(names(view), ["d.txt"]));
        run(&view, cx, Command::MarkAll);
        assert_eq!(state(cx), (Some((1, 1)), 2));
        run(&view, cx, Command::EarlierCommit);
        // Together they do.
        run(&view, cx, Command::MarkAll);
        assert_eq!(state(cx), (Some((1, 1)), 0));

        // The commit itself is part of everything from it on.
        run(&view, cx, Command::ShowFrom);
        view.read_with(cx, |view, _| {
            assert!(view.commit.changes.is_none());
            assert_eq!(names(view), ["c.txt", "d.txt"]);
        });
        assert_eq!(state(cx), (Some((2, 2)), 0));
    }

    #[gpui::test]
    fn commits_of_reviewed_work_are_not_new(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let (view, cx) = open(root, ["one\n", "two\n"], cx);
        std::fs::write(root.join("b.txt"), "new\n").unwrap();
        refresh(cx);
        run(&view, cx, Command::MarkAll);
        let new = |cx: &mut VisualTestContext| {
            refresh(cx);
            view.read_with(cx, |view, _| view.snapshot.as_ref().unwrap().new_commits)
        };
        // One commit at a time, with nobody opening them.
        commit(root, "a.txt", "two\n");
        assert_eq!(new(cx), 0);
        commit(root, "b.txt", "new\n");
        assert_eq!(new(cx), 0);
        // Committed with one more change, it has to be looked at.
        std::fs::write(root.join("a.txt"), "three\n").unwrap();
        refresh(cx);
        run(&view, cx, Command::MarkAll);
        std::fs::write(root.join("c.txt"), "unseen\n").unwrap();
        git(root, &["add", "."]);
        git(root, &["commit", "-qm", "Both"]);
        assert_eq!(new(cx), 1);
        // So does what was not reviewed at all, on top of what was.
        run(&view, cx, Command::ShowNew);
        view.read_with(cx, |view, _| assert_eq!(view.progress(), Some((1, 2))));
        run(&view, cx, Command::MarkAll);
        assert_eq!(new(cx), 0);
    }

    #[gpui::test]
    fn marking_goes_on_to_the_next_file(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let (view, cx) = open(root, ["one\n", "two\n"], cx);
        std::fs::write(root.join("b.txt"), "new\n").unwrap();
        refresh(cx);
        view.update(cx, |view, cx| view.open(view.changes()[0].clone(), cx));
        settle(cx);
        for (file, done) in [("b.txt", 1), ("b.txt", 2)] {
            cx.simulate_keystrokes("alt-r");
            settle(cx);
            view.read_with(cx, |view, _| {
                assert_eq!(view.file().unwrap().path.to_string(), file);
                assert_eq!(view.progress(), Some((done, 2)));
            });
        }
    }

    #[gpui::test]
    fn a_branch_is_shown_without_checking_it_out(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let (view, cx) = open(root, ["one\n", "one\n"], cx);
        git(root, &["checkout", "-qb", "feat/x"]);
        commit(root, "x.txt", "x\n");
        commit(root, "y.txt", "y\n");
        git(root, &["checkout", "-q", "-"]);
        commit(root, "z.txt", "z\n");
        refresh(cx);
        view.update_in(cx, |view, window, cx| {
            let branch = Whole {
                name: "feat/x".into(),
                revision: "refs/heads/feat/x".into(),
                base: "HEAD".into(),
            };
            view.show_branch(branch, None, window, cx);
        });
        refresh(cx);
        view.read_with(cx, |view, cx| {
            assert_eq!(names(view), ["x.txt", "y.txt"]);
            assert_eq!(view.file().unwrap().path.to_string(), "x.txt");
            assert!(!view.can_run(Command::ShowFrom, cx));
        });
        assert!(!root.join("x.txt").exists());
        // Another branch says nothing about what is new on this one.
        run(&view, cx, Command::MarkAll);
        view.read_with(cx, |view, _| {
            assert_eq!(view.progress(), Some((2, 2)));
            let snapshot = view.snapshot.as_ref().unwrap();
            assert_eq!(
                (snapshot.new_commits, &snapshot.base),
                (1, &Base::LastCommit)
            );
        });
    }
}
