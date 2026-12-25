//! The code pane: a complete file with its changes marked, and the old code.

use crate::command::Command;
use crate::document::Document;
use crate::theme::{self, LINE_HEIGHT};
use crate::window::{
    Mode, VersoWindow, command_button, count, ellipsis, list_row, muted, notice, panel_heading,
    segments,
};
use gpui::{
    AnyElement, App, Context, FontWeight, IntoElement, ListHorizontalSizingBehavior,
    ScrollStrategy, SharedString, StyledText, UniformListScrollHandle, Window, div, font, point,
    prelude::*, px, rgb, uniform_list,
};
use std::collections::BTreeSet;
use std::rc::Rc;
use verso_review::{Block, BlockKind, Row, Side, View, map_line, row_of_block, rows};

/// Rows kept visible above a change after jumping to it.
const LEAD: usize = 8;
const OLD_LEAD: usize = 2;

pub(crate) struct CodePane {
    content: Content,
    mode: Mode,
    /// In [`Mode::InPlace`], whether the old version is showing.
    swapped: bool,
    unfolded: BTreeSet<usize>,
    current: usize,
    main: Listing,
    old: Listing,
}

enum Content {
    /// Opening a file. The reader is told only if it takes a while, because a
    /// message that flashes past is a distraction.
    Loading {
        slow: bool,
    },
    Problem(SharedString),
    Ready(Rc<Document>),
}

/// A scrollable list of rows.
#[derive(Default)]
struct Listing {
    rows: Rc<Vec<Row>>,
    /// The row that sets how far the list scrolls sideways.
    widest: usize,
    scroll: UniformListScrollHandle,
}

struct Columns {
    visible: std::ops::Range<usize>,
    /// The width of one column.
    width: gpui::Pixels,
}

impl Default for CodePane {
    fn default() -> Self {
        Self {
            content: Content::Loading { slow: false },
            mode: Mode::Below,
            swapped: false,
            unfolded: BTreeSet::new(),
            current: 0,
            main: Listing::default(),
            old: Listing::default(),
        }
    }
}

impl Listing {
    fn set(&mut self, document: &Document, view: View<'_>) {
        let (before, after) = (document.before.lines.len(), document.after.lines.len());
        self.rows = Rc::new(rows(&document.blocks, before, after, view));
        let width = |row: &Row| match *row {
            Row::Line { side, line, .. } => document.side(side).lines[line].columns,
            Row::Removed { .. } | Row::Heading { .. } => 0,
        };
        let widest = self.rows.iter().enumerate().max_by_key(|(_, r)| width(r));
        self.widest = widest.map_or(0, |(index, _)| index);
    }

    /// The columns that may be on screen, with some to spare.
    fn visible_columns(&self, window: &Window, cx: &App) -> Columns {
        let text = cx.text_system();
        let font = text.resolve_font(&font(theme::CODE_FONT));
        let width = text
            .ch_advance(font, theme::CODE_SIZE)
            .unwrap_or(theme::CODE_SIZE);
        let left = -self.scroll.0.borrow().base_handle.offset().x;
        let right = left + window.viewport_size().width;
        let column = |x: gpui::Pixels| (x / width).max(0.) as usize;
        Columns {
            visible: column(left).saturating_sub(20)..column(right),
            width,
        }
    }

    fn reveal(&self, blocks: &[Block], block: usize, lead: usize) {
        let row = row_of_block(&self.rows, blocks, block);
        self.scroll
            .scroll_to_item_strict_with_offset(row, ScrollStrategy::Top, lead);
    }

    /// How far below the top a block starts, if that is on screen.
    fn visible_block(&self, blocks: &[Block], block: usize) -> Option<gpui::Pixels> {
        if blocks.is_empty() {
            return None;
        }
        let row = row_of_block(&self.rows, blocks, block);
        let state = self.scroll.0.borrow();
        let down = LINE_HEIGHT * row as f32 + state.base_handle.offset().y;
        let height = state.base_handle.bounds().size.height;
        (down >= px(0.) && down < height).then_some(down)
    }

    /// Scrolls so that `line` of the whole version on `side` is `down` pixels
    /// below the top.
    fn place_line(&self, side: Side, line: usize, down: gpui::Pixels) {
        let is_line = |row: &Row| matches!(*row, Row::Line { side: s, line: l, .. } if s == side && l == line);
        self.place(self.rows.iter().position(is_line).unwrap_or(0), down);
    }

    fn place(&self, row: usize, down: gpui::Pixels) {
        let mut state = self.scroll.0.borrow_mut();
        state.deferred_scroll_to_item = None;
        let x = state.base_handle.offset().x;
        let y = (down - LINE_HEIGHT * row as f32).min(px(0.));
        state.base_handle.set_offset(point(x, y));
    }

    /// The first line at or below row `lead` of the visible area, and how far
    /// below the top it is.
    fn line_near_top(&self, lead: usize) -> Option<(Side, usize, gpui::Pixels)> {
        let offset = self.scroll.0.borrow().base_handle.offset().y;
        let top = (-offset / LINE_HEIGHT).max(0.) as usize;
        (top + lead..self.rows.len())
            .chain((0..self.rows.len()).rev())
            .find_map(|index| match self.rows[index] {
                Row::Line { side, line, .. } => {
                    Some((side, line, LINE_HEIGHT * index as f32 + offset))
                }
                _ => None,
            })
    }
}

impl CodePane {
    /// Forgets the file but keeps how the reader likes to see old code.
    pub fn clear(&mut self) {
        *self = Self {
            mode: self.mode,
            ..Self::default()
        };
    }

    pub fn loading_is_slow(&mut self) {
        if let Content::Loading { slow } = &mut self.content {
            *slow = true;
        }
    }

    /// Shows a file. `same` means it is a newer version of the one on screen.
    pub fn load(&mut self, loaded: Result<Document, String>, same: bool) {
        match loaded {
            Ok(document) => {
                let last = document.blocks.len().saturating_sub(1);
                self.current = self.current.min(last);
                if same {
                    // Block numbers may mean something else now.
                    self.unfolded.clear();
                }
                self.content = Content::Ready(Rc::new(document));
                self.lay_out();
                if !same {
                    self.reveal();
                }
            }
            Err(problem) => self.content = Content::Problem(problem.into()),
        }
    }

    pub fn has_changes(&self) -> bool {
        self.document().is_some_and(|d| !d.blocks.is_empty())
    }

    /// Whether there is old code to show beside the new.
    pub fn can_compare(&self) -> bool {
        self.document().is_some_and(|d| Self::has_both(d))
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    fn document(&self) -> Option<&Rc<Document>> {
        match &self.content {
            Content::Ready(document) => Some(document),
            _ => None,
        }
    }

    /// Whether the file exists on both sides, so that old code can be shown.
    fn has_both(document: &Document) -> bool {
        !document.before.lines.is_empty() && !document.after.lines.is_empty()
    }

    fn lay_out(&mut self) {
        let Some(document) = self.document().cloned() else {
            return;
        };
        let view = match self.mode {
            // A deleted file has only an old side to read.
            _ if document.after.lines.is_empty() => View::Whole(Side::Before),
            Mode::InPlace if self.swapped => View::Whole(Side::Before),
            Mode::Unfolded => View::Unfolded(&self.unfolded),
            _ => View::Whole(Side::After),
        };
        self.main.set(&document, view);
        self.old.set(&document, View::Whole(Side::Before));
    }

    fn reveal(&self) {
        if let Some(document) = self.document() {
            self.main.reveal(&document.blocks, self.current, LEAD);
            self.old.reveal(&document.blocks, self.current, OLD_LEAD);
        }
    }

    pub fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
        self.swapped = false;
        if mode == Mode::Unfolded {
            self.unfolded.insert(self.current);
        }
        self.lay_out();
        self.reveal();
    }

    /// Shows or hides the old code of the current mode, keeping the reader's
    /// place in the file.
    pub fn toggle_old_code(&mut self) {
        if !self.can_compare() {
            return;
        }
        match self.mode {
            Mode::Below => {
                self.mode = Mode::InPlace;
                self.swap();
            }
            Mode::InPlace => self.swap(),
            Mode::Unfolded => self.toggle_fold(self.current),
        }
    }

    fn swap(&mut self) {
        let Some(document) = self.document().cloned() else {
            return;
        };
        if !Self::has_both(&document) {
            return;
        }
        let change = self.main.visible_block(&document.blocks, self.current);
        let place = self.main.line_near_top(LEAD);
        self.swapped = !self.swapped;
        self.lay_out();
        if let Some(down) = change {
            let row = row_of_block(&self.main.rows, &document.blocks, self.current);
            self.main.place(row, down);
        } else if let Some((side, line, down)) = place {
            let line = map_line(&document.blocks, line, side);
            let last = document.side(side.other()).lines.len() - 1;
            self.main.place_line(side.other(), line.min(last), down);
        }
    }

    fn toggle_fold(&mut self, block: usize) {
        if !self.unfolded.remove(&block) {
            self.unfolded.insert(block);
        }
        self.lay_out();
    }

    pub fn move_change(&mut self, forward: bool) {
        let blocks = self.document().map_or(0, |d| d.blocks.len());
        let next = if forward {
            (self.current + 1).min(blocks.saturating_sub(1))
        } else {
            self.current.saturating_sub(1)
        };
        self.select(next);
    }

    fn select(&mut self, block: usize) {
        self.current = block;
        if self.mode == Mode::Unfolded {
            self.unfolded.insert(block);
            self.lay_out();
        }
        self.reveal();
    }

    /// Handles a click on a changed line.
    fn click(&mut self, block: usize) {
        self.current = block;
        match (self.mode, self.document()) {
            (Mode::Unfolded, _) => self.toggle_fold(block),
            (Mode::Below, Some(document)) => {
                self.old.reveal(&document.blocks, block, OLD_LEAD);
            }
            _ => {}
        }
    }

    /// The list of changes in the open file, grouped by function.
    pub fn change_list(&self, cx: &mut Context<VersoWindow>) -> Option<impl IntoElement + use<>> {
        let document = self.document()?.clone();
        if document.changes.is_empty() {
            return None;
        }
        // Headings, which have no change of their own, and changes.
        let mut rows = Vec::new();
        for (index, change) in document.changes.iter().enumerate() {
            let previous = index.checked_sub(1).map(|i| &document.changes[i]);
            if previous.is_none_or(|previous| previous.function != change.function) {
                let name = change.function.clone();
                rows.push(Err(name.unwrap_or("Outside functions".into())));
            }
            rows.push(Ok(index));
        }
        let heading = count(document.changes.len(), "change");
        Some(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .border_t_1()
                .border_color(rgb(theme::BORDER))
                .child(panel_heading("In this file", heading))
                .child(
                    uniform_list(
                        "changes",
                        rows.len(),
                        cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                            let row = |row: &Result<usize, SharedString>| match row {
                                Ok(index) => this.code.change_row(&document, *index, cx),
                                Err(function) => function_heading(function.clone()),
                            };
                            rows[range].iter().map(row).collect()
                        }),
                    )
                    .flex_1()
                    .min_h_0(),
                ),
        )
    }

    fn change_row(
        &self,
        document: &Document,
        index: usize,
        cx: &mut Context<VersoWindow>,
    ) -> AnyElement {
        let kind = document.blocks[index].kind();
        list_row(("change", index), index == self.current)
            .child(bar(Some(kind)).h(px(14.)))
            .child(
                ellipsis(document.changes[index].summary.clone())
                    .font_family(theme::CODE_FONT)
                    .text_size(px(12.)),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.code.select(index);
                cx.notify();
            }))
            .into_any_element()
    }

    pub fn render(&self, window: &Window, cx: &mut Context<VersoWindow>) -> AnyElement {
        let document = match &self.content {
            Content::Loading { slow } => {
                let message = if *slow { "Opening the file" } else { "" };
                return notice(message).into_any_element();
            }
            Content::Problem(problem) => return notice(problem.clone()).into_any_element(),
            Content::Ready(document) => document,
        };
        let both = Self::has_both(document);
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.controls(document, both, cx))
            .child(
                self.listing("code", &self.main, document, window, cx)
                    .flex_1(),
            )
            .children(self.summary(document))
            .when(both && self.mode == Mode::Below, |pane| {
                pane.child(
                    self.listing("old-code", &self.old, document, window, cx)
                        .flex_none()
                        .h(gpui::relative(0.3)),
                )
            })
            .into_any_element()
    }

    fn controls(
        &self,
        document: &Document,
        both: bool,
        cx: &mut Context<VersoWindow>,
    ) -> impl IntoElement + use<> {
        let mode = |label, command, mode, cx: &mut Context<VersoWindow>| {
            command_button(label, command, self.mode == mode, cx)
        };
        let modes = both.then(|| {
            segments()
                .child(mode("Below", Command::OldCodeBelow, Mode::Below, cx))
                .child(mode("In place", Command::OldCodeInPlace, Mode::InPlace, cx))
                .child(mode(
                    "Unfolded",
                    Command::OldCodeUnfolded,
                    Mode::Unfolded,
                    cx,
                ))
        });
        let swap = (both && self.mode == Mode::InPlace).then(|| {
            let label = match self.swapped {
                true => "Switch to after",
                false => "Switch to before",
            };
            segments().child(command_button(
                label,
                Command::ToggleOldCode,
                self.swapped,
                cx,
            ))
        });
        let only = match (document.before.lines.is_empty(), document.blocks.is_empty()) {
            (_, true) => "No lines changed",
            (true, _) => "New file",
            (false, _) => "Deleted file",
        };
        div()
            .h(px(34.))
            .flex_none()
            .px(px(10.))
            .flex()
            .items_center()
            .gap_2()
            .bg(rgb(theme::PANEL))
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .child(muted(if both { "Old code" } else { only }))
            .children(modes)
            .children(swap)
            .child(div().flex_1())
            .when(!document.blocks.is_empty(), |bar| {
                bar.child(command_button(
                    "Previous",
                    Command::PreviousChange,
                    false,
                    cx,
                ))
                .child(command_button("Next", Command::NextChange, false, cx))
            })
    }

    /// Describes the current change below the code.
    fn summary(&self, document: &Document) -> Option<impl IntoElement + use<>> {
        let block = document.blocks.get(self.current)?;
        let change = document.changes.get(self.current)?;
        let kind = block.kind();
        let state = match kind {
            BlockKind::Added => "added",
            BlockKind::Removed => "removed",
            BlockKind::Edited => "edited",
        };
        let place = change
            .function
            .clone()
            .unwrap_or("Outside functions".into());
        let size = format!(
            "{} before, {} after",
            count(block.before.len, "line"),
            block.after.len
        );
        let position = format!("{} of {}", self.current + 1, document.blocks.len());
        Some(
            div()
                .h(px(30.))
                .flex_none()
                .px_3()
                .flex()
                .items_center()
                .gap_3()
                .bg(rgb(theme::CHROME))
                .border_t_1()
                .border_color(rgb(theme::BORDER))
                .child(bar(Some(kind)).h(px(14.)))
                .child(ellipsis(place).font_weight(FontWeight::SEMIBOLD))
                .child(
                    div()
                        .flex_none()
                        .text_color(theme::block(kind))
                        .child(state),
                )
                .child(muted(size))
                .child(muted(position)),
        )
    }

    fn listing(
        &self,
        id: &'static str,
        listing: &Listing,
        document: &Rc<Document>,
        window: &Window,
        cx: &mut Context<VersoWindow>,
    ) -> gpui::Div {
        let document = document.clone();
        let rows = listing.rows.clone();
        let current = self.current;
        let columns = listing.visible_columns(window, cx);
        let old = matches!(
            listing.rows.first(),
            Some(Row::Line {
                side: Side::Before,
                ..
            })
        );
        let list = uniform_list(
            id,
            rows.len(),
            cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|index| code_row(&document, rows[index], index, current, &columns, cx))
                    .collect()
            }),
        )
        .with_width_from_item(Some(listing.widest))
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .track_scroll(&listing.scroll)
        .size_full();
        div()
            .min_h_0()
            .w_full()
            .bg(rgb(if old { theme::OLD_CODE } else { theme::EDITOR }))
            .font_family(theme::CODE_FONT)
            .text_size(theme::CODE_SIZE)
            .line_height(LINE_HEIGHT)
            .child(list)
    }
}

fn code_row(
    document: &Document,
    row: Row,
    index: usize,
    current: usize,
    columns: &Columns,
    cx: &mut Context<VersoWindow>,
) -> AnyElement {
    let block = match row {
        Row::Line { block, .. } => block,
        Row::Removed { block } | Row::Heading { block } => Some(block),
    };
    let kind = block.map(|block| document.blocks[block].kind());
    let base = div()
        .id(index)
        .h(LINE_HEIGHT)
        .w_full()
        .flex()
        .whitespace_nowrap()
        .when(block == Some(current), |row| {
            row.bg(rgb(theme::CURRENT_CHANGE))
        })
        .when_some(block, |row, block| {
            row.cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.code.click(block);
                    cx.notify();
                }))
        });
    let label = |text: String, colour: u32| {
        div()
            .pl(px(68.))
            .font_family(theme::UI_FONT)
            .text_size(px(13.))
            .text_color(rgb(colour))
            .child(text)
    };
    match row {
        Row::Line { side, line, .. } => {
            let number = line + 1;
            let line = &document.side(side).lines[line];
            let content = line.visible(&columns.visible);
            let unfolded = side == Side::Before && block.is_some();
            base.when(unfolded && block != Some(current), |row| {
                row.bg(rgb(theme::OLD_CODE))
            })
            .child(
                div()
                    .w(px(52.))
                    .flex_none()
                    .pr(px(10.))
                    .text_right()
                    .text_color(rgb(theme::LINE_NUMBER))
                    .child(number.to_string()),
            )
            .child(bar(kind).h_full().mr_3())
            .child(
                div()
                    .flex_none()
                    .pr_4()
                    .pl(columns.width * content.columns.start as f32)
                    .child(StyledText::new(content.text).with_highlights(content.styles)),
            )
            .child(
                div()
                    .flex_none()
                    .w(columns.width * (line.columns - content.columns.end) as f32),
            )
            .into_any_element()
        }
        Row::Removed { block } => {
            let lines = count(document.blocks[block].before.len, "line");
            base.border_t_1()
                .border_color(theme::block(BlockKind::Removed))
                .child(label(format!("{lines} removed here"), theme::REMOVED))
                .into_any_element()
        }
        Row::Heading { block } => {
            let range = document.blocks[block].before;
            let text = match range.len {
                1 => format!("Before, line {}", range.end()),
                _ => format!("Before, lines {} to {}", range.start + 1, range.end()),
            };
            base.bg(rgb(theme::OLD_HEADING))
                .child(label(text, theme::OLD_TEXT))
                .child(
                    div()
                        .pl_3()
                        .font_family(theme::UI_FONT)
                        .text_size(px(13.))
                        .text_color(rgb(theme::LINK))
                        .child("Fold away"),
                )
                .into_any_element()
        }
    }
}

fn function_heading(name: SharedString) -> AnyElement {
    div()
        .w_full()
        .h(px(24.))
        .px_3()
        .pt(px(5.))
        .truncate()
        .text_color(rgb(theme::MUTED))
        .child(name)
        .into_any_element()
}

/// The coloured edge that marks a change.
fn bar(kind: Option<BlockKind>) -> gpui::Div {
    div()
        .w(px(4.))
        .flex_none()
        .when_some(kind, |bar, kind| bar.bg(theme::block(kind)))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use std::process::Command;
    use verso_git::Repository;

    pub fn git(directory: &std::path::Path, args: &[&str]) {
        let output = Command::new("git")
            .arg("-C")
            .arg(directory)
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    /// The row at the top of the main listing, and the text of line `down`.
    fn visible(view: &VersoWindow, down: usize) -> String {
        let offset = view.code.main.scroll.0.borrow().base_handle.offset().y;
        let top = (-offset / LINE_HEIGHT).round() as usize;
        match view.code.main.rows[top + down] {
            Row::Line { side, line, .. } => {
                let document = view.code.document().unwrap();
                let line = &document.side(side).lines[line];
                line.visible(&(0..100)).text.to_string()
            }
            row => format!("{row:?}"),
        }
    }

    /// Opens a window on a file that was `old` and is now `new`.
    pub fn open<'a>(
        directory: &std::path::Path,
        [old, new]: [&str; 2],
        cx: &'a mut TestAppContext,
    ) -> (gpui::Entity<VersoWindow>, &'a mut VisualTestContext) {
        let path = directory.join("a.txt");
        std::fs::write(&path, old).unwrap();
        git(directory, &["init", "-q", "-b", "main"]);
        git(directory, &["add", "."]);
        git(directory, &["commit", "-q", "-m", "base"]);
        std::fs::write(&path, new).unwrap();
        cx.update(crate::init);
        let repository = Repository::discover(directory).unwrap();
        let (view, cx) = cx.add_window_view(|window, cx| VersoWindow::new(repository, window, cx));
        settle(cx);
        (view, cx)
    }

    pub fn settle(cx: &mut VisualTestContext) {
        for _ in 0..2 {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
    }

    fn numbered(range: std::ops::Range<usize>) -> String {
        range.map(|n| format!("line {n}\n")).collect()
    }

    #[gpui::test]
    fn swapping_versions_keeps_the_readers_place(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let old = numbered(0..400);
        // Fifty lines are added near the top, and one is edited further down.
        let added: String = (0..50).map(|n| format!("added {n}\n")).collect();
        let edited = old.replace("line 200\n", "line two hundred\n");
        let (view, cx) = open(directory.path(), [&old, &format!("{added}{edited}")], cx);

        view.update(cx, |view, cx| view.move_change(true, cx));
        settle(cx);
        view.read_with(cx, |view, _| {
            assert_eq!(visible(view, LEAD), "line two hundred");
        });

        // The old version is fifty rows shorter above this point.
        view.update(cx, |view, cx| view.toggle_old_code(cx));
        settle(cx);
        view.read_with(cx, |view, _| {
            assert_eq!(visible(view, LEAD), "line 200");
            assert_eq!(visible(view, LEAD + 3), "line 203");
        });
        view.update(cx, |view, cx| view.toggle_old_code(cx));
        settle(cx);
        view.read_with(cx, |view, _| {
            assert_eq!(visible(view, LEAD), "line two hundred");
        });
    }

    #[gpui::test]
    fn swapping_to_a_long_removal_shows_its_start(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let old = numbered(0..400);
        let new = numbered(0..100) + &numbered(140..400);
        let (view, cx) = open(directory.path(), [&old, &new], cx);
        view.update(cx, |view, cx| view.toggle_old_code(cx));
        settle(cx);
        view.read_with(cx, |view, _| assert_eq!(visible(view, LEAD), "line 100"));
    }

    #[gpui::test]
    fn swapping_away_from_the_change_follows_the_text(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let old = numbered(0..400);
        let new = format!("added\n{old}");
        let (view, cx) = open(directory.path(), [&old, &new], cx);
        view.update(cx, |view, _| {
            view.code.main.place_line(Side::After, 301, px(0.));
        });
        settle(cx);
        view.read_with(cx, |view, _| assert_eq!(visible(view, 0), "line 300"));
        view.update(cx, |view, cx| view.toggle_old_code(cx));
        settle(cx);
        view.read_with(cx, |view, _| assert_eq!(visible(view, 0), "line 300"));
    }
}
