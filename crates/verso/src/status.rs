//! The Git status tab.

use crate::project::GitState;
use crate::theme::{self, rgb, ui};
use crate::window::{Tab, VersoWindow, count, ellipsis, line_count, list_row, muted};
use gpui::{Context, FontWeight, IntoElement, Stateful, div, prelude::*, uniform_list};
use std::ops::Range;
use verso_git::ChangeKind;

const KIND_WIDTH: f32 = 260.;
const LINES_WIDTH: f32 = 110.;
const GIT_WIDTH: f32 = 120.;

impl VersoWindow {
    fn status_row(&self, index: usize, cx: &mut Context<Self>) -> Stateful<gpui::Div> {
        let file = &self.working_files()[index];
        let open = self.file().is_some_and(|f| f.is_same(file));
        let (name, directory) = file.name_and_directory();
        let kind = match (file.kind, &file.before) {
            (ChangeKind::Added, _) => "New file".to_owned(),
            (ChangeKind::Deleted, _) => "Deleted".to_owned(),
            (ChangeKind::Modified, _) => "Edited".to_owned(),
            (ChangeKind::Renamed, Some(before)) => format!("Renamed from {}", before.path),
            (ChangeKind::Copied, Some(before)) => format!("Copied from {}", before.path),
            (ChangeKind::Renamed, None) => "Renamed".to_owned(),
            (ChangeKind::Copied, None) => "Copied".to_owned(),
            (ChangeKind::TypeChanged, _) => "File type changed".to_owned(),
        };
        let (git, colour) = match file.git {
            GitState::Committed => ("Committed", theme::MUTED),
            GitState::Staged => ("Staged", theme::ADDED),
            GitState::PartlyStaged => ("Partly staged", theme::PARTIAL),
            GitState::Unstaged => ("Not staged", theme::MUTED),
            GitState::Untracked => ("Untracked", theme::MUTED),
            GitState::Conflicted => ("Conflict", theme::REMOVED),
        };
        let target = file.clone();
        list_row(("status", index), open)
            .h(ui(28.))
            .border_b_1()
            .border_color(rgb(theme::ROW_LINE))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::MEDIUM)
                            .child(name),
                    )
                    .child(ellipsis(directory).text_color(rgb(theme::MUTED))),
            )
            .child(ellipsis(kind).flex_none().w(ui(KIND_WIDTH)))
            .child(div().w(ui(LINES_WIDTH)).child(line_count(file)))
            .child(div().w(ui(GIT_WIDTH)).text_color(rgb(colour)).child(git))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.remember_place();
                this.open(target.clone(), cx);
                this.set_tab(Tab::Code, cx);
            }))
    }

    pub(crate) fn status_table(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let files = self.working_files().len();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .px_3()
                    .py(ui(10.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("{} changed", count(files, "file"))),
            )
            .child(
                div()
                    .flex_none()
                    .h(ui(28.))
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .border_b_1()
                    .border_color(rgb(theme::ROW_LINE))
                    .child(muted("File").flex_1())
                    .child(muted("What changed").w(ui(KIND_WIDTH)))
                    .child(muted("Lines").w(ui(LINES_WIDTH)))
                    .child(muted("Git").w(ui(GIT_WIDTH))),
            )
            .child(
                uniform_list(
                    "status-rows",
                    files,
                    cx.processor(|this, range: Range<usize>, _, cx| {
                        range.map(|index| this.status_row(index, cx)).collect()
                    }),
                )
                .flex_1()
                .min_h_0(),
            )
    }
}
