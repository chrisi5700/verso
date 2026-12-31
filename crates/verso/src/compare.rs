//! What the changes on screen are compared with. There are three ways to look:
//! at what is not committed, at everything the branch or pull request brings
//! into the one it goes into, and at one commit after the other.

use crate::branches::ago;
use crate::command::Command;
use crate::commit::{Coming, about};
use crate::map::{commit_dot, incoming_dot, tag};
use crate::project::{Base, Snapshot};
use crate::theme::{self, rgb, ui};
use crate::window::{
    VersoWindow, command_icon, count, ellipsis, hint, list_row, muted, segment, segments,
};
use gpui::{AnyElement, Context, IntoElement, Window, div, prelude::*, px, uniform_list};
use verso_git::{Commit, Oid};

/// How many commits are listed before one has to scroll.
const ROWS: usize = 7;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Look {
    Uncommitted,
    /// All of the branch, with what is not committed yet.
    Branch,
    Commits,
    /// Another branch, which is not checked out.
    Elsewhere,
}

/// A line in the list of commits.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Row {
    Title(String),
    /// The place of one that is only on the remote.
    Incoming(usize),
    /// The place of one that is here, and whether another one is above it.
    Here(usize, bool),
    /// Where the branch began.
    End,
}

impl Row {
    fn all(snapshot: &Snapshot) -> Vec<Self> {
        let mut rows = Vec::new();
        match &snapshot.apart {
            None => rows.extend((0..snapshot.commits.len()).map(|at| Self::Here(at, at > 0))),
            Some(apart) => {
                let title = |text: &str, count: usize| match count {
                    Snapshot::MOST_COMMITS => Self::Title(format!("{text} {count}+")),
                    _ => Self::Title(format!("{text} {count}")),
                };
                if !apart.incoming.is_empty() {
                    rows.push(title("Incoming", apart.incoming.len()));
                    rows.extend((0..apart.incoming.len()).map(Self::Incoming));
                }
                let is_own = |at: &usize| apart.own.contains(&snapshot.commits[*at].oid);
                let (own, both) = (0..snapshot.commits.len()).partition::<Vec<_>, _>(is_own);
                let here = |places: Vec<usize>| {
                    let places = places.into_iter().enumerate();
                    places.map(|(row, at)| Self::Here(at, row > 0))
                };
                if !own.is_empty() {
                    rows.push(title("To push", own.len()));
                    rows.extend(here(own));
                }
                if !both.is_empty() {
                    rows.push(Self::Title("On both sides".into()));
                    rows.extend(here(both));
                }
            }
        }
        // Only if the first one of them is listed.
        let whole = snapshot.own && snapshot.commits.len() < Snapshot::MOST_COMMITS;
        rows.extend((whole && snapshot.fork.is_some()).then_some(Self::End));
        rows
    }
}

impl VersoWindow {
    /// How the reader looks at changes, even if those are still being read.
    pub(crate) fn look(&self) -> Look {
        match (&self.commit.coming, &self.commit.changes) {
            (Some(Coming::Commit(_)), _) => Look::Commits,
            (Some(Coming::Other), _) => Look::Elsewhere,
            (None, Some(shown)) if shown.branch.is_some() => Look::Elsewhere,
            (None, Some(_)) => Look::Commits,
            (None, None) => {
                let fork = self.snapshot.as_ref().is_some_and(|s| s.fork.is_some());
                match self.base {
                    Base::Branch if fork => Look::Branch,
                    _ => Look::Uncommitted,
                }
            }
        }
    }

    /// Whether what is listed is not yet what the reader asked for.
    pub(crate) fn is_reading_changes(&self) -> bool {
        let Some(snapshot) = &self.snapshot else {
            return true;
        };
        match (&self.commit.coming, &self.commit.changes) {
            (Some(_), _) => true,
            (None, Some(_)) => false,
            (None, None) => snapshot.base != self.base && snapshot.fork.is_some(),
        }
    }

    /// Shows the changes since the last commit or since the branch left the one
    /// it goes into.
    pub(crate) fn set_base(&mut self, base: Base, cx: &mut Context<Self>) {
        let same = self.base == base;
        self.base = base;
        self.leave_commit(cx);
        if !same {
            self.watch(cx);
        }
        self.show_files(self.changes_panel, cx);
    }

    /// Shows the commits, beginning with the newest one.
    pub(crate) fn show_commits(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let newest = self.snapshot.as_ref().and_then(|s| s.commits.first());
        if let Some(newest) = newest.cloned().filter(|_| self.look() != Look::Commits) {
            self.show_commit(newest, None, window, cx);
        }
        self.show_files(self.changes_panel, cx);
    }

    /// The choice between the ways to look, and what is compared with what.
    pub(crate) fn compare_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let look = self.look();
        let snapshot = self.snapshot.as_ref();
        let choice = |label: String, of: Look, command: Command| {
            hint(segment(label, look == of), command)
                .debug_selector(|| format!("look-{of:?}"))
                .px(ui(8.))
                .on_click(cx.listener(move |this, _, window, cx| this.run(command, window, cx)))
        };
        let choices =
            snapshot.map(|snapshot| {
                let number = |text: &str, number: usize| match number {
                    0 => text.to_owned(),
                    Snapshot::MOST_COMMITS => format!("{text} {number}+"),
                    _ => format!("{text} {number}"),
                };
                let branch = snapshot.fork.as_ref().map(|fork| match fork.pull {
                    Some(pull) => format!("PR #{pull}"),
                    None => "Branch".to_owned(),
                });
                let own = if snapshot.own {
                    snapshot.commits.len()
                } else {
                    0
                };
                segments()
                    .child(choice(
                        number("Uncommitted", snapshot.uncommitted),
                        Look::Uncommitted,
                        Command::ShowUncommitted,
                    ))
                    .children(branch.map(|label| choice(label, Look::Branch, Command::ShowBranch)))
                    .children((!snapshot.commits.is_empty()).then(|| {
                        choice(number("Commits", own), Look::Commits, Command::ShowCommits)
                    }))
            });
        let shown = self.commit.changes.as_ref();
        let close = (look == Look::Elsewhere).then(|| {
            let close = command_icon("x", Command::ShowWorkingTree, false, cx);
            close.px(ui(5.)).rounded(px(4.))
        });
        let whole = shown.filter(|_| look == Look::Elsewhere);
        let below = match look {
            Look::Commits => Some(self.commit_list(cx)),
            Look::Elsewhere => whole.map(|shown| about(shown).into_any_element()),
            _ => snapshot.map(|snapshot| compared(snapshot, look).into_any_element()),
        };
        let one = shown.filter(|_| look == Look::Commits && self.commit.coming.is_none());
        div()
            .flex_none()
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .child(
                div()
                    .h(ui(36.))
                    .px(ui(10.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .overflow_hidden()
                    .children(choices)
                    .child(div().flex_1())
                    .children(close),
            )
            .children(below)
            .children(one.map(about))
    }

    /// How much of the files below is reviewed, and how they are arranged.
    pub(crate) fn files_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let state = match self.is_reading_changes() {
            true => "Reading the changes\u{2026}".to_owned(),
            false => self.review_state()?,
        };
        let button = |icon, command, cx: &mut Context<Self>| {
            command_icon(icon, command, self.is_on(command), cx).px(ui(6.))
        };
        let mark = self.can_run(Command::MarkAll, cx);
        let mark = mark.then(|| segments().child(button("check-check", Command::MarkAll, cx)));
        let views = (!self.files().is_empty()).then(|| {
            segments()
                .child(button("list", Command::ChangesAsList, cx))
                .child(button("list-tree", Command::ChangesAsTree, cx))
                .child(button("shapes", Command::ChangesByPurpose, cx))
        });
        Some(
            div()
                .flex_none()
                .h(ui(38.))
                .px_3()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    ellipsis(state)
                        .text_size(ui(12.))
                        .text_color(rgb(theme::MUTED)),
                )
                .children(mark)
                .children(views),
        )
    }

    /// The commits of the branch, newest first, and what they came after.
    fn commit_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(snapshot) = &self.snapshot else {
            return div().into_any_element();
        };
        let rows = Row::all(snapshot);
        let count = rows.len();
        let note = (!snapshot.own && snapshot.fork.is_some())
            .then_some("The branch has no commits of its own. These came before it.");
        let list = uniform_list(
            "commits",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                let rows = rows.get(range).unwrap_or_default().iter();
                rows.map(|row| this.commit_line(row, cx)).collect()
            }),
        );
        let more = div()
            .id("find-commit")
            .px_3()
            .py_1()
            .text_size(ui(12.))
            .text_color(rgb(theme::LINK))
            .cursor_pointer()
            .hover(|text| text.underline())
            .child("Find another commit\u{2026}");
        // Otherwise it is above them.
        let push = snapshot.apart.is_none().then_some(snapshot.unpushed.len());
        let push = push.filter(|&count| count > 0);
        let push = push.map(|count| {
            // Not all of them are listed.
            let more = if count < Snapshot::MOST_COMMITS {
                ""
            } else {
                "+"
            };
            div()
                .ml_auto()
                .text_size(ui(12.))
                .text_color(rgb(theme::PARTIAL))
                .child(format!("{count}{more} to push"))
        });
        let more = hint(more, Command::ShowCommit).on_click(cx.listener(|this, _, window, cx| {
            this.run(Command::ShowCommit, window, cx);
        }));
        div()
            .children(note.map(|note| {
                let note = muted(note).flex_shrink(1.).text_size(ui(12.));
                div().px_3().pb_1().child(note)
            }))
            .child(list.h(ui(24. * count.min(ROWS) as f32)))
            .child(
                div()
                    .pr_3()
                    .flex()
                    .items_center()
                    .child(more)
                    .children(push),
            )
            .into_any_element()
    }

    fn commit_line(&self, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        let Some(snapshot) = &self.snapshot else {
            return div().into_any_element();
        };
        let (index, commit, above, incoming) = match row {
            Row::Title(title) => {
                return div()
                    .h(ui(24.))
                    .px_3()
                    .flex()
                    .items_center()
                    .child(muted(title.clone()).text_size(ui(12.)))
                    .into_any_element();
            }
            Row::Incoming(index) => {
                let apart = snapshot.apart.as_ref();
                let commit = apart.and_then(|apart| apart.incoming.get(*index));
                (*index, commit, *index > 0, true)
            }
            Row::Here(index, above) => (*index, snapshot.commits.get(*index), *above, false),
            Row::End => (0, None, true, false),
        };
        let Some(commit) = commit else {
            let base = snapshot.fork.as_ref().map(|fork| fork.base.as_str());
            return div()
                .h(ui(24.))
                .px_3()
                .flex()
                .items_center()
                .gap_2()
                .child(commit_dot(theme::MUTED, true, true))
                .child(
                    ellipsis(format!("Branched off from {}", base.unwrap_or_default()))
                        .text_size(ui(12.))
                        .text_color(rgb(theme::MUTED)),
                )
                .into_any_element();
        };
        let on = self.chosen_commit() == Some(&commit.oid);
        let last = index + 1 == snapshot.commits.len() && !snapshot.own;
        let target: Commit = commit.clone();
        let (id, dot) = match (incoming, snapshot.unpushed.contains(&commit.oid)) {
            (true, _) => ("incoming", incoming_dot(above)),
            (_, true) => ("commit", commit_dot(theme::PARTIAL, above, last)),
            _ => ("commit", commit_dot(theme::ACCENT, above, last)),
        };
        list_row((id, index), on)
            .debug_selector(move || format!("{id}-line-{index}"))
            .child(dot)
            .child(ellipsis(commit.title.clone()))
            .children((index == 0 && snapshot.apart.is_none()).then(|| tag("Newest")))
            .child(muted(ago(commit.time)).text_size(ui(11.)))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.show_commit(target.clone(), None, window, cx);
            }))
            .into_any_element()
    }

    /// The commit the reader asked for last, if they look at one.
    fn chosen_commit(&self) -> Option<&Oid> {
        match (&self.commit.coming, &self.commit.changes) {
            (Some(Coming::Commit(oid)), _) => Some(oid),
            (Some(Coming::Other), _) => None,
            (None, shown) => shown.as_ref().map(|shown| &shown.commit.oid),
        }
    }
}

/// Says what is compared with what.
fn compared(snapshot: &Snapshot, look: Look) -> impl IntoElement + use<> {
    let small = |text: String| {
        div()
            .text_size(ui(12.))
            .text_color(rgb(theme::MUTED))
            .child(text)
    };
    let part = div().px_3().pb_2().flex().flex_col().gap_1();
    match (&snapshot.fork, look) {
        (Some(fork), Look::Branch) => {
            let branch = snapshot.branch.clone().unwrap_or("Detached HEAD".into());
            let more = match snapshot.uncommitted {
                0 => String::new(),
                files => format!(", with {}", count(files, "uncommitted file")),
            };
            part.child(ellipsis(format!("{branch} \u{2192} {}", fork.base)))
                .child(small(format!(
                    "Everything since it left {}{more}",
                    fork.base
                )))
        }
        _ => {
            let last = snapshot.commits.first().map(|commit| &commit.title);
            part.child(small(match last {
                Some(title) => {
                    format!("Your files compared with the last commit, \u{201c}{title}\u{201d}")
                }
                None => "Nothing was committed yet".to_owned(),
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::tests::{git, open, settle};
    use crate::window::REFRESH;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    #[gpui::test]
    fn the_branch_and_each_commit_are_one_click_away(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let (view, cx) = open(root, ["one\n", "one\n"], cx);
        git(root, &["switch", "-qc", "topic"]);
        for name in ["first.txt", "second.txt"] {
            std::fs::write(root.join(name), "new\n").unwrap();
            git(root, &["add", name]);
            git(root, &["commit", "-qm", name]);
        }
        std::fs::write(root.join("loose.txt"), "new\n").unwrap();
        let state = |cx: &mut VisualTestContext| {
            for _ in 0..2 {
                cx.executor().advance_clock(REFRESH);
                settle(cx);
            }
            view.read_with(cx, |view, _| {
                assert!(!view.is_reading_changes());
                let files = view.changes().iter().map(|file| file.path.to_string());
                (view.look(), files.collect::<Vec<_>>())
            })
        };
        let click = |cx: &mut VisualTestContext, what: &'static str| {
            let place = cx.debug_bounds(what).expect(what).center();
            cx.simulate_click(place, Modifiers::default());
        };
        let names = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        assert_eq!(state(cx), (Look::Uncommitted, names(&["loose.txt"])));
        view.update_in(cx, |view, window, cx| {
            view.run(Command::ShowChanges, window, cx);
        });
        settle(cx);
        click(cx, "look-Branch");
        let all = names(&["first.txt", "second.txt", "loose.txt"]);
        assert_eq!(state(cx), (Look::Branch, all));
        // The newest one is on top.
        click(cx, "look-Commits");
        assert_eq!(state(cx), (Look::Commits, names(&["second.txt"])));
        click(cx, "commit-line-1");
        assert_eq!(state(cx), (Look::Commits, names(&["first.txt"])));
        assert!(cx.debug_bounds("commit-line-2").is_none());
        // The choice shows at once, and that it takes a moment.
        view.update_in(cx, |view, window, cx| {
            view.run(Command::ShowUncommitted, window, cx);
            assert!(view.is_reading_changes() && view.look() == Look::Uncommitted);
        });
        assert_eq!(state(cx), (Look::Uncommitted, names(&["loose.txt"])));
    }

    #[gpui::test]
    fn commits_to_push_are_known_until_they_are_pushed(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let there = tempfile::tempdir().unwrap();
        let root = directory.path();
        let (view, cx) = open(root, ["one\n", "one\n"], cx);
        git(there.path(), &["init", "-q", "--bare"]);
        git(root, &["switch", "-qc", "topic"]);
        git(
            root,
            &["remote", "add", "origin", there.path().to_str().unwrap()],
        );
        git(root, &["push", "-q", "origin", "topic"]);
        git(root, &["commit", "-q", "--allow-empty", "-m", "more"]);
        let unpushed = |cx: &mut VisualTestContext| {
            for _ in 0..2 {
                cx.executor().advance_clock(REFRESH);
                settle(cx);
            }
            view.read_with(cx, |view, _| view.snapshot.as_ref().unwrap().unpushed.len())
        };
        assert_eq!(unpushed(cx), 1);
        git(root, &["push", "-q", "origin", "topic"]);
        assert_eq!(unpushed(cx), 0);

        // The remote gets one that is not here.
        git(root, &["commit", "-q", "--allow-empty", "-m", "theirs"]);
        git(root, &["push", "-q", "origin", "topic"]);
        git(root, &["reset", "-q", "--hard", "HEAD~1"]);
        git(root, &["commit", "-q", "--allow-empty", "-m", "mine"]);
        assert_eq!(unpushed(cx), 1);
        let rows = view.read_with(cx, |view, _| Row::all(view.snapshot.as_ref().unwrap()));
        let title = |text: &str| Row::Title(text.into());
        let expected = [
            title("Incoming 1"),
            Row::Incoming(0),
            title("To push 1"),
            Row::Here(0, false),
            title("On both sides"),
            Row::Here(1, false),
            Row::End,
        ];
        assert_eq!(rows, expected);
        view.update_in(cx, |view, window, cx| {
            view.run(Command::ShowCommits, window, cx);
        });
        settle(cx);
        let place = cx.debug_bounds("incoming-line-0").unwrap().center();
        cx.simulate_click(place, Modifiers::default());
        settle(cx);
        view.read_with(cx, |view, _| {
            let shown = view.commit.changes.as_ref().unwrap();
            assert_eq!(shown.commit.title, "theirs");
        });
    }
}
