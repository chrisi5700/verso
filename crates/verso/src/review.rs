//! How much of what is on screen has been reviewed.

use crate::command::Command;
use crate::document::Document;
use crate::project::ChangedFile;
use crate::reviewed::Fingerprint;
use crate::theme::{self, rgb, ui};
use crate::window::{VersoWindow, command_button, ellipsis, segments, warn};
use gpui::{Context, IntoElement, Task, Window, div, prelude::*};
use std::collections::HashMap;
use std::sync::Arc;
use verso_git::Repository;

/// Files read before the result is shown.
const AT_ONCE: usize = 16;

/// The changes in the files on screen.
pub(crate) struct Progress {
    /// By the version of the file.
    known: HashMap<Fingerprint, Arc<[Fingerprint]>>,
    reading: Task<()>,
}

impl Default for Progress {
    fn default() -> Self {
        Self {
            known: HashMap::new(),
            reading: Task::ready(()),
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
                    read_ahead(&repository, &files);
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

    /// Says how much is reviewed.
    pub(crate) fn progress_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let text = match self.progress() {
            None => "Reading the changes".to_owned(),
            Some((_, 0)) => return None,
            Some((done, all)) if done == all => "Everything is reviewed".to_owned(),
            Some((done, all)) => format!("{done} of {all} reviewed"),
        };
        let mark = self
            .can_run(Command::MarkAll, cx)
            .then(|| segments().child(command_button("Mark all", Command::MarkAll, false, cx)));
        Some(
            div()
                .min_h(ui(26.))
                .flex()
                .items_center()
                .child(ellipsis(text).text_color(rgb(theme::MUTED)))
                .children(mark),
        )
    }
}

/// Gets the texts of many files at once.
pub(crate) fn read_ahead(repository: &Repository, files: &[ChangedFile]) {
    let versions = files.iter().filter(|file| !file.binary && !file.outside);
    repository.read_ahead(
        versions
            .flat_map(|file| [&file.before, &file.after])
            .flatten(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::tests::{git, open, settle};
    use crate::project::Whole;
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
    fn reviewed_work_stays_reviewed_when_it_is_committed(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let (view, cx) = open(root, ["one\n", "two\n"], cx);
        refresh(cx);
        run(&view, cx, Command::MarkAll);
        commit(root, "a.txt", "two\n");
        commit(root, "b.txt", "new\n");
        refresh(cx);
        view.read_with(cx, |view, _| assert_eq!(view.progress(), Some((0, 0))));
        // One commit at a time.
        for (name, done) in [("b.txt", 0), ("a.txt", 1)] {
            run(&view, cx, Command::EarlierCommit);
            view.read_with(cx, |view, _| {
                assert_eq!(names(view), [name]);
                assert_eq!(view.progress(), Some((done, 1)));
            });
        }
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
        view.read_with(cx, |view, _| {
            assert_eq!(names(view), ["x.txt", "y.txt"]);
            assert_eq!(view.file().unwrap().path.to_string(), "x.txt");
        });
        assert!(!root.join("x.txt").exists());
        run(&view, cx, Command::MarkAll);
        view.read_with(cx, |view, _| assert_eq!(view.progress(), Some((2, 2))));
    }
}
