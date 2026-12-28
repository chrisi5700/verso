//! What is shown about changes, branches and commits in a folder that Git does
//! not know, and how it gets a repository.

use crate::theme::{self, rgb, ui};
use crate::window::{VersoWindow, warn};
use gpui::{App, ClickEvent, Context, Div, Window, div, prelude::*, px};
use verso_git::NoGit;

/// Says why there is nothing to show, with a button if that can be changed.
pub(crate) fn offer(
    why: &NoGit,
    make: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    let (title, text) = match why {
        NoGit::Missing => (
            "This folder has no Git repository",
            "With one, changes, branches and commits appear here.".to_owned(),
        ),
        NoGit::Refused(why) => ("Git cannot be used here", why.clone()),
    };
    let button = (*why == NoGit::Missing).then(|| {
        div()
            .id("make-repository")
            .debug_selector(|| "make-repository".into())
            .mt_2()
            .h(ui(28.))
            .px_3()
            .flex()
            .flex_none()
            .items_center()
            .rounded(px(4.))
            .cursor_pointer()
            .bg(rgb(theme::PRESSED))
            .hover(|style| style.bg(rgb(theme::SELECTED)))
            .text_color(rgb(theme::TEXT))
            .child(crate::Command::MakeRepository.name())
            .on_click(make)
    });
    div()
        .size_full()
        .min_h_0()
        .p_4()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_1()
        .text_center()
        .text_color(rgb(theme::MUTED))
        .child(div().text_color(rgb(theme::TEXT)).child(title))
        .child(div().max_w(ui(420.)).child(text))
        .children(button)
}

impl VersoWindow {
    /// Why there is no repository, if so.
    pub(crate) fn no_git(&self) -> Option<&NoGit> {
        self.snapshot.as_ref()?.no_git.as_ref()
    }

    pub(crate) fn offer_repository(&self, why: &NoGit, cx: &mut Context<Self>) -> Div {
        let make = cx.listener(|this, _, window, cx| {
            this.run(crate::Command::MakeRepository, window, cx);
        });
        offer(why, make)
    }

    pub(crate) fn make_repository(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.repository.root().to_owned();
        let made = cx
            .background_executor()
            .spawn(async move { verso_worktree::init(&root) });
        cx.spawn_in(window, async move |this, cx| {
            let made = made.await;
            // Fails only if the window has closed.
            let _ = this.update_in(cx, |this, window, cx| {
                if let Err(error) = made {
                    warn("The repository could not be created", &error, window, cx);
                }
                this.watch(cx);
                if let Some(map) = &this.map {
                    map.update(cx, |map, cx| map.follow(cx));
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use crate::Command;
    use crate::code::tests::{git, settle};
    use crate::window::{Files, Tab};
    use crate::workspaces::Workspaces;
    use gpui::{Modifiers, TestAppContext};
    use verso_git::{NoGit, Repository};

    #[gpui::test]
    fn a_folder_is_usable_and_can_get_a_repository(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let directory = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(directory.path()).unwrap();
        std::fs::write(root.join("a.txt"), "one\ntwo\n").unwrap();
        cx.update(|cx| crate::init(None, cx));
        let folder = Repository::open(&root).unwrap();
        let (this, cx) = cx.add_window_view(|window, cx| Workspaces::new(folder, window, cx));
        settle(cx);
        let view = this.read_with(cx, |this, _| this.current().clone());
        view.update_in(cx, |view, window, cx| {
            assert_eq!(view.no_git(), Some(&NoGit::Missing));
            assert!(view.panel == Files::All);
            assert!(view.can_run(Command::GoToFile, cx));
            assert!(view.can_run(Command::SearchFiles, cx));
            assert!(!view.can_run(Command::CompareWithLastCommit, cx));
            view.open_path(&"a.txt".into(), cx);
            view.run(Command::SelectAll, window, cx);
        });
        settle(cx);
        view.read_with(cx, |view, cx| {
            assert!(view.reads_code() && view.can_run(Command::Paste, cx));
        });

        // Whatever needs Git offers the same.
        let offers = |cx: &mut gpui::VisualTestContext| {
            settle(cx);
            settle(cx);
            cx.debug_bounds("make-repository")
        };
        assert!(offers(cx).is_none());
        for command in [
            Command::ShowChanges,
            Command::ShowGitStatus,
            Command::ShowBranches,
            Command::Commit,
            Command::ShowCommit,
        ] {
            view.update_in(cx, |view, window, cx| {
                view.show_files(Files::All, cx);
                view.set_tab(Tab::Code, cx);
                view.run(command, window, cx);
            });
            assert!(offers(cx).is_some(), "{command:?}");
        }
        let button = offers(cx).unwrap().center();
        cx.simulate_click(button, Modifiers::default());
        assert!(offers(cx).is_none());
        assert!(root.join(".git").is_dir());
        view.read_with(cx, |view, cx| {
            assert_eq!(view.no_git(), None);
            assert_eq!(view.working_files().len(), 1);
            assert_eq!(view.tabs.len(), 1);
            assert!(!view.can_run(Command::MakeRepository, cx));
        });

        // The first commit has no branch to begin from.
        for (key, value) in [
            ("user.name", "T"),
            ("user.email", "t@example.invalid"),
            ("commit.gpgsign", "false"),
        ] {
            git(&root, &["config", key, value]);
        }
        view.update_in(cx, |view, window, cx| {
            view.run(Command::Commit, window, cx);
        });
        settle(cx);
        settle(cx);
        cx.simulate_input("First");
        view.update_in(cx, |view, _, cx| {
            let map = view.map.clone().unwrap();
            map.update(cx, |map, cx| map.commit_files(cx));
        });
        settle(cx);
        settle(cx);
        let head = Repository::open(&root).unwrap().status().unwrap().head;
        assert!(head.is_some());
    }
}
