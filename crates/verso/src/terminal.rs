//! Draws a terminal, and passes on what is typed and clicked.

use crate::command::{Command, Run};
use crate::theme::{self, rgb, ui};
use crate::window::{icon_segment, muted, segment, segments};
use gpui::{
    AnyElement, App, BorderStyle, Bounds, ClipboardItem, Context, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, Hsla, KeyBinding, KeyContext, KeyDownEvent,
    Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, NoAction, Pixels, Point,
    Render, ScrollEvent, ShapedLine, SharedString, Size, StrikethroughStyle, Subscription,
    TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window, canvas, div, fill, font, outline,
    point, prelude::*, px, size,
};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_component::scroll::{ScrollableElement, ScrollbarAxis, ScrollbarHandle};
use regex::Regex;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::LazyLock;
use verso_terminal::{Button, Held, Mouse, Shape, Spot, Step, Terminal, View, What};

static ADDRESS: LazyLock<Regex> = LazyLock::new(|| {
    let pattern = r#"https?://[^\s"'<>`]*[^\s"'<>`.,;:!?)\]}]"#;
    Regex::new(pattern).expect("the pattern is valid")
});

/// Keys that mean something elsewhere, but always belong to the program here.
pub fn bind_keys(cx: &mut App) {
    let mut keys = vec!["tab", "shift-tab"];
    if !cfg!(target_os = "macos") {
        keys.push("ctrl-c");
    }
    let bind = |keys| KeyBinding::new(keys, NoAction {}, Some("Terminal"));
    cx.bind_keys(keys.into_iter().map(bind));
}

/// The colours of the theme, for programs to choose from.
pub(crate) fn palette() -> verso_terminal::Palette {
    let color = |color| u32::from(rgb(color)) >> 8;
    let light = |color: u32| color.to_be_bytes().into_iter().map(u32::from).sum::<u32>() > 382;
    let (text, background) = (color(theme::TEXT), color(theme::EDITOR));
    // Black is dark on every theme, as programs write it on other colours.
    let black = if light(background) {
        text
    } else {
        color(theme::BORDER)
    };
    let basic = [
        black,
        color(theme::CONFLICT),
        color(theme::ADDED),
        color(theme::PARTIAL),
        color(theme::ACCENT),
        color(theme::KEYWORD),
        color(theme::TYPE),
        color(theme::MUTED),
    ];
    let mut all = [0; 16];
    all[..8].copy_from_slice(&basic);
    all[8..].copy_from_slice(&basic);
    all[8] = color(theme::LINE_NUMBER);
    all[15] = text;
    verso_terminal::Palette {
        text,
        background,
        basic: all,
    }
}

/// Where a piece of the output leads.
#[derive(Clone, Debug, PartialEq)]
enum Target {
    /// With the line and column, from one.
    File(PathBuf, usize, usize),
    Address(String),
}

/// The links in lines that were looked at, by bytes.
type Known = HashMap<String, Vec<(Range<usize>, Target)>>;

pub(crate) enum TerminalEvent {
    /// Show a place in a file, with its line and column.
    Go(PathBuf, usize, usize),
}

/// What was drawn last, to find out what the mouse is on.
struct Drawn {
    bounds: Bounds<Pixels>,
    cell: Size<Pixels>,
    view: View,
    links: Vec<(usize, Range<usize>, Target)>,
}

struct Find {
    query: Entity<InputState>,
    match_case: bool,
    result: Option<(usize, usize)>,
    _events: Subscription,
}

pub(crate) struct TerminalView {
    terminal: Terminal,
    /// Where files are looked for that the output names.
    folders: Rc<Vec<PathBuf>>,
    pub(crate) focus: FocusHandle,
    drawn: Rc<RefCell<Option<Drawn>>>,
    /// Links by the text of their line, as each needs a look at the disk.
    known: Rc<RefCell<Known>>,
    selecting: bool,
    /// The button that the program was told about.
    reported: Option<Button>,
    /// What the wheel turned beyond whole lines.
    turned: f32,
    /// Whether the mouse is on a link.
    on_link: bool,
    /// Text that an input method has not finished yet.
    marked: Option<String>,
    find: Option<Find>,
    _focus: [Subscription; 2],
}

impl EventEmitter<TerminalEvent> for TerminalView {}

fn held(modifiers: Modifiers) -> Held {
    Held {
        control: modifiers.control,
        alt: modifiers.alt,
        shift: modifiers.shift,
    }
}

fn button(button: MouseButton) -> Option<Button> {
    match button {
        MouseButton::Left => Some(Button::Left),
        MouseButton::Middle => Some(Button::Middle),
        MouseButton::Right => Some(Button::Right),
        MouseButton::Navigate(_) => None,
    }
}

/// The room around the text.
fn margin() -> Point<Pixels> {
    point(ui(10.), ui(4.))
}

/// The room one character takes. Lines have no gaps, so that frames drawn with
/// characters are closed.
fn cell(window: &Window) -> Size<Pixels> {
    let text = window.text_system();
    let id = text.resolve_font(&font(theme::code_font()));
    let size = theme::code_size();
    let width = text.ch_advance(id, size).unwrap_or(size * 0.6);
    let height = text.ascent(id, size) + text.descent(id, size).abs();
    gpui::size(width, window.pixel_snap(px(f32::from(height).ceil())))
}

/// The places and addresses in a line, by bytes.
fn links(text: &str, folders: &[PathBuf]) -> Vec<(Range<usize>, Target)> {
    let addresses = ADDRESS.find_iter(text);
    let mut found: Vec<_> = addresses
        .map(|found| (found.range(), Target::Address(found.as_str().to_owned())))
        .collect();
    if let Some(place) = verso_run::place(text)
        && !found
            .iter()
            .any(|(range, _)| range.contains(&place.range.start))
    {
        let paths = folders.iter().map(|folder| folder.join(place.path));
        if let Some(path) = paths.into_iter().find(|path| path.is_file()) {
            let target = Target::File(path, place.line, place.column);
            found.push((place.range, target));
        }
    }
    found
}

impl Drawn {
    fn spot(&self, at: Point<Pixels>) -> Spot {
        let from = at - self.bounds.origin;
        let column = (from.x / self.cell.width).max(0.);
        Spot {
            row: ((from.y / self.cell.height).max(0.) as usize)
                .min(self.view.rows.len().saturating_sub(1)),
            column: (column as usize).min(self.view.columns.saturating_sub(1)),
            right: column.fract() >= 0.5 || column as usize >= self.view.columns,
        }
    }

    fn link(&self, at: Point<Pixels>) -> Option<&Target> {
        if !self.bounds.contains(&at) {
            return None;
        }
        let spot = self.spot(at);
        let on = |(row, columns, _): &&(usize, Range<usize>, Target)| {
            *row == spot.row && columns.contains(&spot.column)
        };
        self.links.iter().find(on).map(|(_, _, target)| target)
    }

    /// Finds links, also in lines that take several rows.
    fn find_links(
        view: &View,
        folders: &[PathBuf],
        known: &mut Known,
    ) -> Vec<(usize, Range<usize>, Target)> {
        // What is no longer on screen is forgotten, and looked for again.
        let mut kept = HashMap::new();
        let mut all = Vec::new();
        let mut start = 0;
        while start < view.rows.len() {
            let wraps = view.rows[start..].iter().take_while(|row| row.wraps);
            let end = (start + wraps.count() + 1).min(view.rows.len());
            let mut text = String::new();
            // Where each row starts in the text.
            let mut starts = Vec::new();
            for row in &view.rows[start..end] {
                starts.push(text.len());
                text.push_str(&row.text);
            }
            if !text.is_empty() {
                let found = known.remove(&text).unwrap_or_else(|| links(&text, folders));
                for (range, target) in &found {
                    for (index, &from) in starts.iter().enumerate() {
                        let row = &view.rows[start + index];
                        let within = |(at, _): &(usize, char)| range.contains(&(from + at));
                        let on = row.text.char_indices().zip(&row.columns);
                        let mut on = on.filter(|(letter, _)| within(letter)).map(|(_, c)| *c);
                        if let Some(first) = on.next() {
                            let last = on.last().unwrap_or(first);
                            all.push((start + index, first..last + 1, target.clone()));
                        }
                    }
                }
                kept.insert(text, found);
            }
            start = end;
        }
        *known = kept;
        all
    }
}

/// Lets the scroll bar move a terminal, which counts in lines from the end.
#[derive(Clone)]
struct Bar(Terminal, Rc<RefCell<Option<Drawn>>>);

impl Bar {
    fn measure<T: Default>(&self, get: impl FnOnce(&Drawn) -> T) -> T {
        self.1.borrow().as_ref().map(get).unwrap_or_default()
    }

    /// The most lines that can be above the visible ones.
    fn above(drawn: &Drawn) -> usize {
        drawn.view.lines - drawn.view.rows.len()
    }
}

impl ScrollbarHandle for Bar {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.measure(|drawn| drawn.bounds)
    }

    fn offset(&self) -> Point<Pixels> {
        self.measure(|drawn| {
            let above = Self::above(drawn) - drawn.view.offset;
            point(px(0.), -drawn.cell.height * above as f32)
        })
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        let below = self.measure(|drawn| {
            let above = (-offset.y / drawn.cell.height).round().max(0.) as usize;
            Self::above(drawn).saturating_sub(above)
        });
        self.0.scroll_to(below);
    }

    fn content_size(&self) -> Size<Pixels> {
        self.measure(|drawn| {
            let height = drawn.bounds.size.height + drawn.cell.height * Self::above(drawn) as f32;
            size(drawn.bounds.size.width, height)
        })
    }
}

impl TerminalView {
    pub fn new(
        terminal: Terminal,
        folders: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        let events = [
            cx.on_focus(&focus, window, |this, _, cx| {
                this.terminal.set_focused(true);
                cx.notify();
            }),
            cx.on_blur(&focus, window, |this, _, cx| {
                this.terminal.set_focused(false);
                cx.notify();
            }),
        ];
        Self {
            terminal,
            folders: Rc::new(folders),
            focus,
            drawn: Rc::default(),
            known: Rc::default(),
            selecting: false,
            reported: None,
            turned: 0.,
            on_link: false,
            marked: None,
            find: None,
            _focus: events,
        }
    }

    fn spot(&self, at: Point<Pixels>) -> Option<Spot> {
        Some(self.drawn.borrow().as_ref()?.spot(at))
    }

    fn link(&self, at: Point<Pixels>) -> Option<Target> {
        self.drawn.borrow().as_ref()?.link(at).cloned()
    }

    /// Tells the program about the mouse. Returns whether it wants to know.
    fn report(&self, what: What, button: Option<Button>, spot: Spot, held: Held) -> bool {
        self.terminal.use_mouse(Mouse {
            what,
            button,
            row: spot.row,
            column: spot.column,
            held,
        })
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        let Some(spot) = self.spot(event.position) else {
            return;
        };
        cx.notify();
        let held = held(event.modifiers);
        let pressed = button(event.button);
        // Shift and Ctrl keep the mouse from the program.
        let own = held.shift || event.modifiers.secondary(cx);
        // Its own menu could not be used beside the one of Verso.
        if !own
            && event.button != MouseButton::Right
            && pressed.is_some()
            && self.report(What::Press, pressed, spot, held)
        {
            self.reported = pressed;
            return;
        }
        match event.button {
            MouseButton::Left if held.shift => {
                self.terminal.extend_selection(spot);
                self.selecting = true;
            }
            MouseButton::Left => {
                self.terminal.select(spot, event.click_count);
                self.selecting = true;
            }
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            MouseButton::Middle => {
                if let Some(text) = cx.read_from_primary().and_then(|item| item.text()) {
                    self.terminal.paste(&text);
                }
            }
            _ => {}
        }
    }

    /// The mouse was moved, also outside of the terminal while a button is
    /// held.
    fn mouse_moved(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let on_link = self.link(event.position).is_some();
        if on_link != self.on_link {
            self.on_link = on_link;
            cx.notify();
        }
        let Some(spot) = self.spot(event.position) else {
            return;
        };
        if self.selecting {
            if event.pressed_button != Some(MouseButton::Left) {
                self.selecting = false;
                return;
            }
            let bounds = self.drawn.borrow().as_ref().map(|drawn| drawn.bounds);
            if let Some(bounds) = bounds {
                if event.position.y < bounds.top() {
                    self.terminal.scroll(
                        1,
                        0,
                        0,
                        Held {
                            shift: true,
                            ..Held::default()
                        },
                    );
                } else if event.position.y > bounds.bottom() {
                    self.terminal.scroll(
                        -1,
                        0,
                        0,
                        Held {
                            shift: true,
                            ..Held::default()
                        },
                    );
                }
            }
            self.terminal.extend_selection(spot);
            cx.notify();
        } else if !event.modifiers.shift {
            self.report(What::Move, self.reported, spot, held(event.modifiers));
        }
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        if self.reported.is_some() && self.reported == button(event.button) {
            if let Some(spot) = self.spot(event.position) {
                self.report(What::Release, self.reported, spot, held(event.modifiers));
            }
            self.reported = None;
            return;
        }
        if event.button != MouseButton::Left || !self.selecting {
            return;
        }
        self.selecting = false;
        cx.notify();
        if let Some(text) = self.terminal.selected_text() {
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            cx.write_to_primary(ClipboardItem::new_string(text));
            #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
            drop(text);
            return;
        }
        self.terminal.deselect();
        match self.link(event.position) {
            Some(Target::File(path, line, column)) => {
                cx.emit(TerminalEvent::Go(path, line, column));
            }
            Some(Target::Address(address)) => cx.open_url(&address),
            None => {}
        }
    }

    fn wheel(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let Some((spot, height)) = self
            .drawn
            .borrow()
            .as_ref()
            .map(|drawn| (drawn.spot(event.position), drawn.cell.height))
        else {
            return;
        };
        self.turned += event.delta.pixel_delta(height).y / height;
        let lines = self.turned.trunc();
        self.turned -= lines;
        if lines != 0. {
            let held = held(event.modifiers);
            self.terminal
                .scroll(lines as i32, spot.row, spot.column, held);
            cx.notify();
        }
        cx.stop_propagation();
    }

    fn copy(&self, cx: &mut Context<Self>) {
        if let Some(text) = self.terminal.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.terminal.deselect();
            self.terminal.paste(&text);
            cx.notify();
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        let modifiers = key.modifiers;
        let clipboard = match cfg!(target_os = "macos") {
            true => modifiers.platform,
            false => modifiers.control && modifiers.shift && !modifiers.alt,
        };
        match key.key.as_str() {
            "c" if clipboard => self.copy(cx),
            "v" if clipboard => self.paste(cx),
            "insert" if modifiers.shift => self.paste(cx),
            _ if modifiers.platform => return,
            // The input method uses it.
            _ if self.marked.is_some() => return,
            name => {
                let typed = key.key_char.as_deref();
                if !self.terminal.press_key(name, typed, held(modifiers)) {
                    return;
                }
                self.terminal.deselect();
                cx.notify();
            }
        }
        cx.stop_propagation();
    }

    fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.terminal.selected_text();
        let selected = selected.filter(|text| !text.contains('\n'));
        let find = self.find.get_or_insert_with(|| {
            let query = cx.new(|cx| InputState::new(window, cx).placeholder("Find"));
            let events = cx.subscribe(&query, |this, _, event, cx| match event {
                InputEvent::Change => this.search(Step::Stay, cx),
                InputEvent::PressEnter { shift: true, .. } => this.search(Step::Previous, cx),
                InputEvent::PressEnter { .. } => this.search(Step::Next, cx),
                _ => {}
            });
            Find {
                query,
                match_case: false,
                result: None,
                _events: events,
            }
        });
        find.query.update(cx, |query, cx| {
            if let Some(text) = selected {
                query.set_value(text, window, cx);
            }
            query.focus(window, cx);
        });
        self.search(Step::Stay, cx);
    }

    fn search(&mut self, step: Step, cx: &mut Context<Self>) {
        if let Some(find) = &mut self.find {
            let query = find.query.read(cx).value();
            find.result = self.terminal.find(&query, find.match_case, step);
            cx.notify();
        }
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn find_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let find = self.find.as_ref()?;
        let result = match find.result {
            _ if find.query.read(cx).value().is_empty() => String::new(),
            Some((index, count)) => format!("{index} of {count}"),
            None => "No matches".into(),
        };
        let case = segment("Aa", find.match_case).on_click(cx.listener(|this, _, _, cx| {
            if let Some(find) = &mut this.find {
                find.match_case = !find.match_case;
            }
            this.search(Step::Stay, cx);
        }));
        let step = |name, step| {
            segment(name, false).on_click(cx.listener(move |this, _, _, cx| this.search(step, cx)))
        };
        let steps = segments()
            .child(step("Previous", Step::Previous))
            .child(step("Next", Step::Next));
        let close = icon_segment("close-find", "x", false)
            .on_click(cx.listener(|this, _, window, cx| this.close_find(window, cx)));
        let bar = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .h(ui(38.))
            .px(ui(10.))
            .bg(rgb(theme::PANEL))
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .key_context("Find")
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.close_find(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(div().w(ui(320.)).child(Input::new(&find.query)))
            .child(segments().child(case))
            .child(steps)
            .child(muted(result))
            .child(div().flex_1())
            .child(segments().child(close));
        Some(bar.into_any_element())
    }

    /// The text itself, which decides how large the terminal is.
    fn text(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let entity = cx.entity();
        let (terminal, focus) = (self.terminal.clone(), self.focus.clone());
        let (drawn, known) = (self.drawn.clone(), self.known.clone());
        let (folders, marked) = (self.folders.clone(), self.marked.clone());
        let held = self.selecting || self.reported.is_some();
        canvas(
            move |bounds, window, _| {
                let cell = cell(window);
                let count = |room: Pixels, one: Pixels| (room / one).clamp(0., 1000.) as u16;
                if bounds.size.height >= cell.height {
                    terminal.resize(verso_terminal::Size {
                        columns: count(bounds.size.width, cell.width),
                        rows: count(bounds.size.height, cell.height),
                    });
                }
                terminal.set_palette(palette());
                let view = terminal.view();
                let links = Drawn::find_links(&view, &folders, &mut known.borrow_mut());
                let painted = Painted::new(&view, &links, bounds.origin, cell, window);
                let shows_cursor = terminal.is_running();
                *drawn.borrow_mut() = Some(Drawn {
                    bounds,
                    cell,
                    view,
                    links,
                });
                (painted, shows_cursor)
            },
            move |bounds, (painted, shows_cursor), window, cx| {
                let focused = focus.is_focused(window);
                window.handle_input(&focus, ElementInputHandler::new(bounds, entity.clone()), cx);
                window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
                    painted.paint(shows_cursor, focused, marked, window, cx);
                });
                if !held {
                    return;
                }
                // Goes on when the mouse leaves the terminal.
                let moved = entity.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase.bubble() {
                        moved.update(cx, |this, cx| this.mouse_moved(event, cx));
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase.bubble() {
                        entity.update(cx, |this, cx| this.mouse_up(event, cx));
                    }
                });
            },
        )
        .size_full()
    }
}

/// Everything about a view that is ready to be painted.
struct Painted {
    origin: Point<Pixels>,
    cell: Size<Pixels>,
    fills: Vec<(Bounds<Pixels>, Hsla)>,
    texts: Vec<(Point<Pixels>, ShapedLine)>,
    /// With the text below it in the colour of the background.
    cursor: Option<(Bounds<Pixels>, Shape, ShapedLine)>,
}

fn shape(text: String, width: Option<Pixels>, run: TextRun, window: &Window) -> ShapedLine {
    let run = TextRun {
        len: text.len(),
        ..run
    };
    let text = SharedString::from(text);
    let shaper = window.text_system();
    shaper.shape_line(text, theme::code_size(), &[run], width)
}

fn plain_run(color: Hsla) -> TextRun {
    TextRun {
        len: 0,
        font: font(theme::code_font()),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

impl Painted {
    fn new(
        view: &View,
        links: &[(usize, Range<usize>, Target)],
        origin: Point<Pixels>,
        cell: Size<Pixels>,
        window: &Window,
    ) -> Self {
        // Neighbours share their edge, so that no line is left between them.
        let area = |row: usize, columns: &Range<usize>| {
            let x = |column: usize| window.pixel_snap(origin.x + cell.width * column as f32);
            let y = |row: usize| window.pixel_snap(origin.y + cell.height * row as f32);
            Bounds::from_corners(
                point(x(columns.start), y(row)),
                point(x(columns.end), y(row + 1)),
            )
        };
        let hsla = |color: u32| Hsla::from(gpui::rgb(color));
        let line = |color| UnderlineStyle {
            thickness: px(1.),
            color: Some(color),
            wavy: false,
        };
        let (mut fills, mut texts) = (Vec::new(), Vec::new());
        for (index, row) in view.rows.iter().enumerate() {
            for span in &row.spans {
                if let Some(back) = span.style.back {
                    fills.push((area(index, &span.columns), hsla(back)));
                }
            }
            if let Some(selected) = &row.selected {
                fills.push((area(index, selected), rgb(theme::SELECTED).into()));
            }
            for (_, columns, _) in links.iter().filter(|(row, ..)| *row == index) {
                let mut under = area(index, columns);
                under.origin.y = under.bottom() - px(1.);
                under.size.height = px(1.);
                fills.push((under, rgb(theme::LINK).into()));
            }
            for span in row.spans.iter().filter(|span| !span.text.is_empty()) {
                let style = span.style;
                let color = hsla(style.color);
                let mut run = plain_run(color);
                if style.bold {
                    run.font = run.font.bold();
                }
                if style.italic {
                    run.font = run.font.italic();
                }
                run.underline = style.underline.then(|| line(color));
                run.strikethrough = style.strike.then_some(StrikethroughStyle {
                    thickness: px(1.),
                    color: Some(color),
                });
                // Each letter goes to its column, except wide ones, which are
                // alone.
                let count = span.text.chars().count();
                let width = (count == span.columns.len()).then_some(cell.width);
                let at = area(index, &span.columns).origin;
                texts.push((at, shape(span.text.clone(), width, run, window)));
            }
        }
        let cursor = view.cursor.map(|cursor| {
            let columns = cursor.columns..cursor.columns + cursor.width;
            let row = &view.rows[cursor.row];
            let at = row
                .columns
                .iter()
                .position(|&column| column == columns.start);
            let letter = at.and_then(|at| row.text.chars().nth(at)).unwrap_or(' ');
            let run = plain_run(rgb(theme::EDITOR).into());
            let letter = shape(letter.to_string(), None, run, window);
            (area(cursor.row, &columns), cursor.shape, letter)
        });
        Self {
            origin,
            cell,
            fills,
            texts,
            cursor,
        }
    }

    fn paint(
        self,
        shows_cursor: bool,
        focused: bool,
        marked: Option<String>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let height = self.cell.height;
        // Fails only if a letter cannot be drawn.
        let write = |at, line: &ShapedLine, window: &mut Window, cx: &mut App| {
            let _ = line.paint(at, height, TextAlign::Left, None, window, cx);
        };
        for (bounds, color) in self.fills {
            window.paint_quad(fill(bounds, color));
        }
        for (at, line) in &self.texts {
            write(*at, line, window, cx);
        }
        let Some((bounds, shape_of, letter)) = self.cursor.filter(|_| shows_cursor) else {
            return;
        };
        let color = Hsla::from(rgb(theme::TEXT));
        if let Some(marked) = marked {
            let mut run = plain_run(color);
            run.underline = Some(UnderlineStyle {
                thickness: px(1.),
                color: Some(color),
                wavy: false,
            });
            let line = shape(marked, None, run, window);
            let mut back = bounds;
            back.size.width = line.width();
            window.paint_quad(fill(back, rgb(theme::EDITOR)));
            write(
                point(bounds.left().max(self.origin.x), bounds.top()),
                &line,
                window,
                cx,
            );
            return;
        }
        let mut bar = bounds;
        match shape_of {
            _ if !focused => {
                window.paint_quad(outline(bounds, color, BorderStyle::Solid));
                return;
            }
            Shape::Block => {
                window.paint_quad(fill(bounds, color));
                write(bounds.origin, &letter, window, cx);
                return;
            }
            Shape::Line => bar.size.width = px(2.),
            Shape::Underline => {
                bar.origin.y = bounds.bottom() - px(2.);
                bar.size.height = px(2.);
            }
        }
        window.paint_quad(fill(bar, color));
    }
}

impl Render for TerminalView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let full = self.drawn.borrow().as_ref().is_some_and(|d| d.view.full);
        let mut context = KeyContext::default();
        context.add("Terminal");
        if full {
            context.add("FullScreen");
        }
        let view = cx.weak_entity();
        let menu = move |menu: gpui_component::menu::PopupMenu,
                         _: &mut Window,
                         cx: &mut Context<gpui_component::menu::PopupMenu>| {
            let Some(entity) = view.upgrade() else {
                return menu;
            };
            let this = entity.read(cx);
            let selected = this.terminal.selected_text().is_some();
            let item = |name: &'static str, off: bool, act: fn(&mut Self, &mut Context<Self>)| {
                let entity = entity.clone();
                PopupMenuItem::new(name)
                    .disabled(off)
                    .on_click(move |_, _, cx| entity.update(cx, act))
            };
            menu.action_context(this.focus.clone())
                .item(item("Copy", !selected, |this, cx| this.copy(cx)))
                .item(item("Paste", !this.terminal.is_running(), Self::paste))
                .item(item("Select all", false, |this, cx| {
                    this.terminal.select_all();
                    cx.notify();
                }))
                .separator()
                .menu(Command::Find.name(), Box::new(Run(Command::Find)))
                .menu(
                    Command::SendOutput.name(),
                    Box::new(Run(Command::SendOutput)),
                )
        };
        let text = div()
            .id("terminal")
            .track_focus(&self.focus)
            .key_context(context)
            .on_action(
                cx.listener(|this, Run(command): &Run, window, cx| match command {
                    Command::Find => this.open_find(window, cx),
                    _ => cx.propagate(),
                }),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| this.key_down(event, cx)))
            .on_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, window, cx| {
                this.mouse_down(event, window, cx);
            }))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                // Otherwise it is followed everywhere.
                if !this.selecting && this.reported.is_none() {
                    this.mouse_moved(event, cx);
                }
            }))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                this.wheel(event, cx);
            }))
            .flex_1()
            .min_h_0()
            .w_full()
            .px(margin().x)
            .py(margin().y)
            .map(|text| match self.on_link {
                true => text.cursor_pointer(),
                false => text.cursor_text(),
            })
            .child(self.text(cx))
            .context_menu(menu);
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(theme::EDITOR))
            .children(self.find_bar(cx))
            .child(text)
            .scrollbar(
                &Bar(self.terminal.clone(), self.drawn.clone()),
                ScrollbarAxis::Vertical,
            )
    }
}

/// Typed text. The terminal has nothing that could be edited in place.
impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: 0..0,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let marked = self.marked.as_ref()?;
        Some(0..marked.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = None;
        self.terminal.deselect();
        self.terminal.type_text(text);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = (!text.is_empty()).then(|| text.to_owned());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let drawn = self.drawn.borrow();
        let drawn = drawn.as_ref()?;
        let cursor = drawn.view.cursor?;
        let (column, row) = (cursor.columns as f32, cursor.row as f32);
        let at = point(drawn.cell.width * column, drawn.cell.height * row);
        Some(Bounds::new(drawn.bounds.origin + at, drawn.cell))
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_found_across_rows() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("a.txt"), "").unwrap();
        let folders = [folder.path().to_owned()];
        let found = links(
            "see a.txt:2:5 or b.txt:1 (http://localhost:80/x).",
            &folders,
        );
        let address = Target::Address("http://localhost:80/x".into());
        assert_eq!(found[0].1, address);
        let file = Target::File(folder.path().join("a.txt"), 2, 5);
        assert_eq!(found[1], (4..13, file.clone()));

        let terminal = Terminal::new(palette());
        terminal.resize(verso_terminal::Size {
            columns: 8,
            rows: 4,
        });
        terminal.say("see a.txt:2:5", None);
        let found = Drawn::find_links(&terminal.view(), &folders, &mut HashMap::new());
        assert_eq!(found, [(0, 4..8, file.clone()), (1, 0..5, file)]);
    }
}
