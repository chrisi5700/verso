//! The code pane: a complete file with its changes marked, and the old code.

use crate::breakpoints::{Gutter, dot};
use crate::command::{Command, Run};
use crate::comments::{Note, note_row};
use crate::debug::stopped_color;
use crate::document::{Change, Derived, Document};
use crate::html_view::is_html;
use crate::media::{MediaView, is_svg};
use crate::rendered::{Page, is_markdown};
use crate::reviewed::Reviewed;
use crate::runs::run_mark;
use crate::theme::{self, line_height, rgb, ui};
use crate::vers::is_vers;
use crate::window::{
    Mode, VersoWindow, command_button, command_icon, count, ellipsis, focused_notice, fold_icon,
    icon, icon_segment, muted, segment, segments,
};
use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, FontWeight, IntoElement,
    ListHorizontalSizingBehavior, ScrollStrategy, SharedString, StyledText,
    UniformListScrollHandle, Window, div, font, point, prelude::*, px, uniform_list,
};
use gpui_component::scroll::{ScrollableElement, ScrollbarAxis};
use gpui_component::tooltip::Tooltip;
use std::cell::Cell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::Arc;
use verso_edit::{Buffer, Edited};
use verso_review::{Block, BlockKind, Row, Side, View, map_line, row_of_block, rows};

/// Rows kept visible above a change after jumping to it.
const LEAD: usize = 8;
const OLD_LEAD: usize = 2;
/// How wide the marks of the changes beside the text are.
const OVERVIEW: f32 = 6.;

pub(crate) struct CodePane {
    content: Content,
    mode: Mode,
    /// In [`Mode::InPlace`], whether the old version is showing.
    swapped: bool,
    /// In [`Mode::Below`], whether the old version is put away.
    hidden: bool,
    /// Changes whose old lines are shown between the new ones.
    unfolded: BTreeSet<usize>,
    pub current: usize,
    main: Listing,
    old: Listing,
    /// The version the caret is in.
    pub active: Side,
    /// The text on disk when it was last read or written. `None` if there is
    /// no file.
    pub disk: Option<Arc<String>>,
    pub conflict: Option<Conflict>,
    /// Text that an input method is still composing.
    pub marked: Option<std::ops::Range<usize>>,
    /// What the search bar found in the version being read.
    pub matches: Vec<std::ops::Range<usize>>,
    /// Whether the file is shown as formatted text if it is Markdown or HTML.
    rendered: bool,
    pub page: Page,
    /// The comments on this file.
    pub notes: Vec<Note>,
    /// What debugging shows beside the lines.
    pub gutter: Gutter,
}

/// The file was changed by something else while it had unsaved edits.
pub(crate) struct Conflict {
    /// The version in Git, to go back to after comparing.
    base: Arc<String>,
    pub comparing: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pane {
    Main,
    Old,
}

/// The old version, and which of its lines are unfolded in the new one.
type Unfolded = Option<(Arc<String>, Vec<std::ops::Range<usize>>)>;

enum Content {
    /// Opening a file. The reader is told only if it takes a while, because a
    /// message that flashes past is a distraction.
    Loading {
        slow: bool,
    },
    Problem(SharedString),
    /// A file that is not text.
    Media(Entity<MediaView>),
    Ready(Box<Document>),
}

/// A scrollable list of rows.
#[derive(Default)]
pub(crate) struct Listing {
    pub rows: Rc<Vec<Row>>,
    /// The row that sets how far the list scrolls sideways.
    widest: usize,
    /// The rows that belong to changes.
    changes: Rc<Vec<(std::ops::Range<usize>, BlockKind)>>,
    pub scroll: UniformListScrollHandle,
    /// How high the rows were when last drawn, which depends on the display.
    height: Cell<gpui::Pixels>,
}

pub(crate) struct Columns {
    pub visible: std::ops::Range<usize>,
    /// The width of one column.
    pub width: gpui::Pixels,
    /// The height of a row.
    pub height: gpui::Pixels,
}

impl Default for CodePane {
    fn default() -> Self {
        Self {
            content: Content::Loading { slow: false },
            mode: Mode::Below,
            swapped: false,
            hidden: true,
            unfolded: BTreeSet::new(),
            current: 0,
            main: Listing::default(),
            old: Listing::default(),
            active: Side::After,
            disk: None,
            conflict: None,
            marked: None,
            matches: Vec::new(),
            rendered: false,
            page: Page::default(),
            notes: Vec::new(),
            gutter: Gutter::default(),
        }
    }
}

impl Listing {
    fn set(&mut self, document: &Document, view: View<'_>, notes: &[Note]) {
        let before = document.before.shown(Side::Before);
        let after = document.after.shown(Side::After);
        let mut rows = rows(&document.blocks, before, after, view);
        if !notes.is_empty() {
            let with_notes = rows.into_iter().flat_map(|row| {
                let below = notes.iter().enumerate().filter(move |(_, note)| {
                    matches!(row, Row::Line { side, line, .. }
                        if (side, line) == (note.side, note.line))
                });
                let below = below.map(|(note, _)| Row::Note { note });
                std::iter::once(row).chain(below)
            });
            rows = with_notes.collect();
        }
        let mut changes: Vec<(std::ops::Range<usize>, BlockKind)> = Vec::new();
        let mut last = None;
        for (index, row) in rows.iter().enumerate() {
            let block = match *row {
                Row::Line { block, .. } => block,
                Row::Removed { block } | Row::Heading { block } => Some(block),
                Row::Note { .. } => None,
            };
            if let Some(block) = block {
                match changes.last_mut().filter(|_| last == Some(block)) {
                    Some((rows, _)) => rows.end = index + 1,
                    None => changes.push((index..index + 1, document.blocks[block].kind())),
                }
                last = Some(block);
            }
        }
        self.changes = Rc::new(changes);
        self.rows = Rc::new(rows);
        let width = |row: &Row| match *row {
            Row::Line { side, line, .. } => document.side(side).lines[line].columns,
            Row::Removed { .. } | Row::Heading { .. } | Row::Note { .. } => 0,
        };
        let widest = self.rows.iter().enumerate().max_by_key(|(_, r)| width(r));
        self.widest = widest.map_or(0, |(index, _)| index);
    }

    /// The columns that may be on screen, with some to spare.
    pub fn visible_columns(&self, window: &Window, cx: &App) -> Columns {
        let text = cx.text_system();
        let font = text.resolve_font(&font(theme::code_font()));
        let width = text
            .ch_advance(font, theme::code_size())
            .unwrap_or(theme::code_size());
        let left = -self.scroll.0.borrow().base_handle.offset().x;
        let right = left + window.viewport_size().width;
        let column = |x: gpui::Pixels| (x / width).max(0.) as usize;
        Columns {
            visible: column(left).saturating_sub(20)..column(right),
            width,
            height: line_height(window),
        }
    }

    /// Zero until drawn, when nothing has been scrolled either.
    fn row_height(&self) -> gpui::Pixels {
        self.height.get().max(px(1.))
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
        let down = self.row_height() * row as f32 + state.base_handle.offset().y;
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
        let y = (down - self.row_height() * row as f32).min(px(0.));
        state.base_handle.set_offset(point(x, y));
    }

    /// The first line at or below row `lead` of the visible area, and how far
    /// below the top it is.
    fn line_near_top(&self, lead: usize) -> Option<(Side, usize, gpui::Pixels)> {
        let offset = self.scroll.0.borrow().base_handle.offset().y;
        let top = (-offset / self.row_height()).max(0.) as usize;
        (top + lead..self.rows.len())
            .chain((0..self.rows.len()).rev())
            .find_map(|index| match self.rows[index] {
                Row::Line { side, line, .. } => {
                    Some((side, line, self.row_height() * index as f32 + offset))
                }
                _ => None,
            })
    }
}

/// Where the changes of a file are, along its right edge. It says how much is
/// still to come.
fn overview(listing: &Listing) -> impl IntoElement + use<> {
    let (changes, rows) = (listing.changes.clone(), listing.rows.len());
    let height = listing.row_height();
    let draw =
        move |bounds: gpui::Bounds<gpui::Pixels>, _: (), window: &mut Window, _: &mut App| {
            // A short file does not fill the pane, and its marks are beside it.
            let step = height.min(bounds.size.height / rows.max(1) as f32);
            for (rows, kind) in changes.iter() {
                let top = bounds.top() + step * rows.start as f32;
                let size = gpui::size(bounds.size.width, (step * rows.len() as f32).max(px(3.)));
                let mark = gpui::Bounds::new(point(bounds.left(), top), size);
                window.paint_quad(gpui::fill(mark, theme::block(*kind)));
            }
        };
    gpui::canvas(|_, _, _| (), draw)
        .absolute()
        .top_0()
        .right_0()
        .w(px(OVERVIEW))
        .h_full()
}

impl CodePane {
    /// A pane for a file that is still being read.
    pub fn new(mode: Mode, hidden: bool) -> Self {
        Self {
            mode,
            hidden,
            ..Self::default()
        }
    }

    pub fn hides_old_code(&self) -> bool {
        self.hidden
    }

    pub fn loading_is_slow(&mut self) {
        if let Content::Loading { slow } = &mut self.content {
            *slow = true;
        }
    }

    /// Shows a file. If one is on screen, this is a newer version of it, and
    /// edits that are not saved survive. Returns whether the lines have to be
    /// prepared again.
    pub fn load(&mut self, loaded: Result<Document, String>) -> bool {
        let mut document = match loaded {
            Ok(document) => document,
            // Never at the cost of what the reader wrote.
            Err(_) if self.is_unsaved() => {
                self.note_conflict(None);
                return false;
            }
            Err(problem) => {
                self.content = Content::Problem(problem.into());
                return false;
            }
        };
        let unfolded = self.unfolded_lines();
        let after = &document.after;
        let disk = after.exists.then(|| after.buffer.text().clone());
        let earlier = std::mem::replace(&mut self.disk, disk.clone());
        let Some(open) = self.document_mut() else {
            // Changes are reviewed in the text, except for those of a house.
            self.rendered = document.blocks.is_empty() || is_vers(&document.path().to_string());
            self.content = Content::Ready(Box::new(document));
            if self.document().is_some_and(|d| !d.after.exists) {
                self.active = Side::Before;
            }
            self.current = 0;
            let first = self.document().and_then(|d| d.blocks.first()).copied();
            if let Some(block) = first {
                self.select_line_start(self.active, block.side(self.active).start);
            }
            self.lay_out();
            self.reveal();
            return false;
        };
        let text = open.after.buffer.text().clone();
        let unsaved = !open.after.buffer.is_saved();
        if disk.as_deref() == Some(&*text) {
            // Undo still works after saving.
            std::mem::swap(&mut document.after.buffer, &mut open.after.buffer);
            document.after.buffer.mark_saved();
            *open = document;
            self.conflict = None;
        } else if !unsaved {
            // Someone else changed the file, and there is nothing to lose.
            let [before, after] = [&open.before, &open.after].map(|text| text.buffer.selection());
            document.before.buffer.select(before.anchor, before.head);
            document.after.buffer.select(after.anchor, after.head);
            *open = document;
            self.marked = None;
        } else {
            let base = document.before.buffer.text().clone();
            if disk != earlier {
                self.note_conflict(Some(base));
            } else if let Some(conflict) = &mut self.conflict {
                conflict.base = base;
            } else if let Some(open) = self.document_mut() {
                open.compare_with(base);
                open.before.exists = document.before.exists;
            }
            self.unfold_again(unfolded);
            self.lay_out();
            return true;
        }
        self.blocks_changed(unfolded);
        false
    }

    pub fn note_conflict(&mut self, base: Option<Arc<String>>) {
        let comparing = self.conflict.as_ref().is_some_and(|c| c.comparing);
        let earlier = self.conflict.take().map(|conflict| conflict.base);
        let open = self.document().map(|d| d.before.buffer.text().clone());
        self.conflict = Some(Conflict {
            base: base.or(earlier).or(open).unwrap_or_default(),
            comparing: false,
        });
        if comparing {
            self.compare_with_disk(true);
        }
    }

    /// Compares unsaved edits with the file on disk instead of with Git.
    pub fn compare_with_disk(&mut self, on: bool) {
        let disk = self.disk.clone().unwrap_or_default();
        let Some(conflict) = &mut self.conflict else {
            return;
        };
        conflict.comparing = on;
        let text = if on { disk } else { conflict.base.clone() };
        let unfolded = self.unfolded_lines();
        if let Some(document) = self.document_mut() {
            document.compare_with(text);
        }
        self.unfold_again(unfolded);
        self.lay_out();
    }

    /// Ends a conflict in favour of the edits. Saving will overwrite the file.
    pub fn keep_edits(&mut self) {
        self.compare_with_disk(false);
        self.conflict = None;
    }

    /// Ends a conflict in favour of the file on disk. Undo brings the edits
    /// back.
    pub fn take_disk(&mut self) {
        let Some(disk) = self.disk.clone() else {
            return;
        };
        self.compare_with_disk(false);
        self.conflict = None;
        self.active = Side::After;
        self.edit(|buffer| {
            let all = 0..buffer.text().len();
            let caret = buffer.selection();
            let edited = buffer.replace_range(all, &disk, false);
            buffer.select(caret.anchor, caret.head);
            Some(edited)
        });
        if let Some(document) = self.document_mut() {
            document.after.buffer.mark_saved();
        }
    }

    /// Takes in lines that were prepared again. Returns whether they fit the
    /// text as it is now.
    pub fn accept(&mut self, derived: Derived) -> bool {
        let unfolded = self.unfolded_lines();
        let Some(document) = self.document_mut() else {
            return true;
        };
        let accepted = document.accept(derived);
        if accepted {
            self.blocks_changed(unfolded);
        }
        accepted
    }

    /// Lays the file out after its changes were found again. Block numbers
    /// may mean something else now.
    fn blocks_changed(&mut self, unfolded: Unfolded) {
        self.unfold_again(unfolded);
        if let Some(document) = self.document() {
            let last = document.blocks.len().saturating_sub(1);
            self.current = self.current.min(last);
        }
        self.lay_out();
    }

    fn unfolded_lines(&self) -> Unfolded {
        let document = self.document()?;
        let blocks = self.unfolded.iter();
        let blocks = blocks.filter_map(|&block| document.blocks.get(block));
        let lines = blocks.map(|block| block.before.start..block.before.end());
        Some((document.before.buffer.text().clone(), lines.collect()))
    }

    /// Keeps the same old lines unfolded, unless the old version is another
    /// one now.
    fn unfold_again(&mut self, unfolded: Unfolded) {
        self.unfolded.clear();
        let Content::Ready(document) = &self.content else {
            return;
        };
        let Some((_, lines)) = unfolded.filter(|(text, _)| text == document.before.buffer.text())
        else {
            return;
        };
        for (index, block) in document.blocks.iter().enumerate() {
            let (start, end) = (block.before.start, block.before.end());
            if lines.iter().any(|old| old.start < end && start < old.end) {
                self.unfolded.insert(index);
            }
        }
    }

    /// Changes the new version.
    pub fn edit(&mut self, change: impl FnOnce(&mut Buffer) -> Option<Edited>) -> bool {
        let editable = self.can_edit();
        let Some(document) = self.document_mut().filter(|_| editable) else {
            return false;
        };
        let Some(edited) = change(&mut document.after.buffer) else {
            return false;
        };
        let (index, replaced) = document.edited(edited);
        let unfolded = std::mem::take(&mut self.unfolded).into_iter();
        let moved = unfolded.map(|block| match block {
            _ if block < index => block,
            _ if block < index + replaced => index,
            _ => block - replaced + 1,
        });
        self.unfolded = moved.collect();
        self.current = index;
        self.matches.clear();
        self.lay_out();
        true
    }

    /// Whether typing would change the text.
    pub fn can_edit(&self) -> bool {
        self.active == Side::After && self.document().is_some_and(|d| d.editable)
    }

    pub fn is_unsaved(&self) -> bool {
        self.document().is_some_and(|d| !d.after.buffer.is_saved())
    }

    pub fn has_changes(&self) -> bool {
        self.document().is_some_and(|d| !d.blocks.is_empty())
    }

    /// Whether the file can be shown as formatted text.
    pub fn can_render(&self) -> bool {
        let document = self.document().filter(|d| d.after.exists);
        document.is_some_and(|d| {
            let path = d.path().to_string();
            is_markdown(&path) || is_html(&path) || is_svg(&path) || is_vers(&path)
        })
    }

    pub fn is_rendered(&self) -> bool {
        self.rendered && self.can_render()
    }

    pub fn set_rendered(&mut self, rendered: bool) {
        self.rendered = rendered;
    }

    /// Whether there is old code to show beside the new.
    pub fn can_compare(&self) -> bool {
        self.document()
            .is_some_and(|d| Self::has_both(d) && !d.blocks.is_empty())
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn media(&self) -> Option<&Entity<MediaView>> {
        match &self.content {
            Content::Media(media) => Some(media),
            _ => None,
        }
    }

    /// Shows a file that is not text.
    pub fn show_media(&mut self, media: Entity<MediaView>) {
        self.content = Content::Media(media);
    }

    pub fn document_mut(&mut self) -> Option<&mut Document> {
        match &mut self.content {
            Content::Ready(document) => Some(document),
            _ => None,
        }
    }

    pub fn document(&self) -> Option<&Document> {
        match &self.content {
            Content::Ready(document) => Some(document),
            _ => None,
        }
    }

    /// Whether the file exists on both sides, so that old code can be shown.
    fn has_both(document: &Document) -> bool {
        document.before.exists && document.after.exists
    }

    fn lay_out(&mut self) {
        let Content::Ready(document) = &self.content else {
            return;
        };
        let view = match self.mode {
            // A deleted file has only an old side to read.
            _ if !document.after.exists => View::Whole(Side::Before),
            Mode::InPlace if self.swapped => View::Whole(Side::Before),
            _ => View::Unfolded(&self.unfolded),
        };
        self.main.set(document, view, &self.notes);
        self.old
            .set(document, View::Whole(Side::Before), &self.notes);
    }

    fn reveal(&self) {
        if let Some(document) = self.document() {
            self.main.reveal(&document.blocks, self.current, LEAD);
            self.old.reveal(&document.blocks, self.current, OLD_LEAD);
        }
    }

    pub fn set_mode(&mut self, mode: Mode) {
        if self.mode != mode {
            self.unfolded.clear();
        }
        self.mode = mode;
        if self.document().is_some_and(|d| d.after.exists) {
            self.active = Side::After;
        }
        self.swapped = false;
        self.hidden = false;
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
                self.hidden = !self.hidden;
                self.active = Side::After;
            }
            Mode::InPlace => self.swap(),
            Mode::Unfolded => self.toggle_fold(self.current),
        }
    }

    fn swap(&mut self) {
        let Some(document) = self.document() else {
            return;
        };
        let change = self.main.visible_block(&document.blocks, self.current);
        let place = self.main.line_near_top(LEAD);
        let side = match self.swapped {
            true => Side::After,
            false => Side::Before,
        };
        // Unfolded lines are of the other version already.
        if self.active != side {
            let caret = map_line(&document.blocks, self.caret_line(self.active), self.active);
            self.active = side;
            self.select_line_start(side, caret);
        }
        self.swapped = !self.swapped;
        self.lay_out();
        let Content::Ready(document) = &self.content else {
            return;
        };
        if let Some(down) = change {
            let row = row_of_block(&self.main.rows, &document.blocks, self.current);
            self.main.place(row, down);
        } else if let Some((from, line, down)) = place {
            let line = match from == side {
                true => line,
                false => map_line(&document.blocks, line, from),
            };
            let last = document.side(side).lines.len() - 1;
            self.main.place_line(side, line.min(last), down);
        }
    }

    fn toggle_fold(&mut self, block: usize) {
        if !self.unfolded.remove(&block) {
            self.unfolded.insert(block);
        }
        self.lay_out();
        if self.pane_with(self.active).is_none() {
            // The caret was in the old lines.
            self.active = Side::After;
        }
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

    pub fn select(&mut self, block: usize) {
        self.rendered = false;
        self.current = block;
        let start = self.document().and_then(|d| d.blocks.get(block)).copied();
        if let Some(block) = start {
            self.select_line_start(self.active, block.side(self.active).start);
        }
        if self.mode == Mode::Unfolded {
            self.unfolded.insert(block);
            self.lay_out();
        }
        self.reveal();
    }

    /// Selects text and shows it with some lines around it.
    pub fn go_to(&mut self, bytes: std::ops::Range<usize>) {
        self.rendered = false;
        let side = self.search_side();
        self.show_side(side);
        let Some(document) = self.document_mut() else {
            return;
        };
        let buffer = &mut document.side_mut(side).buffer;
        buffer.select(bytes.start, bytes.end);
        let line = buffer.line_at(buffer.selection().range().start);
        self.follow_caret();
        let is_line = |row: &Row| matches!(*row, Row::Line { side: s, line: l, .. } if s == side && l == line);
        if let Some(row) = self.main.rows.iter().position(is_line) {
            self.main
                .scroll
                .scroll_to_item_strict_with_offset(row, ScrollStrategy::Top, LEAD);
        }
    }

    /// Puts the caret in a line of either version and shows it.
    pub fn go_to_line(&mut self, side: Side, line: usize) {
        self.rendered = false;
        let is_line = |row: &Row| matches!(*row, Row::Line { side: s, line: l, .. } if s == side && l == line);
        let blocks = self.document().map_or(&[][..], |d| &d.blocks);
        let block = blocks.iter().position(|block| {
            let range = block.side(side);
            (range.start..range.end()).contains(&line)
        });
        if side == Side::Before && !self.main.rows.iter().any(is_line) {
            match (self.mode, block) {
                (Mode::Below, _) if !self.hidden => {}
                (Mode::Below | Mode::Unfolded, Some(block)) => {
                    self.unfolded.insert(block);
                    self.lay_out();
                }
                (Mode::Below, None) => self.hidden = false,
                (Mode::InPlace, _) => self.swap(),
                (Mode::Unfolded, None) => {}
            }
        }
        self.show_side(side);
        self.select_line_start(side, line);
        self.follow_caret();
        let pane = self.pane_with(side).map(|pane| self.pane(pane));
        let place = pane.and_then(|pane| Some((pane, pane.rows.iter().position(is_line)?)));
        if let Some((pane, row)) = place {
            pane.scroll
                .scroll_to_item_strict_with_offset(row, ScrollStrategy::Top, OLD_LEAD);
        }
    }

    /// Puts the caret in a line of the new version, and scrolls only if that
    /// cannot be seen.
    pub fn show_line(&mut self, line: usize) {
        self.rendered = false;
        self.show_side(Side::After);
        self.select_line_start(Side::After, line);
        let is_line =
            |row: &Row| matches!(*row, Row::Line { side: Side::After, line: l, .. } if l == line);
        let Some(row) = self.main.rows.iter().position(is_line) else {
            return;
        };
        let visible = {
            let state = self.main.scroll.0.borrow();
            let (bounds, offset) = (state.base_handle.bounds(), state.base_handle.offset());
            let height = self.main.row_height();
            let top = height * row as f32 + offset.y;
            state.deferred_scroll_to_item.is_none()
                && top >= px(0.)
                && top + height * 2. <= bounds.size.height
        };
        if !visible {
            self.main
                .scroll
                .scroll_to_item_strict_with_offset(row, ScrollStrategy::Top, LEAD);
        }
    }

    /// Shows comments between the lines, keeping the reader's place.
    pub fn set_notes(&mut self, notes: Vec<Note>) {
        if self.notes == notes {
            return;
        }
        self.notes = notes;
        let place = |listing: &Listing| {
            let jumps = listing.scroll.0.borrow().deferred_scroll_to_item.is_some();
            listing.line_near_top(0).filter(|_| !jumps)
        };
        let places = [&self.main, &self.old].map(place);
        self.lay_out();
        for (listing, place) in [&self.main, &self.old].into_iter().zip(places) {
            if let Some((side, line, down)) = place {
                listing.place_line(side, line, down);
            }
        }
    }

    /// Makes a change the current one without moving in the text.
    pub fn focus_change(&mut self, block: usize) {
        self.current = block;
        if let Some(document) = self.document().filter(|_| self.active == Side::After) {
            self.old.reveal(&document.blocks, block, OLD_LEAD);
        }
    }

    /// Makes sure a version is on screen and puts the caret in it.
    pub fn show_side(&mut self, side: Side) {
        if self.pane_with(side).is_none() && self.mode == Mode::InPlace {
            self.swap();
        }
        self.active = side;
    }

    /// Shows the old lines of a change between the new ones, or folds them
    /// away.
    pub fn click_fold(&mut self, block: usize) {
        self.current = block;
        self.toggle_fold(block);
    }

    /// Handles a click beside a changed line.
    fn click(&mut self, block: usize) {
        self.current = block;
        match (self.mode, self.document()) {
            (Mode::Below, Some(document)) if !self.hidden => {
                self.old.reveal(&document.blocks, block, OLD_LEAD);
            }
            // All of the old version is there already.
            (Mode::InPlace, _) if self.swapped => {}
            _ => self.toggle_fold(block),
        }
    }

    pub fn render(
        &self,
        focus: &FocusHandle,
        find: Option<AnyElement>,
        reviewed: &Reviewed,
        root: &std::path::Path,
        window: &mut Window,
        cx: &mut Context<VersoWindow>,
    ) -> AnyElement {
        let document = match &self.content {
            Content::Loading { slow } => {
                let message = if *slow { "Opening the file" } else { "" };
                return focused_notice(message, focus).into_any_element();
            }
            Content::Problem(problem) => {
                return focused_notice(problem.clone(), focus).into_any_element();
            }
            Content::Media(media) => return media.clone().into_any_element(),
            Content::Ready(document) => document,
        };
        if self.is_rendered() {
            let path = document.path().to_path();
            let path = path.map_or(root.to_owned(), |path| root.join(path));
            let page = if self.is_html() {
                let page = self.html_page(focus, path, root.to_owned(), cx);
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .children(page)
                    .into_any_element()
            } else if self.is_vers() {
                div()
                    .flex_1()
                    .min_h_0()
                    .child(self.vers_page(root, focus, cx))
                    .into_any_element()
            } else if self.is_svg() {
                div()
                    .flex_1()
                    .min_h_0()
                    .children(self.svg_page(focus, path, cx))
                    .into_any_element()
            } else {
                self.page(focus, path, root.to_owned(), cx)
                    .into_any_element()
            };
            return div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .children(self.conflict_bar(cx))
                .child(self.controls(document, false, cx))
                .child(page)
                .into_any_element();
        }
        let focused = focus.is_focused(window);
        let both = self.can_compare();
        let old = both && self.mode == Mode::Below && !self.hidden;
        let old = old.then(|| {
            self.listing(Pane::Old, focused, window, cx)
                .flex_none()
                .h(gpui::relative(0.3))
        });
        // The search field is outside, so that its keys do not reach the code.
        let text = div()
            .id("code-text")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .relative()
            .track_focus(focus)
            .key_context("Code")
            .map(|text| crate::edit::handle_keys(text, cx))
            .child(crate::edit::input_area(focus.clone(), cx))
            .child(self.listing(Pane::Main, focused, window, cx).flex_1())
            .children(self.summary(document, reviewed, cx))
            .children(old);
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .children(self.conflict_bar(cx))
            .child(self.controls(document, both, cx))
            .children(find)
            .child(text)
            .into_any_element()
    }

    fn conflict_bar(&self, cx: &mut Context<VersoWindow>) -> Option<impl IntoElement + use<>> {
        let conflict = self.conflict.as_ref()?;
        let on_disk = self.disk.is_some();
        let text = match (on_disk, conflict.comparing) {
            (false, _) => "This file was deleted on disk. Your edits are not saved.",
            (_, true) => "Old code shows the file on disk, and new code your unsaved edits.",
            _ => "This file also changed on disk. Your edits are not saved.",
        };
        let button = |label: &'static str, on: bool, act: fn(&mut Self), cx: &mut Context<_>| {
            let click = move |this: &mut VersoWindow, _: &_, _: &mut _, cx: &mut Context<_>| {
                act(this.code_mut());
                this.refresh_code(cx);
            };
            segments().child(segment(label, on).on_click(cx.listener(click)))
        };
        let comparing = conflict.comparing;
        let compare = |pane: &mut Self| {
            let on = pane.conflict.as_ref().is_some_and(|c| c.comparing);
            pane.compare_with_disk(!on);
        };
        Some(
            div()
                .flex_none()
                .min_h(ui(36.))
                .px(ui(10.))
                .flex()
                .items_center()
                .gap_2()
                .bg(rgb(theme::OLD_HEADING))
                .child(ellipsis(text))
                .when(on_disk, |bar| {
                    bar.child(button("Compare", comparing, compare, cx))
                        .child(button("Use the file on disk", false, Self::take_disk, cx))
                })
                .child(button("Keep my edits", false, Self::keep_edits, cx)),
        )
    }

    fn controls(
        &self,
        document: &Document,
        both: bool,
        cx: &mut Context<VersoWindow>,
    ) -> impl IntoElement + use<> {
        let (label, on) = match self.mode {
            Mode::Below if self.hidden => ("Show old code", false),
            Mode::Below => ("Hide old code", true),
            Mode::InPlace if self.swapped => ("Show new code", true),
            Mode::InPlace => ("Show old code", false),
            Mode::Unfolded if self.unfolded.contains(&self.current) => ("Fold old code", true),
            Mode::Unfolded => ("Unfold old code", false),
        };
        let toggle =
            both.then(|| segments().child(command_button(label, Command::ToggleOldCode, on, cx)));
        let only = match (!document.before.exists, document.blocks.is_empty()) {
            (_, true) => "No lines changed",
            (true, _) => "New file",
            (false, _) => "Deleted file",
        };
        div()
            .h(ui(34.))
            .flex_none()
            .px(ui(10.))
            .flex()
            .items_center()
            .gap_2()
            .bg(rgb(theme::PANEL))
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .children((!both && !self.is_rendered()).then(|| muted(only)))
            .children((!document.editable && document.after.exists).then(|| muted("Read only")))
            .children(toggle)
            .child(div().flex_1())
            .when(!document.blocks.is_empty(), |bar| {
                let step =
                    |icon, command, cx: &mut Context<_>| command_icon(icon, command, false, cx);
                bar.child(step("arrow-up", Command::PreviousChange, cx))
                    .child(step("arrow-down", Command::NextChange, cx))
            })
            .children((self.is_html() && document.editable).then(|| {
                let command = Command::OpenInBrowser;
                segments().child(command_icon("globe", command, false, cx))
            }))
            .children(self.can_render().then(|| {
                let rendered = self.is_rendered();
                let part = |name, icon, on| {
                    let part = icon_segment(name, icon, on).tooltip(move |window, cx| {
                        Tooltip::new(name)
                            .action(&Run(Command::ToggleRendered), None)
                            .build(window, cx)
                    });
                    part.when(!on, |part| {
                        part.on_click(cx.listener(|this, _, _, cx| this.toggle_rendered(cx)))
                    })
                };
                segments()
                    .child(part("Show as text", "code", !rendered))
                    .child(part("Show rendered", "book-open-text", rendered))
            }))
    }

    /// Describes the current change below the code.
    fn summary(
        &self,
        document: &Document,
        reviewed: &Reviewed,
        cx: &mut Context<VersoWindow>,
    ) -> Option<impl IntoElement + use<>> {
        let block = document.blocks.get(self.current)?;
        let change = document.changes.get(self.current)?;
        let done = is_reviewed(change, reviewed);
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
                .h(ui(34.))
                .flex_none()
                .px_3()
                .flex()
                .items_center()
                .gap_3()
                .bg(rgb(theme::CHROME))
                .border_t_1()
                .border_color(rgb(theme::BORDER))
                .child(bar(Some(kind)).h(ui(14.)))
                .child(ellipsis(place).font_weight(FontWeight::SEMIBOLD))
                .child(
                    div()
                        .flex_none()
                        .text_color(theme::block(kind))
                        .child(state),
                )
                // Gives way to the buttons in a narrow window.
                .child(muted(size).flex_shrink(1.).min_w_0().truncate())
                .child(muted(position))
                .child(segments().child(command_button(
                    "Comment",
                    Command::CommentOnCode,
                    false,
                    cx,
                )))
                .child(segments().child(command_button(
                    if done { "Reviewed" } else { "Mark reviewed" },
                    Command::MarkReviewed,
                    done,
                    cx,
                ))),
        )
    }

    pub fn pane(&self, pane: Pane) -> &Listing {
        match pane {
            Pane::Main => &self.main,
            Pane::Old => &self.old,
        }
    }

    /// The list that shows a version, or `None` if neither does.
    pub fn pane_with(&self, side: Side) -> Option<Pane> {
        let shows = |listing: &Listing| {
            let mut rows = listing.rows.iter();
            rows.any(|row| matches!(row, Row::Line { side: s, .. } if *s == side))
        };
        let old = side == Side::Before && self.mode == Mode::Below && !self.hidden;
        // The main one may have some of the old lines, and the other has all.
        if old && self.can_compare() {
            Some(Pane::Old)
        } else {
            shows(&self.main).then_some(Pane::Main)
        }
    }

    fn listing(
        &self,
        pane: Pane,
        focused: bool,
        window: &Window,
        cx: &mut Context<VersoWindow>,
    ) -> gpui::Div {
        let listing = self.pane(pane);
        let columns = listing.visible_columns(window, cx);
        listing.height.set(columns.height);
        let height = columns.height;
        let first = listing.rows.first();
        let old = matches!(first, Some(Row::Line { side, .. }) if *side == Side::Before);
        let id = match pane {
            Pane::Main => "code",
            Pane::Old => "old-code",
        };
        let list = uniform_list(
            id,
            listing.rows.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, window, cx| {
                let code = this.code();
                range
                    .filter_map(|index| code.row(pane, index, &columns, focused, window, cx))
                    .collect()
            }),
        )
        .with_width_from_item(Some(listing.widest))
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .track_scroll(&listing.scroll)
        .size_full();
        let list = crate::edit::handle_mouse(div().id(("lines", pane as usize)), pane, cx)
            .size_full()
            .cursor_text()
            .child(list);
        let list = crate::edit::code_menu(list, cx);
        div()
            .relative()
            .min_h_0()
            .w_full()
            .bg(rgb(if old { theme::OLD_CODE } else { theme::EDITOR }))
            .font_family(theme::code_font())
            .text_size(theme::code_size())
            .line_height(height)
            .child(list)
            .child(overview(listing))
            .scrollbar(&listing.scroll, ScrollbarAxis::Both)
    }

    fn row(
        &self,
        pane: Pane,
        index: usize,
        columns: &Columns,
        focused: bool,
        window: &Window,
        cx: &mut Context<VersoWindow>,
    ) -> Option<AnyElement> {
        let row = *self.pane(pane).rows.get(index)?;
        let overlays = match row {
            Row::Line { side, line, .. } => self.overlays(side, line, focused, window),
            _ => Vec::new(),
        };
        if let Row::Note { note } = row {
            return Some(note_row(self.notes.get(note)?, index, columns.height, cx));
        }
        let document = self.document()?;
        Some(code_row(
            document,
            row,
            index,
            self.current,
            columns,
            overlays,
            &self.gutter,
            cx,
        ))
    }
}

#[allow(clippy::too_many_arguments)]
fn code_row(
    document: &Document,
    row: Row,
    index: usize,
    current: usize,
    columns: &Columns,
    overlays: Vec<gpui::Div>,
    gutter: &Gutter,
    cx: &mut Context<VersoWindow>,
) -> AnyElement {
    let block = match row {
        Row::Line { block, .. } => block,
        Row::Removed { block } | Row::Heading { block } => Some(block),
        Row::Note { .. } => None,
    };
    let kind = block.map(|block| document.blocks[block].kind());
    let base = div()
        .id(index)
        .h(columns.height)
        .w_full()
        .flex()
        .whitespace_nowrap()
        .when(block == Some(current), |row| {
            row.bg(rgb(theme::CURRENT_CHANGE))
        })
        .relative();
    // Beside the text, and on rows without any, a click is about the change.
    let act = cx.listener(move |this, _, _, cx| {
        if let Some(block) = block {
            this.code_mut().click(block);
            cx.notify();
        }
    });
    let label = |text: String, colour: theme::Color| {
        div()
            .pl(text_left())
            .font_family(theme::ui_font())
            .text_size(ui(13.))
            .text_color(rgb(colour))
            .child(text)
    };
    match row {
        Row::Line { side, line, .. } => {
            let number = line + 1;
            let line = &document.side(side).lines[line];
            let content = line.visible(&columns.visible);
            let unfolded = side == Side::Before && block.is_some();
            let mut runs = document.runnables.iter();
            let runs =
                runs.find(|r| side == Side::After && document.editable && r.line + 1 == number);
            let runs = runs.map(|runnable| {
                run_mark(&runnable.what, gutter.runs.get(&(number - 1)).copied(), cx)
            });
            let index = number - 1;
            let debugs = gutter.on && side == Side::After;
            let mark = gutter.marks.get(&index).filter(|_| debugs);
            let stopped = gutter.stopped.filter(|(at, _)| debugs && *at == index);
            let reason = gutter.reason.clone().filter(|_| stopped.is_some());
            let value = gutter.values.get(&index).filter(|_| debugs).cloned();
            let act = Rc::new(act);
            let toggle = cx.listener(
                move |this: &mut VersoWindow, _: &gpui::ClickEvent, window, cx| {
                    if let Some(path) = this.path_for_breakpoints() {
                        this.toggle_breakpoint(path, index, window, cx);
                    }
                },
            );
            let beside = act.clone();
            let number_cell = div()
                .id("number")
                .debug_selector(|| format!("number-{index}"))
                .w(ui(52.))
                .pr(ui(10.))
                .flex()
                .items_center()
                .justify_end()
                .text_color(rgb(theme::LINE_NUMBER))
                .map(|cell| match mark {
                    Some(mark) => {
                        let hint = mark.hint.clone();
                        cell.child(dot(mark))
                            .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
                    }
                    None => cell.child(number.to_string()),
                })
                .map(|cell| match (debugs, block.is_some()) {
                    (true, _) => cell.cursor_pointer().on_click(toggle),
                    (false, true) => cell
                        .cursor_pointer()
                        .on_click(move |event, window, cx| beside(event, window, cx)),
                    _ => cell,
                });
            let arrow = stopped.map(|(_, innermost)| {
                let color = match innermost {
                    true => theme::PARTIAL,
                    false => theme::MUTED,
                };
                icon("arrow-right", 13., color)
                    .absolute()
                    .left(ui(15.))
                    .top(ui(3.))
            });
            base.when(unfolded && block != Some(current), |row| {
                row.bg(rgb(theme::OLD_CODE))
            })
            .when(stopped.is_some(), |row| row.bg(stopped_color()))
            .child(
                div()
                    .id("gutter")
                    .flex()
                    .flex_none()
                    .cursor_default()
                    .child(number_cell)
                    .child(
                        div()
                            .id("change-bar")
                            .flex_none()
                            .pr(ui(12.))
                            .when(block.is_some(), |edge| {
                                edge.cursor_pointer()
                                    .on_click(move |event, window, cx| act(event, window, cx))
                            })
                            .child(bar(kind).h_full()),
                    )
                    .children(arrow)
                    .relative()
                    .children(runs),
            )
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
            .children(value.map(|value| {
                div()
                    .flex_none()
                    .pr_4()
                    .text_color(rgb(theme::LINE_NUMBER))
                    .child(value)
            }))
            .children(reason.map(|reason| {
                div()
                    .flex_none()
                    .px_2()
                    .bg(rgb(theme::CONFLICT_BACK))
                    .text_color(rgb(theme::CONFLICT))
                    .child(reason)
            }))
            .children(overlays)
            .into_any_element()
        }
        // Drawn elsewhere.
        Row::Note { .. } => base.into_any_element(),
        Row::Removed { block } | Row::Heading { block } => {
            let (before, kind) = (document.blocks[block].before, document.blocks[block].kind());
            let open = matches!(row, Row::Heading { .. });
            // It says the same when open, so that the reader finds it again.
            let (text, color) = match kind {
                BlockKind::Removed => (
                    format!("{} removed here", count(before.len, "line")),
                    theme::REMOVED,
                ),
                _ if before.len == 1 => (format!("Before, line {}", before.end()), theme::OLD_TEXT),
                _ => (
                    format!("Before, lines {} to {}", before.start + 1, before.end()),
                    theme::OLD_TEXT,
                ),
            };
            let fold = cx.listener(move |this, _, _, cx| {
                this.code_mut().click_fold(block);
                cx.notify();
            });
            base.debug_selector(|| format!("fold-{block}"))
                .items_center()
                .cursor_pointer()
                .on_click(fold)
                .when(open, |row| row.bg(rgb(theme::OLD_HEADING)))
                .when(!open, |row| {
                    let line = theme::block(BlockKind::Removed);
                    row.border_t_1().border_color(line)
                })
                .child(fold_icon(open).absolute().left(ui(29.)))
                .child(label(text, color))
                .into_any_element()
        }
    }
}

fn is_reviewed(change: &Change, reviewed: &Reviewed) -> bool {
    change
        .fingerprint
        .is_some_and(|change| reviewed.contains(change))
}

pub(crate) fn check_mark() -> gpui::Svg {
    icon("check", 14., theme::ADDED)
}

/// Where text starts beside the line numbers and the edge.
pub(crate) fn text_left() -> gpui::Pixels {
    ui(52.) + px(4.) + ui(12.)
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
        let offset = view.code().main.scroll.0.borrow().base_handle.offset().y;
        let top = (-offset / view.code().main.row_height()).round() as usize;
        match view.code().main.rows[top + down] {
            Row::Line { side, line, .. } => {
                let document = view.code().document().unwrap();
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
        cx.update(|cx| crate::init(None, cx));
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
        view.update(cx, |view, cx| {
            view.set_mode(Mode::InPlace, cx);
            view.toggle_old_code(cx);
        });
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
    fn removed_lines_unfold_where_they_were(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let old = numbered(0..60);
        let new = old.replace("line 10\nline 11\n", "");
        let (view, cx) = open(directory.path(), [&old, &new], cx);
        let rows = |cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| {
                let rows = view.code().main.rows.iter();
                let old = |row: &&Row| {
                    let side = Side::Before;
                    matches!(row, Row::Line { side: s, .. } if *s == side)
                };
                (rows.clone().count(), rows.filter(old).count())
            })
        };
        let click = |cx: &mut VisualTestContext| {
            let row = cx.debug_bounds("fold-0").expect("the row is there");
            cx.simulate_click(row.center(), Default::default());
            settle(cx);
            let now = cx.debug_bounds("fold-0").expect("the row is still there");
            assert_eq!(now, row, "it stays under the mouse");
        };
        let (all, _) = rows(cx);
        click(cx);
        assert_eq!(rows(cx), (all + 2, 2));
        // Nothing else opened, and typing does not fold them away.
        view.update(cx, |view, cx| {
            assert!(view.code().hides_old_code());
            view.code_mut().show_line(30);
            cx.notify();
        });
        cx.simulate_input("x");
        settle(cx);
        assert_eq!(rows(cx), (all + 2, 2));
        view.update(cx, |view, cx| {
            view.code_mut().main.place(0, px(0.));
            cx.notify();
        });
        settle(cx);
        click(cx);
        assert_eq!(rows(cx), (all, 0));
        // A comment on an old line unfolds it.
        view.update(cx, |view, _| view.code_mut().go_to_line(Side::Before, 11));
        assert_eq!(rows(cx).1, 2);
    }

    #[gpui::test]
    fn swapping_to_a_long_removal_shows_its_start(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let old = numbered(0..400);
        let new = numbered(0..100) + &numbered(140..400);
        let (view, cx) = open(directory.path(), [&old, &new], cx);
        view.update(cx, |view, cx| {
            view.set_mode(Mode::InPlace, cx);
            view.toggle_old_code(cx);
        });
        settle(cx);
        view.read_with(cx, |view, _| assert_eq!(visible(view, LEAD), "line 100"));
    }

    #[gpui::test]
    fn swapping_away_from_the_change_follows_the_text(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let old = numbered(0..400);
        let new = format!("added\n{old}");
        let (view, cx) = open(directory.path(), [&old, &new], cx);
        view.update(cx, |view, cx| view.set_mode(Mode::InPlace, cx));
        settle(cx);
        view.update(cx, |view, _| {
            view.code().main.place_line(Side::After, 301, px(0.));
        });
        settle(cx);
        view.read_with(cx, |view, _| assert_eq!(visible(view, 0), "line 300"));
        view.update(cx, |view, cx| view.toggle_old_code(cx));
        settle(cx);
        view.read_with(cx, |view, _| assert_eq!(visible(view, 0), "line 300"));
    }
}
