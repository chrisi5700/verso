//! The caret, the selection and typing in the code pane.

use crate::code::{CodePane, Pane, text_left};
use crate::command::{Command, Run};
use crate::document::Line;
use crate::theme::{self, line_height, rgb, ui};
use crate::window::VersoWindow;
use gpui::{
    Action, App, Bounds, ClipboardItem, Context, Div, ElementInputHandler, EntityInputHandler,
    FocusHandle, Hsla, KeyBinding, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Point, ShapedLine, SharedString, Stateful, TextRun, UTF16Selection, Window, canvas,
    div, font, point, prelude::*, px, size,
};
use gpui_component::menu::ContextMenuExt;
use std::ops::Range;
use verso_edit::{Motion, Selection};
use verso_review::{Row, Side};

/// Lines kept visible above and below the caret.
const MARGIN: f32 = 2.;

/// A key that moves the caret or edits. These are not commands because they
/// mean the same in every text field, and nobody looks for them in a menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Action)]
#[action(namespace = code, no_json)]
struct Key(Do);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Do {
    Move(Motion),
    Extend(Motion),
    Page { down: bool, extend: bool },
    Delete(Motion),
    NewLine,
    Indent,
    Outdent,
    Escape,
}

pub fn bind_keys(cx: &mut App) {
    let keys = if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-c"
    };
    let copy = gpui_component::input::Copy;
    cx.bind_keys([KeyBinding::new(keys, copy, Some("Window"))]);
    let mac = cfg!(target_os = "macos");
    let mut keys = vec![
        ("left", Motion::Left),
        ("right", Motion::Right),
        ("up", Motion::Up(1)),
        ("down", Motion::Down(1)),
        ("home", Motion::LineStart),
        ("end", Motion::LineEnd),
    ];
    keys.extend(if mac {
        [
            ("alt-left", Motion::WordLeft),
            ("alt-right", Motion::WordRight),
            ("cmd-up", Motion::Start),
            ("cmd-down", Motion::End),
        ]
    } else {
        [
            ("ctrl-left", Motion::WordLeft),
            ("ctrl-right", Motion::WordRight),
            ("ctrl-home", Motion::Start),
            ("ctrl-end", Motion::End),
        ]
    });
    if mac {
        keys.push(("cmd-left", Motion::LineStart));
        keys.push(("cmd-right", Motion::LineEnd));
    }
    // Kept for good, like the shortcuts themselves. This runs only once.
    let bind = |keys: &str, what| KeyBinding::new(keys.to_owned().leak(), Key(what), Some("Code"));
    for (key, motion) in keys {
        let extended = match key.rsplit_once('-') {
            Some((modifier, key)) => format!("{modifier}-shift-{key}"),
            None => format!("shift-{key}"),
        };
        cx.bind_keys([
            bind(key, Do::Move(motion)),
            bind(&extended, Do::Extend(motion)),
        ]);
    }
    let word = if mac { "alt" } else { "ctrl" };
    cx.bind_keys([
        bind("backspace", Do::Delete(Motion::Left)),
        bind("shift-backspace", Do::Delete(Motion::Left)),
        bind("delete", Do::Delete(Motion::Right)),
        bind(&format!("{word}-backspace"), Do::Delete(Motion::WordLeft)),
        bind(&format!("{word}-delete"), Do::Delete(Motion::WordRight)),
        bind("enter", Do::NewLine),
        bind("shift-enter", Do::NewLine),
        bind("tab", Do::Indent),
        bind("shift-tab", Do::Outdent),
        bind("escape", Do::Escape),
    ]);
    for (key, down) in [("pageup", false), ("pagedown", true)] {
        let page = |extend| Do::Page { down, extend };
        cx.bind_keys([
            bind(key, page(false)),
            bind(&format!("shift-{key}"), page(true)),
        ]);
    }
}

pub fn handle_keys(pane: Stateful<Div>, cx: &mut Context<VersoWindow>) -> Stateful<Div> {
    pane.on_action(cx.listener(|this, Key(what): &Key, window, cx| {
        this.press(*what, window, cx);
    }))
}

pub(crate) fn handle_mouse(
    lines: Stateful<Div>,
    pane: Pane,
    cx: &mut Context<VersoWindow>,
) -> Stateful<Div> {
    lines
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                let on_text = this.code_mut().press(pane, event, window);
                if on_text && event.modifiers.secondary(cx) {
                    this.run(Command::GoToDefinition, window, cx);
                } else if on_text {
                    this.drag = Some(pane);
                }
                this.caret_moved(cx);
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                this.code_mut().press_right(pane, event.position, window);
                this.code_focus.focus(window, cx);
                cx.notify();
            }),
        )
        .on_mouse_move(
            cx.listener(move |this, event: &MouseMoveEvent, window, cx| {
                // Nothing is worked out unless there is a value to show.
                if !this.can_debug(Command::StepOver, cx) {
                    this.hover = None;
                    return;
                }
                let on = match event.pressed_button {
                    None => this.code().name_under(pane, event.position, window),
                    Some(_) => None,
                };
                this.hover_code(on, event.position, cx);
            }),
        )
        .on_hover(cx.listener(|this, on: &bool, _, cx| {
            if !on {
                this.hover_code(None, Point::default(), cx);
            }
        }))
}

pub(crate) fn code_menu(
    lines: Stateful<Div>,
    cx: &mut Context<VersoWindow>,
) -> impl IntoElement + use<> {
    let window = cx.weak_entity();
    lines.context_menu(move |menu, _, cx| {
        let Some(window) = window.upgrade() else {
            return menu;
        };
        let window = window.read(cx);
        let mut menu = menu.action_context(window.code_focus.clone());
        for group in [
            &[Command::Cut, Command::Copy, Command::Paste][..],
            &[Command::SelectAll, Command::Find],
            &[
                Command::GoToDefinition,
                Command::FindReferences,
                Command::FindCallers,
            ],
            &[Command::RunHere, Command::DebugHere],
            &[Command::ToggleBreakpoint, Command::EditBreakpoint],
            &[
                Command::RunToCursor,
                Command::SetNextLine,
                Command::WatchSelection,
            ],
            &[
                Command::CommentOnCode,
                Command::AddToMessage,
                Command::MarkReviewed,
            ],
            &[Command::Undo, Command::Redo, Command::Save],
        ] {
            // These only mean something while a program is stopped.
            let debugs = group.contains(&Command::RunToCursor);
            if debugs && !window.can_run(Command::StepOver, cx) {
                continue;
            }
            for &command in group {
                let off = !window.can_run(command, cx);
                menu = menu.menu_with_disabled(command.name(), Box::new(Run(command)), off);
            }
            menu = menu.separator();
        }
        menu
    })
}

/// Receives typed text, and mouse movement while text is being selected.
pub fn input_area(focus: FocusHandle, cx: &mut Context<VersoWindow>) -> impl IntoElement + use<> {
    let entity = cx.entity();
    canvas(
        |_, _, _| {},
        move |bounds, (), window, cx| {
            window.handle_input(&focus, ElementInputHandler::new(bounds, entity.clone()), cx);
            if entity.read(cx).drag.is_none() {
                return;
            }
            let dragged = entity.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, _, window, cx| {
                dragged.update(cx, |this, cx| {
                    let Some(pane) = this.drag else {
                        return;
                    };
                    if event.pressed_button == Some(MouseButton::Left) {
                        this.code_mut().drag(pane, event.position, window);
                    } else {
                        this.drag = None;
                    }
                    cx.notify();
                });
            });
            window.on_mouse_event(move |_: &MouseUpEvent, _, _, cx| {
                entity.update(cx, |this, cx| {
                    this.drag = None;
                    cx.notify();
                });
            });
        },
    )
    .absolute()
    .size_full()
}

/// The text of a line, measured in the code font.
fn shape(text: SharedString, window: &Window) -> ShapedLine {
    let run = TextRun {
        len: text.len(),
        font: font(theme::code_font()),
        color: Hsla::default(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let size = theme::code_size();
    window.text_system().shape_line(text, size, &[run], None)
}

impl CodePane {
    fn selection(&self) -> Option<Selection> {
        Some(self.document()?.side(self.active).buffer.selection())
    }

    pub fn caret_line(&self, side: Side) -> usize {
        self.document().map_or(0, |document| {
            let buffer = &document.side(side).buffer;
            buffer.line_at(buffer.selection().head)
        })
    }

    pub fn select_line_start(&mut self, side: Side, line: usize) {
        if let Some(document) = self.document_mut() {
            let buffer = &mut document.side_mut(side).buffer;
            let line = line.min(buffer.line_count() - 1);
            let at = buffer.line(line).start;
            buffer.select(at, at);
        }
    }

    /// How far a byte of a line is from the start of the text.
    fn x_of(&self, side: Side, line: usize, at: usize, window: &Window) -> Pixels {
        let Some(document) = self.document() else {
            return px(0.);
        };
        let text = document.side(side);
        let range = text.buffer.line(line);
        let original = &text.buffer.text()[range.clone()];
        let drawn = Line::drawn(original, at.min(range.end) - range.start);
        let line = &text.lines[line];
        let (_, columns) = line.piece_at(drawn);
        let part = line.visible(&(columns.start..columns.start));
        let column = shape("0".into(), window).width();
        let shaped = shape(part.text, window);
        column * part.columns.start as f32 + shaped.x_for_index(drawn - part.start)
    }

    /// The position nearest to a point. `side` limits it to one version.
    fn hit(
        &self,
        pane: Pane,
        at: Point<Pixels>,
        side: Option<Side>,
        window: &Window,
    ) -> Option<(Side, usize)> {
        let listing = self.pane(pane);
        let handle = listing.scroll.0.borrow().base_handle.clone();
        let from = at - handle.bounds().origin - handle.offset();
        let row = (from.y / line_height(window)).max(0.) as usize;
        let row = row.min(listing.rows.len().checked_sub(1)?);
        let is_wanted = |row: &Row| match *row {
            Row::Line { side: of, line, .. } if side.is_none_or(|side| side == of) => {
                Some((of, line))
            }
            _ => None,
        };
        let after = listing.rows[row..].iter().find_map(is_wanted);
        let before = || listing.rows[..row].iter().rev().find_map(is_wanted);
        let (side, line) = after.or_else(before)?;

        let text = self.document()?.side(side);
        let column = shape("0".into(), window).width();
        let x = (from.x - text_left()).max(px(0.));
        let index = (x / column) as usize;
        let part = text.lines[line].visible(&(index..index));
        let rest = x - column * part.columns.start as f32;
        let drawn = part.start + shape(part.text, window).closest_index_for_x(rest);
        let range = text.buffer.line(line);
        let original = &text.buffer.text()[range.clone()];
        Some((side, range.start + Line::original(original, drawn)))
    }

    /// The line and the byte in it under the mouse, in the new version.
    fn name_under(&self, pane: Pane, at: Point<Pixels>, window: &Window) -> Option<(usize, usize)> {
        let (side, byte) = self.hit(pane, at, None, window)?;
        let document = self.document().filter(|_| side == Side::After)?;
        let buffer = &document.after.buffer;
        let line = buffer.line_at(byte);
        let handle = self.pane(pane).scroll.0.borrow().base_handle.clone();
        let x = at.x - handle.bounds().origin.x - handle.offset().x - text_left();
        let right = self.x_of(side, line, buffer.line(line).end, window);
        // Beside the text the nearest letter is not what the mouse is on.
        (x >= px(0.) && x <= right).then(|| (line, byte - buffer.line(line).start))
    }

    /// Handles a click in the text. Returns whether it was one.
    fn press(&mut self, pane: Pane, event: &MouseDownEvent, window: &Window) -> bool {
        let handle = self.pane(pane).scroll.0.borrow().base_handle.clone();
        let left = handle.bounds().origin.x + handle.offset().x + text_left();
        if event.position.x < left - ui(8.) {
            return false;
        }
        let extend = event.modifiers.shift.then_some(self.active);
        let Some((side, at)) = self.hit(pane, event.position, extend, window) else {
            return false;
        };
        self.active = side;
        self.marked = None;
        if let Some(document) = self.document_mut() {
            let buffer = &mut document.side_mut(side).buffer;
            let range = match event.click_count {
                1 if event.modifiers.shift => buffer.selection().anchor..at,
                1 => at..at,
                2 => buffer.word_at(at),
                _ => buffer.full_line(buffer.line_at(at)),
            };
            buffer.select(range.start, range.end);
        }
        true
    }

    /// A menu is about the selection if it is opened on it.
    fn press_right(&mut self, pane: Pane, at: Point<Pixels>, window: &Window) {
        let Some((side, at)) = self.hit(pane, at, None, window) else {
            return;
        };
        let selected = self.selection().map(Selection::range).unwrap_or_default();
        if side == self.active && selected.contains(&at) {
            return;
        }
        self.active = side;
        if let Some(document) = self.document_mut() {
            document.side_mut(side).buffer.select(at, at);
        }
    }

    fn drag(&mut self, pane: Pane, at: Point<Pixels>, window: &Window) {
        let side = self.active;
        let Some((_, at)) = self.hit(pane, at, Some(side), window) else {
            return;
        };
        if let Some(document) = self.document_mut() {
            let buffer = &mut document.side_mut(side).buffer;
            buffer.select(buffer.selection().anchor, at);
        }
        self.reveal_caret(0., window);
    }

    /// Leaves room for something that opens below the code.
    pub fn keep_caret_visible(&self, window: &Window) {
        self.reveal_caret(8., window);
    }

    /// Scrolls just enough to see the caret with some lines around it.
    fn reveal_caret(&self, margin: f32, window: &Window) {
        let side = self.active;
        let Some(pane) = self.pane_with(side) else {
            return;
        };
        let (listing, line) = (self.pane(pane), self.caret_line(side));
        let is_line = |row: &Row| matches!(*row, Row::Line { side: s, line: l, .. } if s == side && l == line);
        let Some(row) = listing.rows.iter().position(is_line) else {
            return;
        };
        let mut state = listing.scroll.0.borrow_mut();
        state.deferred_scroll_to_item = None;
        let (view, offset) = (state.base_handle.bounds().size, state.base_handle.offset());
        let height = line_height(window);
        let top = height * row as f32;
        // Shrinks in a pane too low for the margin.
        let margin = (height * margin)
            .min((view.height - height) / 2.)
            .max(px(0.));
        let highest = margin - top;
        let lowest = (view.height - margin - height - top).max(highest);
        let y = offset.y.clamp(highest, lowest).min(px(0.));
        let head = self.selection().unwrap_or_default().head;
        let x = self.x_of(side, line, head, window);
        let room = (view.width - text_left() - ui(24.)).max(px(0.));
        let x = offset.x.clamp(-x, room - x).min(px(0.));
        state.base_handle.set_offset(point(x, y));
    }

    /// The caret, the selection and search results on one line.
    pub fn overlays(&self, side: Side, line: usize, focused: bool, window: &Window) -> Vec<Div> {
        let Some(document) = self.document() else {
            return Vec::new();
        };
        let buffer = &document.side(side).buffer;
        let (range, full) = (buffer.line(line), buffer.full_line(line));
        let left = |at| text_left() + self.x_of(side, line, at, window);
        let marked = |from: Pixels, to: Pixels, color: Hsla| {
            let mark = div().absolute().top_0().h_full().bg(color);
            mark.left(from).w(to - from)
        };
        let mut overlays = Vec::new();
        if side == self.search_side() {
            let first = self
                .matches
                .partition_point(|found| found.end <= range.start);
            let found = self.matches[first..].iter();
            for found in found.take_while(|found| found.start < range.end) {
                let color = Hsla::from(rgb(theme::PARTIAL)).opacity(0.3);
                let to = left(found.end.min(range.end));
                overlays.push(marked(left(found.start.max(range.start)), to, color));
            }
        }
        if side != self.active {
            return overlays;
        }
        let selection = buffer.selection();
        let selected = selection.range();
        if selected.start < full.end && selected.end > full.start {
            let color = Hsla::from(rgb(theme::ACCENT)).opacity(0.35);
            let mut to = left(selected.end.min(range.end));
            if selected.end > range.end {
                // The line ending is selected too.
                to += ui(6.);
            }
            overlays.push(marked(left(selected.start.max(range.start)), to, color));
        }
        if focused && buffer.line_at(selection.head) == line {
            let caret = div().absolute().top_0().h_full().w(px(2.));
            overlays.push(caret.left(left(selection.head)).bg(rgb(theme::TEXT)));
        }
        overlays
    }

    /// The version that searching looks through.
    pub fn search_side(&self) -> Side {
        match self.document() {
            Some(document) if !document.after.exists => Side::Before,
            _ => Side::After,
        }
    }

    /// Makes the change at the caret the current one.
    pub fn follow_caret(&mut self) {
        let (side, line) = (self.active, self.caret_line(self.active));
        let Some(document) = self.document() else {
            return;
        };
        let at = document.blocks.iter().position(|block| {
            let range = block.side(side);
            (range.start..range.end()).contains(&line)
        });
        if let Some(block) = at.filter(|&block| block != self.current) {
            self.focus_change(block);
        }
    }
}

impl VersoWindow {
    /// Redraws after the caret moved in the code.
    pub(crate) fn caret_moved(&mut self, cx: &mut Context<Self>) {
        self.code_mut().follow_caret();
        cx.notify();
    }

    /// Redraws after the text was edited, and has it prepared again.
    pub(crate) fn code_edited(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.code().reveal_caret(MARGIN, window);
        self.refresh_code(cx);
    }

    fn press(&mut self, what: Do, window: &mut Window, cx: &mut Context<Self>) {
        let rows = |pane: &CodePane| {
            let pane = pane.pane_with(pane.active).map(|which| pane.pane(which));
            let height = pane.map_or(px(0.), |pane| {
                pane.scroll.0.borrow().base_handle.bounds().size.height
            });
            ((height / line_height(window)) as usize)
                .saturating_sub(2)
                .max(1)
        };
        if what == Do::Escape && self.find.is_some() {
            self.close_find(window, cx);
            return;
        }
        let code = self.code_mut();
        let (motion, extend) = match what {
            Do::Move(motion) => (motion, false),
            Do::Extend(motion) => (motion, true),
            Do::Page { down: true, extend } => (Motion::Down(rows(code)), extend),
            Do::Page { extend, .. } => (Motion::Up(rows(code)), extend),
            Do::Escape => {
                if let Some(head) = code.selection().map(|selection| selection.head)
                    && let Some(document) = code.document_mut()
                {
                    let active = if document.after.exists {
                        Side::After
                    } else {
                        Side::Before
                    };
                    document.side_mut(active).buffer.select(head, head);
                }
                cx.notify();
                return;
            }
            _ => {
                let edited = code.edit(|buffer| match what {
                    Do::Delete(motion) => buffer.delete(motion),
                    Do::NewLine => Some(buffer.new_line()),
                    Do::Indent => Some(buffer.indent()),
                    _ => Some(buffer.outdent()),
                });
                if edited {
                    self.code_edited(window, cx);
                }
                return;
            }
        };
        let side = code.active;
        if let Some(document) = code.document_mut() {
            document.side_mut(side).buffer.move_caret(motion, extend);
        }
        self.caret_moved(cx);
        self.code().reveal_caret(MARGIN, window);
    }

    /// Selects text in the file and scrolls to it.
    pub(crate) fn select_in_code(
        &mut self,
        range: Range<usize>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let code = self.code_mut();
        let side = code.search_side();
        code.show_side(side);
        if let Some(document) = code.document_mut() {
            let buffer = &mut document.side_mut(side).buffer;
            buffer.select(range.start, range.end);
        }
        code.follow_caret();
        // Far from the edges, because what is around it matters too.
        code.reveal_caret(8., window);
        cx.notify();
    }

    /// Runs the commands that act on text.
    pub(crate) fn run_on_text(
        &mut self,
        command: Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let code = self.code_mut();
        let side = code.active;
        let Some(document) = code.document_mut() else {
            return;
        };
        let buffer = &mut document.side_mut(side).buffer;
        let edited = match command {
            Command::Copy | Command::Cut => {
                if buffer.selection().is_empty() {
                    // Without a selection the whole line is meant.
                    let line = buffer.full_line(buffer.line_at(buffer.selection().head));
                    if command == Command::Copy {
                        let text = buffer.text()[line].to_owned();
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                        return;
                    }
                    buffer.select(line.start, line.end);
                }
                let text = buffer.selected_text().to_owned();
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                if command == Command::Copy {
                    return;
                }
                code.edit(|buffer| buffer.delete(Motion::Right))
            }
            Command::Paste => {
                let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
                    return;
                };
                code.edit(|buffer| {
                    // What is pasted gets the line endings of this file.
                    let text = text.replace("\r\n", "\n");
                    let text = text.replace('\n', buffer.line_ending());
                    Some(buffer.insert(&text))
                })
            }
            Command::Undo => code.edit(|buffer| buffer.undo()),
            Command::Redo => code.edit(|buffer| buffer.redo()),
            Command::SelectAll => {
                buffer.select_all();
                false
            }
            Command::SelectLine => {
                let selected = buffer.selection().range();
                let start = buffer.full_line(buffer.line_at(selected.start)).start;
                let end = buffer.full_line(buffer.line_at(selected.end)).end;
                buffer.select(start, end);
                false
            }
            Command::SelectWord => {
                let word = buffer.word_at(buffer.selection().head);
                buffer.select(word.start, word.end);
                false
            }
            _ => return,
        };
        self.code_focus.focus(window, cx);
        if edited {
            self.code_edited(window, cx);
        }
        cx.notify();
    }

    /// Input methods count in UTF-16 from the start of the document. Counting
    /// from the line of the selection means the same to them and does not
    /// slow down with the size of the file.
    fn input_origin(&self) -> usize {
        let code = self.code();
        let start = code.selection().unwrap_or_default().range().start;
        let start = code
            .marked
            .as_ref()
            .map_or(start, |marked| marked.start.min(start));
        code.document().map_or(0, |document| {
            let buffer = &document.side(code.active).buffer;
            buffer.line(buffer.line_at(start)).start
        })
    }

    fn input_text(&self) -> &str {
        let code = self.code();
        let text = code.document().map(|document| document.side(code.active));
        text.map_or("", |text| &text.buffer.text()[self.input_origin()..])
    }

    fn utf16_to_bytes(&self, range: &Range<usize>) -> Range<usize> {
        let text = self.input_text();
        let byte = |units: usize| {
            let mut left = units;
            let mut characters = text.char_indices();
            let found = characters.find(|(_, c)| {
                let done = left == 0;
                left = left.saturating_sub(c.len_utf16());
                done
            });
            self.input_origin() + found.map_or(text.len(), |(at, _)| at)
        };
        byte(range.start)..byte(range.end)
    }

    fn bytes_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        let text = self.input_text();
        let origin = self.input_origin();
        let units = |at: usize| text[..at - origin].chars().map(char::len_utf16).sum();
        units(range.start)..units(range.end)
    }

    /// Replaces the text being composed, or the selection.
    fn type_text(&mut self, range: Option<Range<usize>>, text: &str, composing: bool) -> bool {
        let range = range.map(|range| self.utf16_to_bytes(&range));
        let code = self.code_mut();
        let range = range.or(code.marked.take());
        let mut start = 0;
        let edited = code.edit(|buffer| {
            if let Some(range) = range {
                buffer.select(range.start, range.end);
            }
            start = buffer.selection().range().start;
            Some(buffer.insert(text))
        });
        if edited && composing && !text.is_empty() {
            code.marked = Some(start..start + text.len());
        }
        edited
    }
}

impl EntityInputHandler for VersoWindow {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.utf16_to_bytes(&range);
        *adjusted = Some(self.bytes_to_utf16(&range));
        let origin = self.input_origin();
        Some(self.input_text()[range.start - origin..range.end - origin].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let selection = self.code().selection()?;
        Some(UTF16Selection {
            range: self.bytes_to_utf16(&selection.range()),
            reversed: selection.head < selection.anchor,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let marked = self.code().marked.as_ref()?;
        Some(self.bytes_to_utf16(marked))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.code_mut().marked = None;
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.type_text(range, text, false) {
            self.code_edited(window, cx);
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.type_text(range, text, true) {
            self.code_edited(window, cx);
        }
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let at = self.utf16_to_bytes(&range).start;
        let code = self.code();
        let side = code.active;
        let line = code.document()?.side(side).buffer.line_at(at);
        let listing = code.pane(code.pane_with(side)?);
        let is_line = |row: &Row| matches!(*row, Row::Line { side: s, line: l, .. } if s == side && l == line);
        let row = listing.rows.iter().position(is_line)?;
        let handle = listing.scroll.0.borrow().base_handle.clone();
        let x = text_left() + code.x_of(side, line, at, window);
        let within = point(x, line_height(window) * row as f32);
        Some(Bounds::new(
            handle.bounds().origin + handle.offset() + within,
            size(px(2.), line_height(window)),
        ))
    }

    fn character_index_for_point(
        &mut self,
        at: Point<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let code = self.code();
        let pane = code.pane_with(code.active)?;
        let (_, at) = code.hit(pane, at, Some(code.active), window)?;
        let origin = self.input_origin();
        (at >= origin).then(|| self.bytes_to_utf16(&(at..at)).start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::tests::{open, settle};
    use crate::window::Mode;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    fn text(view: &VersoWindow) -> String {
        let document = view.code().document().unwrap();
        document.after.buffer.text().to_string()
    }

    fn blocks(view: &VersoWindow) -> usize {
        view.code().document().unwrap().blocks.len()
    }

    /// Where a column of a row is on screen.
    fn place(
        view: &gpui::Entity<VersoWindow>,
        pane: Pane,
        row: usize,
        column: usize,
        cx: &mut VisualTestContext,
    ) -> Point<Pixels> {
        cx.update(|window, cx| {
            let view = view.read(cx);
            let handle = view.code().pane(pane).scroll.0.borrow().base_handle.clone();
            let width = shape("0".into(), window).width();
            let x = text_left() + width * column as f32 + px(1.);
            let y = line_height(window) * (row as f32 + 0.5);
            handle.bounds().origin + handle.offset() + point(x, y)
        })
    }

    #[gpui::test]
    fn a_click_far_down_finds_its_line_on_a_scaled_display(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let old: String = (0..400).map(|line| format!("line {line}\n")).collect();
        let new = old.replace("line 0\n", "first\n");
        let (view, cx) = open(directory.path(), [&old, &new], cx);
        // A line of 21 pixels is drawn 31 device pixels high here, not 31.5.
        cx.update(|window, _| window.set_scale_factor(1.5));
        settle(cx);
        view.update(cx, |view, cx| {
            let pane = view.code().pane(Pane::Main);
            pane.scroll.scroll_to_item(300, gpui::ScrollStrategy::Top);
            cx.notify();
        });
        settle(cx);
        let (at, line) = view.read_with(cx, |view, _| {
            let pane = view.code().pane(Pane::Main);
            let state = pane.scroll.0.borrow();
            let handle = &state.base_handle;
            // As high as the rows are drawn, whatever they were meant to be.
            let sizes = state.last_item_size.expect("the list has been drawn");
            let height = sizes.contents.height / pane.rows.len() as f32;
            let row = 310;
            let Row::Line { line, .. } = pane.rows[row] else {
                panic!("row {row} is not a line");
            };
            let down = point(text_left() + px(1.), height * (row as f32 + 0.5));
            (handle.bounds().origin + handle.offset() + down, line)
        });
        cx.simulate_click(at, Modifiers::default());
        view.read_with(cx, |view, _| {
            assert_eq!(view.code().caret_line(Side::After), line);
        });
    }

    #[gpui::test]
    fn typing_updates_the_text_and_its_changes(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let old = "one\ntwo\nthree\nfour\nfive\n";
        let (view, cx) = open(directory.path(), [old, "one\n2\nthree\nfour\nfive\n"], cx);
        // Opening a changed file puts the caret at its first change.
        cx.simulate_keystrokes("down down end");
        cx.simulate_input(" más");
        view.read_with(cx, |view, _| {
            assert_eq!(text(view), "one\n2\nthree\nfour más\nfive\n");
            // Known before anything was compared again.
            assert_eq!(blocks(view), 2);
        });
        settle(cx);
        view.read_with(cx, |view, _| {
            assert_eq!(blocks(view), 2);
            assert_eq!(view.code().current, 1);
            assert!(view.code().is_unsaved());
        });
        cx.simulate_keystrokes("enter ctrl-backspace ctrl-z ctrl-z ctrl-z ctrl-z");
        settle(cx);
        view.read_with(cx, |view, _| {
            assert_eq!(text(view), "one\n2\nthree\nfour\nfive\n");
            assert_eq!(blocks(view), 1);
            assert!(!view.code().is_unsaved());
        });
        cx.simulate_keystrokes("ctrl-a delete");
        settle(cx);
        cx.simulate_input("x");
        settle(cx);
        view.read_with(cx, |view, _| assert_eq!(text(view), "x"));
    }

    #[gpui::test]
    fn text_is_selected_with_the_mouse_in_either_version(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (view, cx) = open(
            directory.path(),
            ["\told line\nsame\n", "\tnew line\nsame\n"],
            cx,
        );
        // The old code is away until it is asked for.
        view.update(cx, |view, cx| view.toggle_old_code(cx));
        settle(cx);
        for (pane, expected) in [(Pane::Main, "new line\nsa"), (Pane::Old, "old line\nsa")] {
            let from = place(&view, pane, 0, 4, cx);
            let to = place(&view, pane, 1, 2, cx);
            cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
            settle(cx);
            cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
            cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
            settle(cx);
            // Moving on without the button changes nothing.
            cx.simulate_mouse_move(from, None, Modifiers::default());
            cx.simulate_keystrokes("ctrl-c");
            let copied = cx.read_from_clipboard().and_then(|item| item.text());
            assert_eq!(copied.as_deref(), Some(expected));
        }
        // The old version cannot be typed in.
        cx.simulate_input("x");
        cx.simulate_keystrokes("backspace ctrl-x");
        view.read_with(cx, |view, _| assert_eq!(text(view), "\tnew line\nsame\n"));
    }

    #[gpui::test]
    fn cut_and_paste_use_lines_and_the_files_line_endings(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (view, cx) = open(directory.path(), ["a\r\nb\r\n", "a\r\nb\r\n"], cx);
        view.update(cx, |view, cx| {
            view.open_path(&verso_core::RepoPath::new("a.txt"), cx);
        });
        settle(cx);
        cx.simulate_keystrokes("ctrl-x ctrl-end ctrl-v");
        view.read_with(cx, |view, _| assert_eq!(text(view), "b\r\na\r\n"));
        cx.write_to_clipboard(ClipboardItem::new_string("x\ny".into()));
        cx.simulate_keystrokes("ctrl-v");
        view.read_with(cx, |view, _| assert_eq!(text(view), "b\r\na\r\nx\r\ny"));
    }

    #[gpui::test]
    fn the_caret_stays_on_screen(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let long: String = (0..300)
            .map(|n| format!("{n} {}\n", "x".repeat(400)))
            .collect();
        let (view, cx) = open(directory.path(), ["", &long], cx);
        for keys in [
            "ctrl-end",
            "up end",
            "ctrl-home",
            "pagedown pagedown",
            "end",
            "home",
        ] {
            cx.simulate_keystrokes(keys);
            settle(cx);
            cx.update(|window, cx| {
                let code = view.read(cx).code();
                let handle = code.pane(Pane::Main).scroll.0.borrow().base_handle.clone();
                let head = code.selection().unwrap().head;
                let line = code.caret_line(Side::After);
                let x = text_left() + code.x_of(Side::After, line, head, window);
                let y = line_height(window) * line as f32;
                let at = point(x, y) + handle.offset();
                let view = handle.bounds().size;
                assert!(at.x >= text_left() && at.x < view.width, "{keys}: {at:?}");
                assert!(at.y >= px(0.) && at.y < view.height, "{keys}: {at:?}");
            });
        }
    }

    #[gpui::test]
    fn composed_text_replaces_itself(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let (view, cx) = open(directory.path(), ["", "😀 a\n"], cx);
        cx.simulate_keystrokes("end");
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.replace_and_mark_text_in_range(None, "に", None, window, cx);
                view.replace_and_mark_text_in_range(None, "にほ", None, window, cx);
                assert_eq!(view.marked_text_range(window, cx), Some(4..6));
                view.replace_text_in_range(None, "日本", window, cx);
                assert_eq!(view.marked_text_range(window, cx), None);
                assert_eq!(text(view), "😀 a日本\n");
                let mut adjusted = None;
                let part = view.text_for_range(2..5, &mut adjusted, window, cx);
                assert_eq!(part.as_deref(), Some(" a日"));
            });
        });
    }

    /// Edits at random in every view, which must never point outside a file.
    #[gpui::test]
    fn random_edits_never_break_the_layout(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let old = "a\nb\nc\nd\ne\nf\ng\n";
        let (view, cx) = open(directory.path(), [old, "a\nB\nc\ne\nf\nnew\ng"], cx);
        let mut seed = 3u64;
        let mut random = |below: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            (seed >> 33) as usize % below
        };
        for step in 0..400 {
            let mode = [Mode::Below, Mode::InPlace, Mode::Unfolded][random(3)];
            view.update(cx, |view, cx| match random(9) {
                0 => view.set_mode(mode, cx),
                1 => view.toggle_old_code(cx),
                2 => view.move_change(random(2) == 0, cx),
                3 if blocks(view) > 0 => {
                    let block = random(blocks(view));
                    view.code_mut().click_fold(block);
                }
                _ => {}
            });
            let keys = [
                "enter",
                "backspace",
                "delete",
                "ctrl-z",
                "ctrl-shift-z",
                "tab",
                "ctrl-end",
                "ctrl-home",
                "down",
                "up",
                "shift-down",
                "shift-up shift-up",
                "ctrl-x",
                "ctrl-v",
                "right",
                "ctrl-a",
                "end",
                "ctrl-backspace",
            ];
            cx.simulate_keystrokes(keys[random(keys.len())]);
            cx.simulate_input(["", "x", "é"][random(3)]);
            // Drawing asks for every visible row.
            if step % 2 == 0 {
                settle(cx);
            } else {
                cx.update(|window, cx| window.draw(cx).clear(cx));
            }
            view.read_with(cx, |view, _| {
                let document = view.code().document().unwrap();
                assert_eq!(
                    document.after.lines.len(),
                    document.after.buffer.line_count()
                );
                for pane in [Pane::Main, Pane::Old] {
                    for row in view.code().pane(pane).rows.iter() {
                        if let Row::Line { side, line, .. } = *row {
                            assert!(line < document.side(side).lines.len());
                        }
                    }
                }
            });
        }
    }
}
