//! What a terminal shows, and what of it is selected.

use crate::Size;
use crate::colors::{Palette, is_background};
use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::{Config, Osc52, TermMode};
use alacritty_terminal::vte::ansi::{Color, CursorShape, Processor, Rgb};
use regex::RegexBuilder;
use std::fmt::Write;
use std::ops::Range;
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Older lines are dropped. A line of 120 columns takes about 3 KB.
const HISTORY: usize = 10_000;

/// What a program left behind, such as reading the mouse, ends with it.
const TIDY: &[u8] = b"\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1004l\x1b[?1005l\
    \x1b[?1006l\x1b[?2004l\x1b[?1l\x1b>\x1b[?25h\x1b[?7h\x1b[4l\x1b[0 q";

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }

    fn screen_lines(&self) -> usize {
        self.rows.into()
    }

    fn columns(&self) -> usize {
        self.columns.into()
    }
}

/// Keeps what the terminal has to do until the output has been read.
#[derive(Clone, Default)]
struct Events(Arc<Mutex<Vec<Event>>>);

impl EventListener for Events {
    fn send_event(&self, event: Event) {
        crate::lock(&self.0).push(event);
    }
}

/// Everything that is visible.
#[derive(Clone, Debug)]
pub struct View {
    pub rows: Vec<Row>,
    pub columns: usize,
    pub cursor: Option<Cursor>,
    /// How many lines there are after the visible ones, and in all.
    pub offset: usize,
    pub lines: usize,
    /// Whether a program uses the whole screen, such as an editor.
    pub full: bool,
    /// Whether the program wants to know what the mouse does.
    pub mouse: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Row {
    /// One character for each column, except after a wide one, and without
    /// spaces at the end.
    pub text: String,
    /// The column of each character of the text.
    pub columns: Vec<usize>,
    pub spans: Vec<Span>,
    pub selected: Option<Range<usize>>,
    /// Whether the line goes on in the next row.
    pub wraps: bool,
}

/// A piece of a row that looks the same.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub columns: Range<usize>,
    /// Empty if there are only spaces.
    pub text: String,
    pub style: Style,
}

/// With colours as `0xrrggbb`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Style {
    pub color: u32,
    pub back: Option<u32>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub row: usize,
    pub columns: usize,
    pub width: usize,
    pub shape: Shape,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Block,
    Line,
    Underline,
}

/// Where the mouse is: a place on the screen, and which half of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spot {
    pub row: usize,
    pub column: usize,
    pub right: bool,
}

/// Which match to go to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The selected one if it still matches.
    Stay,
    Next,
    Previous,
}

/// A line as it was written, which can take several rows.
struct Whole {
    text: String,
    /// The place of each character, by the byte it starts at.
    places: Vec<(usize, Point)>,
}

pub struct Screen {
    term: Term<Events>,
    parser: Processor,
    events: Events,
    pub palette: Palette,
    pub title: Option<String>,
}

impl Screen {
    pub fn new(palette: Palette, size: Size) -> Self {
        let events = Events::default();
        let config = Config {
            scrolling_history: HISTORY,
            // Output must not change the clipboard.
            osc52: Osc52::Disabled,
            ..Config::default()
        };
        Self {
            term: Term::new(config, &size, events.clone()),
            parser: Processor::new(),
            events,
            palette,
            title: None,
        }
    }

    /// Takes in output. Returns what has to be answered.
    pub fn read(&mut self, bytes: &[u8]) -> Vec<Event> {
        self.parser.advance(&mut self.term, bytes);
        self.told()
    }

    fn told(&mut self) -> Vec<Event> {
        let events = std::mem::take(&mut *crate::lock(&self.events.0));
        for event in &events {
            match event {
                Event::Title(title) => {
                    let title = title.trim();
                    self.title = (!title.is_empty()).then(|| title.to_owned());
                }
                Event::ResetTitle => self.title = None,
                _ => {}
            }
        }
        events
    }

    /// Until when a program holds back what it draws, if it does.
    pub fn held_until(&self) -> Option<Instant> {
        self.parser.sync_timeout().sync_timeout()
    }

    /// Shows what was held back.
    pub fn let_go(&mut self) -> Vec<Event> {
        self.parser.stop_sync(&mut self.term);
        self.told()
    }

    /// Makes the terminal fit for the next program.
    pub fn tidy(&mut self) {
        self.let_go();
        self.read(b"\x1b[?1049l");
        self.read(TIDY);
        // Giving back the margins moves the cursor, which is put back. That
        // also brings back its colours, so they go last.
        self.read(b"\x1b7\x1b[r\x1b8\x1b[0m\x1b(B\x0f");
        if self.term.grid().cursor.point.column.0 > 0 {
            self.read(b"\r\n");
        }
    }

    pub fn mode(&self) -> TermMode {
        *self.term.mode()
    }

    pub fn color(&self, index: usize) -> Rgb {
        self.term.colors()[index].unwrap_or_else(|| self.palette.numbered(index))
    }

    /// Returns whether it had another size.
    pub fn resize(&mut self, size: Size) -> bool {
        let grid = self.term.grid();
        if (grid.columns(), grid.screen_lines()) == (size.columns(), size.screen_lines()) {
            return false;
        }
        self.term.resize(size);
        true
    }

    pub fn show_end(&mut self) {
        self.term.scroll_display(Scroll::Bottom);
    }

    pub fn scroll(&mut self, lines: i32) {
        self.term.scroll_display(Scroll::Delta(lines));
    }

    pub fn scroll_to(&mut self, offset: usize) {
        let now = self.term.grid().display_offset() as i32;
        self.scroll(offset.min(HISTORY) as i32 - now);
    }

    pub fn scroll_to_line(&mut self, text: &str) -> bool {
        // Tabs are not the same on the screen.
        let same = |line: &str| line.split_whitespace().eq(text.split_whitespace());
        let found = self.wholes().find(|line| same(&line.text));
        let Some((_, place)) = found.and_then(|line| line.places.first().copied()) else {
            return false;
        };
        // With one line before it.
        self.scroll_to((1 - place.line.0).max(0) as usize);
        true
    }

    /// Every line, the oldest one first.
    fn wholes(&self) -> impl Iterator<Item = Whole> {
        let grid = self.term.grid();
        let mut line = grid.topmost_line();
        let last = grid.bottommost_line();
        std::iter::from_fn(move || {
            if line > last {
                return None;
            }
            let mut whole = Whole {
                text: String::new(),
                places: Vec::new(),
            };
            loop {
                let row = &grid[line];
                for column in (0..grid.columns()).map(Column) {
                    let cell = &row[column];
                    if is_filler(cell) {
                        continue;
                    }
                    whole
                        .places
                        .push((whole.text.len(), Point::new(line, column)));
                    whole.text.push(letter(cell));
                    whole.text.extend(cell.zerowidth().into_iter().flatten());
                }
                let wraps = wraps(row[grid.last_column()].flags);
                line += 1usize;
                if !wraps || line > last {
                    break;
                }
            }
            whole.text.truncate(whole.text.trim_end().len());
            Some(whole)
        })
    }

    pub fn text(&self) -> Vec<String> {
        let mut lines: Vec<_> = self.wholes().map(|line| line.text).collect();
        let used = lines.iter().rposition(|line| !line.is_empty());
        lines.truncate(used.map_or(0, |last| last + 1));
        lines
    }

    /// The last lines as a terminal would be told to show them.
    pub fn with_colors(&self, most: usize) -> String {
        let grid = self.term.grid();
        let wholes: Vec<_> = self.wholes().collect();
        let used = wholes.iter().rposition(|line| !line.text.is_empty());
        let wholes = &wholes[..used.map_or(0, |last| last + 1)];
        let mut text = String::new();
        for whole in &wholes[wholes.len().saturating_sub(most)..] {
            let mut look = String::new();
            for (start, point) in &whole.places {
                // Without the spaces at the end.
                if *start >= whole.text.len() {
                    break;
                }
                let cell = &grid[*point];
                let now = look_of(cell);
                if now != look {
                    text.push_str("\x1b[0");
                    text.push_str(&now);
                    text.push('m');
                    look = now;
                }
                text.push(letter(cell));
                text.extend(cell.zerowidth().into_iter().flatten());
            }
            if !look.is_empty() {
                text.push_str("\x1b[0m");
            }
            text.push('\n');
        }
        text.truncate(text.trim_end_matches('\n').len());
        text
    }

    pub fn view(&self) -> View {
        let grid = self.term.grid();
        let offset = grid.display_offset();
        let selection = self.term.selection.as_ref();
        let selection = selection.and_then(|selection| selection.to_range(&self.term));
        let line = |row: usize| Line(row as i32 - offset as i32);
        let rows = (0..grid.screen_lines()).map(|index| {
            let mut row = self.row(line(index));
            row.selected = selection.and_then(|selected| {
                let line = line(index);
                if line < selected.start.line || line > selected.end.line {
                    return None;
                }
                let start = match line == selected.start.line {
                    true => selected.start.column.0,
                    false => 0,
                };
                let end = match line == selected.end.line {
                    true => selected.end.column.0 + 1,
                    false => grid.columns(),
                };
                Some(start..end)
            });
            row
        });
        View {
            rows: rows.collect(),
            columns: grid.columns(),
            cursor: self.cursor(),
            offset,
            lines: grid.total_lines(),
            full: self.mode().contains(TermMode::ALT_SCREEN),
            mouse: crate::keys::wants_mouse(self.mode()),
        }
    }

    fn cursor(&self) -> Option<Cursor> {
        let content = self.term.renderable_content();
        let shape = match content.cursor.shape {
            CursorShape::Hidden => return None,
            CursorShape::Beam => Shape::Line,
            CursorShape::Underline => Shape::Underline,
            _ => Shape::Block,
        };
        let point = content.cursor.point;
        let row = usize::try_from(point.line.0 + content.display_offset as i32).ok()?;
        let wide = self.term.grid()[point].flags.contains(Flags::WIDE_CHAR);
        (row < self.term.grid().screen_lines()).then_some(Cursor {
            row,
            columns: point.column.0,
            width: if wide { 2 } else { 1 },
            shape,
        })
    }

    fn style(&self, cell: &Cell) -> Style {
        let colors = self.term.colors();
        let mut color = self.palette.color(cell.fg, colors);
        let back = self.palette.color(cell.bg, colors);
        let mut shown = (!is_background(cell.bg)).then_some(back);
        if cell.flags.contains(Flags::DIM) {
            color = self.palette.faint(color);
        }
        if cell.flags.contains(Flags::INVERSE) {
            shown = Some(color);
            color = back;
        }
        if cell.flags.contains(Flags::HIDDEN) {
            color = shown.unwrap_or(back);
        }
        Style {
            color,
            back: shown,
            bold: cell.flags.contains(Flags::BOLD),
            italic: cell.flags.contains(Flags::ITALIC),
            underline: cell.flags.intersects(Flags::ALL_UNDERLINES),
            strike: cell.flags.contains(Flags::STRIKEOUT),
        }
    }

    fn row(&self, line: Line) -> Row {
        let grid = self.term.grid();
        let mut row = Row {
            wraps: wraps(grid[line][grid.last_column()].flags),
            ..Row::default()
        };
        // Whether the next character can join the last span. Those that take
        // more or less room than one column stay alone, so that nothing after
        // them is moved.
        let mut open = false;
        for column in 0..grid.columns() {
            let cell = &grid[line][Column(column)];
            if is_filler(cell) {
                continue;
            }
            let wide = cell.flags.contains(Flags::WIDE_CHAR);
            let alone = wide || cell.zerowidth().is_some();
            let letter = letter(cell);
            row.text.push(letter);
            row.columns.push(column);
            let style = self.style(cell);
            let end = column + if wide { 2 } else { 1 };
            let last = row.spans.last_mut();
            match last.filter(|last| open && !alone && last.style == style) {
                Some(span) => {
                    span.text.push(letter);
                    span.columns.end = end;
                }
                None => {
                    let mut text = String::from(letter);
                    text.extend(cell.zerowidth().into_iter().flatten());
                    row.spans.push(Span {
                        columns: column..end,
                        text,
                        style,
                    });
                }
            }
            open = !alone;
        }
        row.text.truncate(row.text.trim_end().len());
        row.columns.truncate(row.text.chars().count());
        for span in &mut row.spans {
            if span.text.chars().all(|letter| letter == ' ') {
                span.text.clear();
            }
        }
        row.spans.retain(|span| {
            let Style {
                back,
                underline,
                strike,
                ..
            } = span.style;
            !span.text.is_empty() || back.is_some() || underline || strike
        });
        row
    }

    fn point(&self, spot: Spot) -> (Point, Side) {
        let grid = self.term.grid();
        let row = spot.row.min(grid.screen_lines() - 1) as i32;
        let line = Line(row - grid.display_offset() as i32);
        let column = Column(spot.column.min(grid.columns() - 1));
        let right = spot.right || spot.column >= grid.columns();
        let side = if right { Side::Right } else { Side::Left };
        (Point::new(line, column), side)
    }

    pub fn select(&mut self, spot: Spot, clicks: usize) {
        let (point, side) = self.point(spot);
        let kind = match clicks {
            0 | 1 => SelectionType::Simple,
            2 => SelectionType::Semantic,
            _ => SelectionType::Lines,
        };
        self.term.selection = Some(Selection::new(kind, point, side));
    }

    pub fn extend_selection(&mut self, spot: Spot) {
        let (point, side) = self.point(spot);
        match &mut self.term.selection {
            Some(selection) => selection.update(point, side),
            None => self.select(spot, 1),
        }
    }

    pub fn select_all(&mut self) {
        let grid = self.term.grid();
        let start = Point::new(grid.topmost_line(), Column(0));
        let end = Point::new(grid.bottommost_line(), grid.last_column());
        self.select_between(start, end);
    }

    fn select_between(&mut self, start: Point, end: Point) {
        let mut selection = Selection::new(SelectionType::Simple, start, Side::Left);
        selection.update(end, Side::Right);
        self.term.selection = Some(selection);
    }

    pub fn deselect(&mut self) {
        self.term.selection = None;
    }

    pub fn selected_text(&self) -> Option<String> {
        let text = self.term.selection_to_string()?;
        let text = text.trim_end_matches('\n');
        (!text.is_empty()).then(|| text.to_owned())
    }

    pub fn find(&mut self, query: &str, match_case: bool, step: Step) -> Option<(usize, usize)> {
        let mut pattern = RegexBuilder::new(&regex::escape(query));
        let pattern = pattern.case_insensitive(!match_case).build().ok()?;
        if query.is_empty() {
            return None;
        }
        let mut found = Vec::new();
        for line in self.wholes() {
            let place = |byte: usize| {
                let next = line.places.partition_point(|(start, _)| *start <= byte);
                line.places[next - 1].1
            };
            let matches = pattern.find_iter(&line.text);
            found.extend(matches.map(|m| (place(m.start()), place(m.end() - 1))));
        }
        if found.is_empty() {
            self.deselect();
            return None;
        }
        let selection = self.term.selection.as_ref();
        let selected = selection.and_then(|selection| selection.to_range(&self.term));
        let index = match selected.map(|selected| selected.start) {
            // The end is where the reader is.
            None => found.len() - 1,
            Some(at) => match step {
                Step::Stay => found.iter().position(|(start, _)| *start >= at),
                Step::Next => found.iter().position(|(start, _)| *start > at),
                Step::Previous => {
                    let before = found.iter().rposition(|(start, _)| *start < at);
                    before.or(Some(found.len() - 1))
                }
            }
            .unwrap_or(0),
        };
        let (start, end) = found[index];
        self.select_between(start, end);
        self.term.scroll_to_point(start);
        Some((index + 1, found.len()))
    }
}

/// Whether a cell only stands for a part of a wide character.
/// The numbers that stand for how a cell looks, each after a semicolon.
fn look_of(cell: &Cell) -> String {
    let mut look = String::new();
    let mut add = |part: std::fmt::Arguments| {
        // Writing to a string cannot fail.
        let _ = look.write_fmt(part);
    };
    for (flag, number) in [
        (Flags::BOLD, 1),
        (Flags::DIM, 2),
        (Flags::ITALIC, 3),
        (Flags::UNDERLINE, 4),
        (Flags::INVERSE, 7),
        (Flags::HIDDEN, 8),
        (Flags::STRIKEOUT, 9),
    ] {
        if cell.flags.contains(flag) {
            add(format_args!(";{number}"));
        }
    }
    for (color, base) in [(cell.fg, 38), (cell.bg, 48)] {
        match color {
            Color::Spec(Rgb { r, g, b }) => add(format_args!(";{base};2;{r};{g};{b}")),
            Color::Indexed(index) => add(format_args!(";{base};5;{index}")),
            // The others are what is used anyway.
            Color::Named(name) if (name as usize) < 16 => {
                add(format_args!(";{base};5;{}", name as usize));
            }
            Color::Named(_) => {}
        }
    }
    look
}

fn is_filler(cell: &Cell) -> bool {
    let flags = Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
    cell.flags.intersects(flags)
}

fn wraps(last: Flags) -> bool {
    last.contains(Flags::WRAPLINE)
}

/// A tab is followed by empty cells, so it is only as wide as a space.
fn letter(cell: &Cell) -> char {
    if cell.c.is_control() { ' ' } else { cell.c }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(columns: u16, rows: u16, text: &str) -> Screen {
        let palette = Palette {
            text: 0xeeeeee,
            background: 0x111111,
            basic: std::array::from_fn(|index| index as u32),
        };
        let mut screen = Screen::new(palette, Size { columns, rows });
        screen.read(text.as_bytes());
        screen
    }

    #[test]
    fn rows_are_split_by_looks() {
        let screen = screen(12, 2, "ab\x1b[1;31mcd\x1b[0m \u{4e2d}x\r\n\x1b[7m  ");
        let view = screen.view();
        let row = &view.rows[0];
        assert_eq!(row.text, "abcd \u{4e2d}x");
        assert_eq!(row.columns, [0, 1, 2, 3, 4, 5, 7]);
        let spans: Vec<_> = row
            .spans
            .iter()
            .map(|s| (&*s.text, s.columns.clone()))
            .collect();
        assert_eq!(spans[..3], [("ab", 0..2), ("cd", 2..4), ("\u{4e2d}", 5..7)]);
        assert!(spans[3].0.starts_with('x') && spans[3].1.start == 7);
        assert!(row.spans[1].style.bold && row.spans[1].style.color == 1);
        // Only the colour behind them is there to see.
        let empty = &view.rows[1].spans[0];
        assert_eq!((&*empty.text, empty.style.back), ("", Some(0xeeeeee)));
        let cursor = view.cursor.unwrap();
        assert_eq!((cursor.row, cursor.columns), (1, 2));
    }

    #[test]
    fn long_lines_stay_whole() {
        let mut screen = screen(4, 3, "one\r\nabcdefgh\r\n\r\nlast");
        assert_eq!(screen.text(), ["one", "abcdefgh", "", "last"]);
        // The first match from the end, then around.
        assert_eq!(screen.find("CDEF", false, Step::Stay), Some((1, 1)));
        assert_eq!(screen.selected_text().as_deref(), Some("cdef"));
        assert_eq!(screen.find("CDEF", true, Step::Stay), None);
        assert_eq!(screen.find("a", false, Step::Stay), Some((2, 2)));
        assert_eq!(screen.find("a", false, Step::Next), Some((1, 2)));
        assert_eq!(screen.find("a", false, Step::Previous), Some((2, 2)));
        assert!(screen.scroll_to_line("abcdefgh"));
        assert_eq!(screen.view().rows[1].text, "abcd");
        assert!(!screen.scroll_to_line("missing"));
        screen.select_all();
        assert_eq!(
            screen.selected_text().as_deref(),
            Some("one\nabcdefgh\n\nlast")
        );
        screen.resize(Size {
            columns: 10,
            rows: 3,
        });
        assert_eq!(screen.text(), ["one", "abcdefgh", "", "last"]);
    }

    #[test]
    fn text_is_selected_by_the_mouse() {
        let mut screen = screen(20, 2, "let name = 1;\r\nx");
        let spot = |column, right| Spot {
            row: 0,
            column,
            right,
        };
        screen.select(spot(4, false), 1);
        assert_eq!(screen.selected_text(), None);
        screen.extend_selection(spot(5, true));
        assert_eq!(screen.selected_text().as_deref(), Some("na"));
        assert_eq!(screen.view().rows[0].selected, Some(4..6));
        screen.select(spot(5, false), 2);
        assert_eq!(screen.selected_text().as_deref(), Some("name"));
        screen.select(spot(5, false), 3);
        assert_eq!(screen.selected_text().as_deref(), Some("let name = 1;"));
    }

    #[test]
    fn nothing_is_left_of_a_program() {
        let mut screen = screen(
            20,
            4,
            "$ edit\r\n\x1b[?1049h\x1b[?1003h\x1b[?25l\x1b[31mhuge",
        );
        assert!(screen.view().full && screen.view().mouse && screen.view().cursor.is_none());
        screen.tidy();
        let view = screen.view();
        assert!(!view.full && !view.mouse);
        assert_eq!(view.rows[0].text, "$ edit");
        assert_eq!(view.cursor.unwrap().row, 1);
        screen.read(b"half");
        screen.tidy();
        screen.read(b"next");
        assert_eq!(screen.text(), ["$ edit", "half", "next"]);
        assert_eq!(screen.view().rows[2].spans[0].style.color, 0xeeeeee);
    }
}
