//! Text that is being edited: the caret, the selection and undo.
//!
//! Positions are byte offsets. Lines end at `\n`, and unlike in Git the text
//! after the last `\n` is always a line, even if it is empty, because the
//! caret can be there.

use std::ops::Range;
use std::sync::Arc;
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

/// Older steps are forgotten.
const MAX_STEPS: usize = 10_000;

#[derive(Clone, Debug)]
pub struct Buffer {
    text: Arc<String>,
    /// The start of every line.
    starts: Vec<usize>,
    selection: Selection,
    /// The column to return to when moving through shorter lines.
    goal: Option<usize>,
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// Whether the next edit of the same kind may join the last step.
    joining: Option<Kind>,
    /// How many steps lead to the saved text, or `None` if none do.
    saved: Option<usize>,
    version: u64,
}

/// The selected text lies between the two. The caret is at the head.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    pub anchor: usize,
    pub head: usize,
}

impl Selection {
    pub fn range(self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    pub fn is_empty(self) -> bool {
        self.anchor == self.head
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Typing,
    Deleting,
}

#[derive(Clone, Debug)]
struct Step {
    at: usize,
    removed: String,
    inserted: String,
    before: Selection,
    after: Selection,
}

/// Which lines an edit replaced, to update what was derived from them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edited {
    pub start: usize,
    pub old: usize,
    pub new: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    Left,
    Right,
    Up(usize),
    Down(usize),
    WordLeft,
    WordRight,
    /// The first character that is not blank, or the very start if there.
    LineStart,
    LineEnd,
    Start,
    End,
}

impl Default for Buffer {
    fn default() -> Self {
        Self::new(String::new())
    }
}

fn line_starts(text: &str) -> impl Iterator<Item = usize> {
    text.bytes()
        .enumerate()
        .filter(|(_, byte)| *byte == b'\n')
        .map(|(at, _)| at + 1)
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl Buffer {
    pub fn new(text: impl Into<Arc<String>>) -> Self {
        let text = text.into();
        let starts = std::iter::once(0).chain(line_starts(&text)).collect();
        Self {
            text,
            starts,
            selection: Selection::default(),
            goal: None,
            undo: Vec::new(),
            redo: Vec::new(),
            joining: None,
            saved: Some(0),
            version: 0,
        }
    }

    pub fn text(&self) -> &Arc<String> {
        &self.text
    }

    /// Changes with every edit.
    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn is_saved(&self) -> bool {
        self.saved == Some(self.undo.len())
    }

    /// Notes that the text as it is now is on disk.
    pub fn mark_saved(&mut self) {
        self.saved = Some(self.undo.len());
        self.joining = None;
    }

    /// Notes that the text on disk is something this text never was.
    pub fn mark_unsaved(&mut self) {
        self.saved = None;
    }

    pub fn line_count(&self) -> usize {
        self.starts.len()
    }

    /// The bytes of a line, without its ending.
    pub fn line(&self, line: usize) -> Range<usize> {
        let start = self.starts[line];
        let Some(next) = self.starts.get(line + 1) else {
            return start..self.text.len();
        };
        let text = &self.text[start..next - 1];
        let text = text.strip_suffix('\r').unwrap_or(text);
        start..start + text.len()
    }

    pub fn line_at(&self, at: usize) -> usize {
        self.starts.partition_point(|&start| start <= at) - 1
    }

    pub fn selection(&self) -> Selection {
        self.selection
    }

    pub fn selected_text(&self) -> &str {
        &self.text[self.selection.range()]
    }

    /// Selects text. Positions outside it or within a character are moved.
    pub fn select(&mut self, anchor: usize, head: usize) {
        self.selection = Selection {
            anchor: self.floor(anchor),
            head: self.floor(head),
        };
        self.goal = None;
        self.joining = None;
    }

    pub fn select_all(&mut self) {
        self.select(0, self.text.len());
    }

    fn floor(&self, at: usize) -> usize {
        let at = self.text.floor_char_boundary(at);
        // The caret cannot stand inside a line ending.
        let inside = at > 0 && self.text.as_bytes()[at - 1] == b'\r';
        let inside = inside && self.text.as_bytes().get(at) == Some(&b'\n');
        at - usize::from(inside)
    }

    /// The word, or the run of similar characters, around a position.
    pub fn word_at(&self, at: usize) -> Range<usize> {
        let line = self.line(self.line_at(at));
        let text = &self.text[line.clone()];
        let at = at.min(line.end) - line.start;
        let class = |c: char| (is_word(c), c.is_whitespace());
        let next = text[at..].chars().next();
        let previous = text[..at].chars().next_back();
        // At the end of a word the word is meant, not what follows.
        let of = match (previous, next) {
            (Some(previous), Some(next)) if is_word(previous) && !is_word(next) => previous,
            (_, Some(next)) => next,
            (Some(previous), None) => previous,
            (None, None) => return line,
        };
        let same = |c: &char| class(*c) == class(of);
        let left: usize = text[..at]
            .chars()
            .rev()
            .take_while(same)
            .map(char::len_utf8)
            .sum();
        let right: usize = text[at..]
            .chars()
            .take_while(same)
            .map(char::len_utf8)
            .sum();
        line.start + at - left..line.start + at + right
    }

    /// A whole line including its ending.
    pub fn full_line(&self, line: usize) -> Range<usize> {
        let end = self.starts.get(line + 1);
        self.starts[line]..end.copied().unwrap_or(self.text.len())
    }

    /// Moves the caret, dragging the selection along if `extend` is set.
    pub fn move_caret(&mut self, motion: Motion, extend: bool) {
        let selected = self.selection.range();
        let head = match motion {
            // Without extending, the first key press ends the selection.
            Motion::Left if !extend && !selected.is_empty() => selected.start,
            Motion::Right if !extend && !selected.is_empty() => selected.end,
            _ => self.target(motion),
        };
        let vertical = matches!(motion, Motion::Up(_) | Motion::Down(_));
        let goal = vertical.then(|| self.goal.unwrap_or_else(|| self.column()));
        let anchor = if extend { self.selection.anchor } else { head };
        self.select(anchor, head);
        self.goal = goal;
    }

    /// The caret's distance from the start of its line in characters.
    fn column(&self) -> usize {
        let head = self.selection.head;
        let line = self.line(self.line_at(head));
        self.text[line.start..head].graphemes(true).count()
    }

    fn target(&self, motion: Motion) -> usize {
        let head = self.selection.head;
        let line = self.line_at(head);
        match motion {
            Motion::Left => self.boundary(head, false),
            Motion::Right => self.boundary(head, true),
            Motion::Up(by) if line == 0 && by > 0 => 0,
            Motion::Down(_) if line + 1 == self.line_count() => self.text.len(),
            Motion::Up(by) => self.at_goal(line.saturating_sub(by)),
            Motion::Down(by) => self.at_goal((line + by).min(self.line_count() - 1)),
            Motion::WordLeft => {
                let range = self.line(line);
                if head == range.start {
                    return self.boundary(head, false);
                }
                let before = self.text[range.start..head].trim_end();
                let at = range.start + before.len();
                match before.chars().next_back() {
                    None => range.start,
                    Some(last) => {
                        let class = is_word(last);
                        let run = before.chars().rev();
                        let run = run.take_while(|c| is_word(*c) == class && !c.is_whitespace());
                        at - run.map(char::len_utf8).sum::<usize>()
                    }
                }
            }
            Motion::WordRight => {
                let range = self.line(line);
                if head == range.end {
                    return self.boundary(head, true);
                }
                let after = &self.text[head..range.end];
                let blank = after.len() - after.trim_start().len();
                let Some(first) = after[blank..].chars().next() else {
                    return range.end;
                };
                let run = after[blank..].chars();
                let run = run.take_while(|c| is_word(*c) == is_word(first) && !c.is_whitespace());
                head + blank + run.map(char::len_utf8).sum::<usize>()
            }
            Motion::LineStart => {
                let range = self.line(line);
                let text = &self.text[range.clone()];
                let first = range.start + (text.len() - text.trim_start().len());
                if head == first { range.start } else { first }
            }
            Motion::LineEnd => self.line(line).end,
            Motion::Start => 0,
            Motion::End => self.text.len(),
        }
    }

    fn at_goal(&self, line: usize) -> usize {
        let goal = self.goal.unwrap_or_else(|| self.column());
        let range = self.line(line);
        let text = &self.text[range.clone()];
        let at = text.grapheme_indices(true).nth(goal);
        range.start + at.map_or(text.len(), |(at, _)| at)
    }

    /// The next position a caret can be at.
    fn boundary(&self, at: usize, forward: bool) -> usize {
        // Looking at one line is enough, and a line ending counts as one step.
        let line = self.line_at(at);
        let range = self.line(line);
        if forward && at >= range.end {
            return self.full_line(line).end;
        }
        if !forward && at == range.start {
            return line.checked_sub(1).map_or(0, |line| self.line(line).end);
        }
        let text = &self.text[range.clone()];
        let mut cursor = GraphemeCursor::new(at - range.start, text.len(), true);
        let next = if forward {
            cursor.next_boundary(text, 0)
        } else {
            cursor.prev_boundary(text, 0)
        };
        let end = if forward { text.len() } else { 0 };
        range.start + next.ok().flatten().unwrap_or(end)
    }

    /// Replaces text and puts the caret at `selection`.
    fn replace(
        &mut self,
        range: Range<usize>,
        new: String,
        selection: Selection,
        kind: Option<Kind>,
    ) -> Edited {
        let step = Step {
            at: range.start,
            removed: self.text[range.clone()].to_owned(),
            inserted: new,
            before: self.selection,
            after: selection,
        };
        let edited = self.apply(range, &step.inserted);
        self.redo.clear();
        if self.saved.is_some_and(|saved| saved > self.undo.len()) {
            // The way back to the saved text is gone.
            self.saved = None;
        }
        let joins = kind.is_some() && kind == self.joining;
        let last = self.undo.last_mut().filter(|_| joins);
        if !last.is_some_and(|last| last.join(&step)) {
            self.undo.push(step);
        }
        if self.undo.len() > MAX_STEPS {
            self.undo.remove(0);
            self.saved = self.saved.and_then(|saved| saved.checked_sub(1));
        }
        self.select(selection.anchor, selection.head);
        self.joining = kind;
        edited
    }

    fn apply(&mut self, range: Range<usize>, new: &str) -> Edited {
        let (first, last) = (self.line_at(range.start), self.line_at(range.end));
        Arc::make_mut(&mut self.text).replace_range(range.clone(), new);
        let added: Vec<_> = line_starts(new).map(|at| at + range.start).collect();
        let edited = Edited {
            start: first,
            old: last - first + 1,
            new: added.len() + 1,
        };
        for start in &mut self.starts[last + 1..] {
            *start = *start + new.len() - range.len();
        }
        self.starts.splice(first + 1..last + 1, added);
        self.version += 1;
        edited
    }

    /// Replaces the selection.
    pub fn insert(&mut self, text: &str) -> Edited {
        let range = self.selection.range();
        let end = range.start + text.len();
        let caret = Selection {
            anchor: end,
            head: end,
        };
        // Undo takes back typed text word by word.
        let after_blank = self.text[..range.start].ends_with(char::is_whitespace);
        let starts_word = after_blank && text.starts_with(|c: char| !c.is_whitespace());
        let long = text.chars().nth(1).is_some() || text.contains('\n');
        if starts_word || long || !range.is_empty() {
            self.joining = None;
        }
        let kind = (!long).then_some(Kind::Typing);
        self.replace(range, text.to_owned(), caret, kind)
    }

    /// Replaces part of the text and leaves the new text selected or, if
    /// `select` is not set, the caret after it.
    pub fn replace_range(&mut self, range: Range<usize>, text: &str, select: bool) -> Edited {
        let end = range.start + text.len();
        let anchor = if select { range.start } else { end };
        self.joining = None;
        self.replace(
            range,
            text.to_owned(),
            Selection { anchor, head: end },
            None,
        )
    }

    /// Replaces several ranges, which must be in order, as one step.
    pub fn replace_all(&mut self, ranges: &[Range<usize>], text: &str) -> Option<Edited> {
        let whole = ranges.first()?.start..ranges.last()?.end;
        let mut new = String::new();
        let mut at = whole.start;
        for range in ranges {
            new.push_str(&self.text[at..range.start]);
            new.push_str(text);
            at = range.end;
        }
        let end = whole.start + new.len();
        let caret = Selection {
            anchor: end,
            head: end,
        };
        self.joining = None;
        Some(self.replace(whole, new, caret, None))
    }

    /// Deletes the selection or, without one, what the caret would move over.
    pub fn delete(&mut self, motion: Motion) -> Option<Edited> {
        let mut range = self.selection.range();
        if range.is_empty() {
            let to = self.target(motion);
            range = range.start.min(to)..range.end.max(to);
        } else {
            self.joining = None;
        }
        if range.is_empty() {
            return None;
        }
        let caret = Selection {
            anchor: range.start,
            head: range.start,
        };
        Some(self.replace(range, String::new(), caret, Some(Kind::Deleting)))
    }

    /// Starts a line that is indented like the current one.
    pub fn new_line(&mut self) -> Edited {
        let caret = self.selection.range().start;
        let line = self.line(self.line_at(caret));
        let before = &self.text[line.start..caret];
        let indent = &before[..before.len() - before.trim_start().len()];
        let more = if before.trim_end().ends_with(['{', '(', '[']) {
            self.indent_unit()
        } else {
            ""
        };
        let text = format!("{}{indent}{more}", self.line_ending());
        self.insert(&text)
    }

    /// The line ending that the text already uses.
    pub fn line_ending(&self) -> &'static str {
        let first = self.starts.get(1);
        match first.map(|&next| self.text[..next].ends_with("\r\n")) {
            Some(true) => "\r\n",
            _ => "\n",
        }
    }

    /// What one level of indentation looks like in this text.
    fn indent_unit(&self) -> &'static str {
        let lines = self.text.lines().take(1000);
        let mut indents = lines.filter(|line| !line.trim().is_empty()).map(|line| {
            let spaces = line.len() - line.trim_start_matches(' ').len();
            (line.starts_with('\t'), spaces)
        });
        match indents.find(|(tab, spaces)| *tab || *spaces > 1) {
            Some((true, _)) => "\t",
            Some((_, 2)) => "  ",
            _ => "    ",
        }
    }

    /// Indents the selected lines, or inserts one level at the caret.
    pub fn indent(&mut self) -> Edited {
        let unit = self.indent_unit();
        let selected = self.selection.range();
        if self.line_at(selected.start) == self.line_at(selected.end) {
            return self.insert(unit);
        }
        self.change_lines(|line| match line.trim().is_empty() {
            true => line.to_owned(),
            false => format!("{unit}{line}"),
        })
    }

    pub fn outdent(&mut self) -> Edited {
        let width = self.indent_unit().len();
        self.change_lines(|line| {
            if let Some(rest) = line.strip_prefix('\t') {
                return rest.to_owned();
            }
            let spaces = line.len() - line.trim_start_matches(' ').len();
            line[spaces.min(width)..].to_owned()
        })
    }

    /// Rewrites the starts of the lines the selection touches.
    fn change_lines(&mut self, change: impl Fn(&str) -> String) -> Edited {
        let selected = self.selection.range();
        let first = self.line_at(selected.start);
        let mut last = self.line_at(selected.end);
        if last > first && self.starts[last] == selected.end {
            // The selection stops before this line has begun.
            last -= 1;
        }
        let range = self.starts[first]..self.full_line(last).end;
        let old = &self.text[range.clone()];
        let new: String = old.split_inclusive('\n').map(change).collect();
        // Both ends keep their distance from the end of their line.
        let first_end = self.full_line(first).end;
        let new_first = new.split_inclusive('\n').next().map_or(0, str::len);
        let start = (range.start + new_first)
            .saturating_sub(first_end - selected.start)
            .max(range.start);
        let end = (selected.end + new.len())
            .saturating_sub(old.len())
            .max(start);
        let selection = if self.selection.anchor <= self.selection.head {
            Selection {
                anchor: start,
                head: end,
            }
        } else {
            Selection {
                anchor: end,
                head: start,
            }
        };
        self.joining = None;
        self.replace(range, new, selection, None)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self) -> Option<Edited> {
        let step = self.undo.pop()?;
        let edited = self.apply(step.at..step.at + step.inserted.len(), &step.removed);
        self.select(step.before.anchor, step.before.head);
        self.redo.push(step);
        Some(edited)
    }

    pub fn redo(&mut self) -> Option<Edited> {
        let step = self.redo.pop()?;
        let edited = self.apply(step.at..step.at + step.removed.len(), &step.inserted);
        self.select(step.after.anchor, step.after.head);
        self.undo.push(step);
        Some(edited)
    }
}

impl Step {
    /// Takes in the step that follows, if the two are next to each other.
    fn join(&mut self, next: &Step) -> bool {
        if next.removed.is_empty() && next.at == self.at + self.inserted.len() {
            self.inserted.push_str(&next.inserted);
        } else if self.inserted.is_empty() && next.inserted.is_empty() && next.at == self.at {
            self.removed.push_str(&next.removed);
        } else if self.inserted.is_empty()
            && next.inserted.is_empty()
            && next.at + next.removed.len() == self.at
        {
            self.removed.insert_str(0, &next.removed);
            self.at = next.at;
        } else {
            return false;
        }
        self.after = next.after;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `|` is the caret, and `[` the other end of the selection.
    fn buffer(marked: &str) -> Buffer {
        let head = marked.find('|').unwrap();
        let anchor = marked.find('[').unwrap_or(head);
        let mut buffer = Buffer::new(marked.replace(['|', '['], ""));
        let head = head - usize::from(anchor < head);
        let anchor = anchor - usize::from(anchor > head);
        buffer.select(anchor, head);
        buffer
    }

    fn show(buffer: &Buffer) -> String {
        let mut text = buffer.text().to_string();
        let Selection { anchor, head } = buffer.selection();
        let mut marks = vec![(head, "|")];
        if anchor != head {
            marks.push((anchor, "["));
        }
        marks.sort();
        for (at, mark) in marks.into_iter().rev() {
            text.insert_str(at, mark);
        }
        text
    }

    #[test]
    fn the_caret_moves_by_what_a_reader_sees() {
        let moved = |marked: &str, motion, extend| {
            let mut buffer = buffer(marked);
            buffer.move_caret(motion, extend);
            show(&buffer)
        };
        assert_eq!(moved("a|\r\nb", Motion::Right, false), "a\r\n|b");
        assert_eq!(moved("a\r\n|b", Motion::Left, false), "a|\r\nb");
        assert_eq!(moved("|e\u{301}x", Motion::Right, false), "e\u{301}|x");
        assert_eq!(moved("a[bc|d", Motion::Left, false), "a|bcd");
        assert_eq!(moved("a[bc|d", Motion::Right, true), "a[bcd|");
        assert_eq!(moved("  ab|", Motion::LineStart, false), "  |ab");
        assert_eq!(moved("  |ab", Motion::LineStart, false), "|  ab");
        assert_eq!(moved("a_b += c|", Motion::WordLeft, false), "a_b += |c");
        assert_eq!(moved("a_b +=| c", Motion::WordLeft, false), "a_b |+= c");
        assert_eq!(moved("a_b| += c", Motion::WordRight, false), "a_b +=| c");
        assert_eq!(moved("ab|", Motion::Down(1), false), "ab|");
        assert_eq!(moved("a|b", Motion::Up(1), true), "|a[b");
    }

    #[test]
    fn moving_through_short_lines_keeps_the_column() {
        let mut buffer = buffer("lon|g\n\nlong");
        buffer.move_caret(Motion::Down(1), false);
        assert_eq!(show(&buffer), "long\n|\nlong");
        buffer.move_caret(Motion::Down(1), false);
        assert_eq!(show(&buffer), "long\n\nlon|g");
        buffer.move_caret(Motion::Up(9), false);
        assert_eq!(show(&buffer), "lon|g\n\nlong");
    }

    #[test]
    fn undo_takes_back_words_and_knows_the_saved_text() {
        let mut buffer = buffer("|");
        for c in ["a", "b", " ", "c", "d"] {
            buffer.insert(c);
        }
        buffer.mark_saved();
        buffer.insert("e");
        assert!(!buffer.is_saved());
        buffer.undo();
        assert!(buffer.is_saved());
        buffer.undo();
        assert_eq!(show(&buffer), "ab |");
        assert!(!buffer.is_saved());
        buffer.redo();
        assert_eq!(show(&buffer), "ab cd|");
        assert!(buffer.is_saved());
        buffer.undo();
        buffer.insert("x");
        buffer.undo();
        // The same number of steps, but no longer the way to the saved text.
        buffer.insert("y");
        assert!(!buffer.is_saved());

        buffer.select(0, 0);
        buffer.delete(Motion::Right);
        buffer.delete(Motion::Right);
        assert_eq!(show(&buffer), "| y");
        buffer.undo();
        assert_eq!(show(&buffer), "|ab y");
    }

    #[test]
    fn lines_are_indented_together() {
        let mut lines = buffer("fn\n  [a\r\n\n  b|\nc");
        lines.indent();
        assert_eq!(show(&lines), "fn\n    [a\r\n\n    b|\nc");
        lines.outdent();
        lines.outdent();
        assert_eq!(show(&lines), "fn\n[a\r\n\nb|\nc");
        let mut buffer = buffer("\tif {|}");
        buffer.new_line();
        assert_eq!(show(&buffer), "\tif {\n\t\t|}");
        // An indentation that is not there cannot be taken away.
        let mut buffer = self::buffer("|x");
        buffer.outdent();
        assert_eq!(show(&buffer), "|x");
    }

    #[test]
    fn words_and_several_replacements() {
        let mut buffer = buffer("a foo(foo)|");
        assert_eq!(buffer.word_at(3), 2..5);
        assert_eq!(buffer.word_at(5), 2..5);
        assert_eq!(buffer.word_at(1), 0..1);
        buffer.replace_all(&[2..5, 6..9], "quux").unwrap();
        assert_eq!(buffer.text().as_str(), "a quux(quux)");
        buffer.undo();
        assert_eq!(show(&buffer), "a foo(foo)|");
    }

    /// Compares every edit with doing the same to a plain string.
    #[test]
    fn random_edits_keep_lines_and_undo_correct() {
        let mut seed = 7u64;
        let mut random = |below: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            (seed >> 33) as usize % below
        };
        let pieces = ["x", "\n", "\r\n", "é", "ab\ncd\n", "", " {\n"];
        let mut buffer = Buffer::new("one\ntwo\r\n\nthree".to_owned());
        let mut history = vec![buffer.text().to_string()];
        for _ in 0..3000 {
            let lines = buffer.line_count();
            let length = buffer.text().len() + 1;
            buffer.select(random(length), random(length));
            let edited = match random(6) {
                0 => buffer.undo(),
                1 => buffer.redo(),
                2 => buffer.delete(Motion::WordLeft),
                3 => Some(buffer.indent()),
                4 => Some(buffer.new_line()),
                _ => Some(buffer.insert(pieces[random(pieces.len())])),
            };
            let text = buffer.text().to_string();
            assert_eq!(buffer.starts, Buffer::new(text.clone()).starts);
            if let Some(edited) = edited {
                assert_eq!(lines - edited.old + edited.new, buffer.line_count());
            }
            if text.len() > 2000 {
                buffer.select_all();
                buffer.delete(Motion::Left);
            }
            history.push(buffer.text().to_string());
        }
        while buffer.undo().is_some() {}
        assert_eq!(buffer.text().as_str(), history[0]);
    }
}
