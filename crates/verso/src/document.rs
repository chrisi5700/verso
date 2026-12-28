//! A changed file, prepared for drawing. Preparing one reads and parses both
//! versions, so it runs on a background thread.

use crate::project::ChangedFile;
use crate::reviewed::Fingerprint;
use gpui::{HighlightStyle, SharedString};
use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
use verso_core::{LineIndex, RepoPath};
use verso_edit::{Buffer, Edited};
use verso_git::{ChangeKind, Content, FileVersion, Repository};
use verso_review::{Block, BlockKind, Side, compare, inline_changes, note_edit};
use verso_syntax::{Language, Runnable, Syntax};

use crate::theme;

/// Larger files are not shown, because preparing them takes too long.
const MAX_BYTES: usize = 16 << 20;
pub(crate) const BINARY: &str = "This is a binary file.";
const TAB: &str = "    ";
/// Longer lines are drawn in pieces of this many characters. Generated files
/// can have megabytes on one line, which would take seconds to draw whole.
const PIECE: usize = 256;
/// Longer than any list is wide.
const MAX_SUMMARY: usize = 200;

pub struct Document {
    pub before: Text,
    pub after: Text,
    pub blocks: Vec<Block>,
    pub changes: Vec<Change>,
    /// What can be run in the new version.
    pub runnables: Vec<Runnable>,
    /// Whether the new version is an ordinary text file in the working tree.
    pub editable: bool,
    /// The edits since breakpoints were last moved along.
    pub moved: Vec<Edited>,
    language: Option<Language>,
    /// Whether the syntax of the old version is known.
    parsed: bool,
    path: RepoPath,
}

/// One entry in the list of changes. There is one for every block.
pub struct Change {
    /// The function containing the change.
    pub function: Option<SharedString>,
    /// The first changed line that is not blank.
    pub summary: SharedString,
    /// Identifies the change by its content, once it is known.
    pub fingerprint: Option<Fingerprint>,
}

/// One version of the file.
#[derive(Default)]
pub struct Text {
    pub buffer: Buffer,
    /// One for every line of the buffer.
    pub lines: Vec<Line>,
    /// Whether the file exists in this version.
    pub exists: bool,
    syntax: Arc<Syntax>,
}

/// What preparing the current text again needs, and which edit it is for.
pub struct Input {
    before: Source,
    after: Arc<String>,
    language: Option<Language>,
    version: u64,
    parsed: bool,
    path: RepoPath,
}

/// The parts of a document that follow from its two texts.
pub struct Derived {
    before: Vec<Line>,
    after: Vec<Line>,
    /// What the lines of the old version were made from.
    before_source: (Arc<String>, Arc<Syntax>),
    blocks: Vec<Block>,
    changes: Vec<Change>,
    runnables: Vec<Runnable>,
    version: u64,
}

type Styles = Vec<(Range<usize>, HighlightStyle)>;

pub struct Line {
    text: SharedString,
    styles: Styles,
    /// Where each piece of a long line starts, as a byte and a column. Empty
    /// for other lines.
    pieces: Vec<(usize, usize)>,
    /// The width of the line.
    pub columns: usize,
}

/// The part of a line that is on screen.
pub struct Visible {
    pub text: SharedString,
    pub styles: Styles,
    /// The columns the text covers. It may reach beyond those asked for.
    pub columns: Range<usize>,
    /// Where in the line it starts.
    pub start: usize,
}

impl Document {
    pub fn path(&self) -> &RepoPath {
        &self.path
    }

    /// Identifies every change in a file, for telling how much is reviewed.
    pub fn fingerprints(repository: &Repository, file: &ChangedFile) -> Vec<Fingerprint> {
        let document = Self::load(repository, file);
        let changes = document.map_or(Vec::new(), |document| document.changes);
        changes.iter().filter_map(|c| c.fingerprint).collect()
    }

    /// Fails with a message for the reader.
    pub fn load(repository: &Repository, file: &ChangedFile) -> Result<Self, String> {
        if file.binary {
            return Err(BINARY.into());
        }
        let (after, valid) = if file.outside {
            let path = file.path.to_path().ok_or("This path is not valid.")?;
            let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
            (Source::from_bytes(bytes, file.after.as_ref())?.0, false)
        } else {
            Source::read(repository, file.after.as_ref())?
        };
        let unchanged = file.kind == ChangeKind::Modified && file.before.is_none();
        let before = if unchanged {
            after.clone()
        } else {
            Source::read(repository, file.before.as_ref())?.0
        };
        let blocks = file.blocks(after.index.line_count());
        let text = |source: &Source, version: Option<&FileVersion>| Text {
            buffer: Buffer::new(source.text.clone()),
            lines: Vec::new(),
            exists: version.is_some(),
            syntax: source.syntax.clone(),
        };
        let mut document = Self {
            before: text(
                &before,
                if unchanged {
                    file.after.as_ref()
                } else {
                    file.before.as_ref()
                },
            ),
            after: text(&after, file.after.as_ref()),
            blocks: Vec::new(),
            changes: Vec::new(),
            runnables: Vec::new(),
            editable: valid && file.after.as_ref().is_some_and(is_plain_file),
            moved: Vec::new(),
            language: language(file.after.as_ref()),
            parsed: true,
            path: file.path.clone(),
        };
        let derived = Derived::new(&before, &after, blocks, 0, &file.path)
            .ok_or("This file changed while it was being read.")?;
        document.accept(derived);
        Ok(document)
    }

    pub fn side(&self, side: Side) -> &Text {
        match side {
            Side::Before => &self.before,
            Side::After => &self.after,
        }
    }

    pub fn side_mut(&mut self, side: Side) -> &mut Text {
        match side {
            Side::Before => &mut self.before,
            Side::After => &mut self.after,
        }
    }

    /// The lines of the function around a line of the new version, as far as
    /// it was known when the text was last prepared.
    pub fn function_around(&self, line: usize) -> Option<Range<usize>> {
        let buffer = &self.after.buffer;
        let function = self.after.syntax.function_at(buffer.line(line).end)?;
        let end = function.bytes.end.min(buffer.text().len());
        Some(buffer.line_at(function.bytes.start.min(end))..buffer.line_at(end) + 1)
    }

    pub fn input(&self) -> Input {
        Input {
            before: Source {
                index: LineIndex::new(self.before.buffer.text().as_bytes()),
                syntax: self.before.syntax.clone(),
                text: self.before.buffer.text().clone(),
            },
            after: self.after.buffer.text().clone(),
            language: self.language,
            version: self.after.buffer.version(),
            parsed: self.parsed,
            path: self.path.clone(),
        }
    }

    /// Takes in newly prepared lines and changes, unless the text was edited
    /// in the meantime.
    pub fn accept(&mut self, derived: Derived) -> bool {
        if derived.version != self.after.buffer.version()
            || !Arc::ptr_eq(&derived.before_source.0, self.before.buffer.text())
        {
            return false;
        }
        self.before.lines = derived.before;
        self.before.syntax = derived.before_source.1;
        self.parsed = true;
        self.after.lines = derived.after;
        self.blocks = derived.blocks;
        self.changes = derived.changes;
        self.runnables = derived.runnables;
        true
    }

    /// Replaces what the text is compared with. The lines are prepared later.
    pub fn compare_with(&mut self, text: Arc<String>) {
        if text == *self.before.buffer.text() {
            return;
        }
        self.before.syntax = Arc::default();
        self.parsed = false;
        self.before.buffer = Buffer::new(text.clone());
        self.before.exists = true;
        let plain = |line| Line::new(line, Vec::new());
        self.before.lines = split_lines(&text).map(plain).collect();
        self.blocks.clear();
        self.changes.clear();
    }

    /// Brings lines and changes roughly up to date after an edit, until they
    /// have been prepared properly. Returns the change that covers the edit
    /// and how many it replaced.
    pub fn edited(&mut self, edited: Edited) -> (usize, usize) {
        let Edited { start, old, new } = edited;
        self.moved.push(edited);
        let buffer = &self.after.buffer;
        let first_old = &self.after.lines[start];
        let last_old = &self.after.lines[start + old - 1];
        let lines: Vec<_> = (0..new)
            .map(|index| {
                let first = (index == 0).then_some(first_old);
                let last = (index + 1 == new).then_some(last_old);
                let same = old == 1;
                Line::restyled(
                    &buffer.text()[buffer.line(start + index)],
                    first,
                    last,
                    same,
                )
            })
            .collect();
        self.after.lines.splice(start..start + old, lines);
        for runnable in &mut self.runnables {
            if runnable.line >= start + old {
                runnable.line = runnable.line + new - old;
            }
        }

        let (index, replaced) = note_edit(&mut self.blocks, start, old, new);
        let lines = self.before.lines.len();
        let before = &mut self.blocks[index].before;
        before.start = before.start.min(lines);
        before.len = before.len.min(lines - before.start);
        let nearby = self.changes.get(index).or(self.changes.last());
        let change = Change {
            function: nearby.and_then(|change| change.function.clone()),
            summary: self.after.lines[start].summary(),
            fingerprint: None,
        };
        self.changes.splice(index..index + replaced, [change]);
        (index, replaced)
    }
}

impl Input {
    /// Runs on a background thread.
    pub fn derive(mut self) -> Derived {
        if !self.parsed {
            self.before = Source::new(self.before.text, self.language);
        }
        let after = Source::new(self.after, self.language);
        let blocks = compare(&self.before.text, &after.text);
        Derived::new(&self.before, &after, blocks, self.version, &self.path)
            .expect("the blocks come from these texts")
    }
}

impl Derived {
    /// `None` if the blocks do not fit the texts.
    fn new(
        before: &Source,
        after: &Source,
        blocks: Vec<Block>,
        version: u64,
        path: &RepoPath,
    ) -> Option<Self> {
        let mut changed_before = Vec::new();
        let mut changed_after = Vec::new();
        for block in &blocks {
            let old = before.index.bytes(block.before)?;
            let new = after.index.bytes(block.after)?;
            if block.kind() != BlockKind::Edited {
                continue;
            }
            let inline = inline_changes(&before.text[old.clone()], &after.text[new.clone()]);
            if let Some(inline) = inline {
                let shift = |by: usize| move |r: Range<usize>| r.start + by..r.end + by;
                changed_before.extend(inline.before.into_iter().map(shift(old.start)));
                changed_after.extend(inline.after.into_iter().map(shift(new.start)));
            }
        }
        let mut seen = HashMap::new();
        let mut changes = Vec::with_capacity(blocks.len());
        for block in &blocks {
            let (source, side) = match block.kind() {
                BlockKind::Removed => (before, Side::Before),
                _ => (after, Side::After),
            };
            let (mut change, function) = source.change(block, side);
            let old = &before.text[before.index.bytes(block.before)?];
            let new = &after.text[after.index.bytes(block.after)?];
            // On Windows the file on disk often has other line endings than
            // the same text in a commit.
            let texts = [function, old, new].map(|text| match text.contains('\r') {
                true => Cow::Owned(text.replace("\r\n", "\n")),
                false => Cow::Borrowed(text),
            });
            let [function, old, new] = &texts;
            let parts = [
                path.as_bytes(),
                function.as_bytes(),
                old.as_bytes(),
                new.as_bytes(),
            ];
            // The same change made twice is two changes.
            let count: &mut u64 = seen.entry(Fingerprint::new(parts)).or_default();
            let number = count.to_le_bytes();
            *count += 1;
            change.fingerprint = Some(Fingerprint::new(parts.into_iter().chain([&number[..]])));
            changes.push(change);
        }
        Some(Self {
            before: before.style(&changed_before, theme::CHANGED_OLD_TEXT),
            after: after.style(&changed_after, theme::CHANGED_TEXT),
            before_source: (before.text.clone(), before.syntax.clone()),
            blocks,
            changes,
            runnables: after.syntax.runnables.clone(),
            version,
        })
    }
}

impl Text {
    /// The lines worth showing. An old version has no use for the empty line
    /// after the last line ending.
    pub fn shown(&self, side: Side) -> usize {
        let count = self.lines.len();
        let empty = self.lines.last().is_none_or(|line| line.text.is_empty());
        match side {
            _ if !self.exists => 0,
            Side::Before if empty => count - 1,
            _ => count,
        }
    }
}

/// Symbolic links and submodules are not edited as text.
fn is_plain_file(version: &FileVersion) -> bool {
    matches!(version.mode, 0o100644 | 0o100755)
        && matches!(version.content, Content::WorkTree { .. })
}

fn language(version: Option<&FileVersion>) -> Option<Language> {
    Language::for_path(&version?.path.to_path()?)
}

/// The lines of a text as the buffer divides it, without their endings.
fn split_lines(text: &str) -> impl Iterator<Item = &str> {
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
}

#[derive(Clone)]
struct Source {
    text: Arc<String>,
    index: LineIndex,
    syntax: Arc<Syntax>,
}

impl Source {
    fn new(text: Arc<String>, language: Option<Language>) -> Self {
        Self {
            index: LineIndex::new(text.as_bytes()),
            syntax: Arc::new(language.map(|l| l.parse(&text)).unwrap_or_default()),
            text,
        }
    }

    /// Reads a version, and says whether it was valid text.
    fn read(
        repository: &Repository,
        version: Option<&FileVersion>,
    ) -> Result<(Self, bool), String> {
        let bytes = match version {
            Some(version) => repository.read(version).map_err(|e| e.to_string())?,
            None => Vec::new(),
        };
        Self::from_bytes(bytes, version)
    }

    fn from_bytes(bytes: Vec<u8>, version: Option<&FileVersion>) -> Result<(Self, bool), String> {
        if bytes.len() > MAX_BYTES {
            return Err("This file is too large to show.".into());
        }
        // Git also takes a NUL byte near the start as the sign of a binary file.
        if bytes.iter().take(8000).any(|&b| b == 0) {
            return Err(BINARY.into());
        }
        // Replacing invalid characters never adds or removes a line.
        let (text, valid) = match String::from_utf8(bytes) {
            Ok(text) => (text, true),
            Err(error) => {
                let text = String::from_utf8_lossy(error.as_bytes()).into_owned();
                (text, false)
            }
        };
        Ok((Self::new(Arc::new(text), language(version)), valid))
    }

    /// Describes a change, and returns the text of the function around it.
    fn change(&self, block: &Block, side: Side) -> (Change, &str) {
        let bytes = self.index.bytes(block.side(side)).unwrap_or(0..0);
        let text = &self.text[bytes.clone()];
        let summary = text.lines().map(str::trim).find(|line| !line.is_empty());
        let indent = text.len() - text.trim_start().len();
        let function = self.syntax.function_at(bytes.start + indent);
        let change = Change {
            function: function.map(|function| function.name.clone().into()),
            summary: match summary {
                Some(line) => line.chars().take(MAX_SUMMARY).collect::<String>().into(),
                None => "Blank lines".into(),
            },
            fingerprint: None,
        };
        let around = function.map_or("", |function| &self.text[function.bytes.clone()]);
        (change, around)
    }

    /// Splits the text into styled lines, marking the `changed` ranges.
    fn style(&self, changed: &[Range<usize>], background: theme::Color) -> Vec<Line> {
        let mut tokens = self.syntax.tokens.as_slice();
        let mut changed = changed;
        let mut start = 0;
        let mut lines = Vec::with_capacity(self.index.line_count() + 1);
        for full in self.text.split('\n') {
            let text = full.strip_suffix('\r').unwrap_or(full);
            let end = start + text.len();
            // Skip what ended on an earlier line.
            tokens = &tokens[tokens.partition_point(|(range, _)| range.end <= start)..];
            changed = &changed[changed.partition_point(|range| range.end <= start)..];
            let on_line = |range: &Range<usize>| {
                let clipped = range.start.max(start)..range.end.min(end);
                (clipped.start < clipped.end).then(|| clipped.start - start..clipped.end - start)
            };
            let tokens = tokens
                .iter()
                .take_while(|(range, _)| range.start < end)
                .filter_map(|(range, token)| Some((on_line(range)?, *token)));
            let colours = tokens.map(|(range, token)| {
                let style = HighlightStyle {
                    color: Some(theme::token(token).into()),
                    ..HighlightStyle::default()
                };
                (range, style)
            });
            let marks = changed
                .iter()
                .take_while(|range| range.start < end)
                .filter_map(on_line)
                .map(|range| {
                    let style = HighlightStyle {
                        background_color: Some(theme::rgb(background).into()),
                        ..HighlightStyle::default()
                    };
                    (range, style)
                });
            let styles = gpui::combine_highlights(colours, marks).collect();
            lines.push(Line::new(text, styles));
            start += full.len() + 1;
        }
        lines
    }
}

impl Line {
    /// Replaces tabs with spaces, moving the styles to match.
    fn new(text: &str, mut styles: Styles) -> Self {
        if !text.contains('\t') {
            return Self::without_tabs(text.to_owned(), styles);
        }
        let moved = |at: usize| {
            let tabs = text.as_bytes()[..at].iter().filter(|&&b| b == b'\t');
            at + tabs.count() * (TAB.len() - 1)
        };
        for (range, _) in &mut styles {
            *range = moved(range.start)..moved(range.end);
        }
        Self::without_tabs(text.replace('\t', TAB), styles)
    }

    /// A line that replaces others, with the styles of the text that it still
    /// shares with the start of `first` and the end of `last`. `same` means
    /// that the two are one line.
    fn restyled(text: &str, first: Option<&Self>, last: Option<&Self>, same: bool) -> Self {
        let text = text.replace('\t', TAB);
        let shared = |a: &mut dyn Iterator<Item = char>, b: &mut dyn Iterator<Item = char>| {
            let pairs = a.zip(b).take_while(|(a, b)| a == b);
            pairs.map(|(c, _)| c.len_utf8()).sum::<usize>()
        };
        let mut styles: Styles = Vec::new();
        let mut prefix = 0;
        let mut straddles = false;
        if let Some(first) = first {
            prefix = shared(&mut text.chars(), &mut first.text.chars());
            for (range, style) in &first.styles {
                if range.start < prefix {
                    straddles = range.end > prefix;
                    styles.push((range.start..range.end.min(prefix), *style));
                }
            }
        }
        if let Some(last) = last {
            let suffix = shared(&mut text.chars().rev(), &mut last.text.chars().rev());
            let taken = if same { prefix } else { 0 };
            let suffix = suffix.min(text.len() - prefix).min(last.text.len() - taken);
            let (from, to) = (last.text.len() - suffix, text.len() - suffix);
            for (range, style) in &last.styles {
                if range.end <= from {
                    continue;
                }
                let end = range.end - from + to;
                match styles.last_mut() {
                    // Typing in the middle of a comment stays in the comment.
                    Some((joined, _)) if same && straddles && range.start < prefix => {
                        joined.end = end;
                    }
                    _ => styles.push((range.start.max(from) - from + to..end, *style)),
                }
            }
        }
        Self::without_tabs(text, styles)
    }

    fn summary(&self) -> SharedString {
        match self.text.trim() {
            "" => "Blank lines".into(),
            text => text.chars().take(MAX_SUMMARY).collect::<String>().into(),
        }
    }

    /// Where a byte of the original line is in the text as drawn.
    pub fn drawn(original: &str, at: usize) -> usize {
        let tabs = original.as_bytes()[..at].iter().filter(|&&b| b == b'\t');
        at + tabs.count() * (TAB.len() - 1)
    }

    /// The opposite of [`Self::drawn`]. Within a tab, the nearer end counts.
    pub fn original(original: &str, drawn: usize) -> usize {
        let mut at = 0;
        for (index, c) in original.char_indices() {
            let width = if c == '\t' { TAB.len() } else { c.len_utf8() };
            if at + width.div_ceil(2) > drawn {
                return index;
            }
            at += width;
        }
        original.len()
    }

    /// The columns of the piece that contains a byte of the drawn text, and
    /// where the piece starts.
    pub fn piece_at(&self, at: usize) -> (usize, Range<usize>) {
        let next = self.pieces.partition_point(|piece| piece.0 <= at);
        let (start, column) = match next.checked_sub(1) {
            Some(index) => self.pieces[index],
            None => (0, 0),
        };
        let end = self.pieces.get(next).map_or(self.columns, |piece| piece.1);
        (start, column..end)
    }

    fn without_tabs(text: String, styles: Styles) -> Self {
        let mut pieces = Vec::new();
        let mut columns = 0;
        if text.len() <= PIECE {
            columns = text.width();
        } else if text.is_ascii() {
            // Much faster than looking at every character.
            columns = text.len();
            pieces.extend((0..columns).step_by(PIECE).map(|at| (at, at)));
        } else {
            for (index, (at, c)) in text.char_indices().enumerate() {
                if index % PIECE == 0 {
                    pieces.push((at, columns));
                }
                columns += c.width().unwrap_or(0);
            }
        }
        Self {
            text: text.into(),
            styles,
            pieces,
            columns,
        }
    }

    /// The part of the line that covers `columns`.
    pub fn visible(&self, columns: &Range<usize>) -> Visible {
        let after = |column| self.pieces.partition_point(|piece| piece.1 <= column);
        let first = after(columns.start).saturating_sub(1);
        let (start, left) = self.pieces.get(first).copied().unwrap_or_default();
        let whole = (self.text.len(), self.columns);
        let next = self.pieces.get(after(columns.end).max(first + 1));
        let (end, right) = next.copied().unwrap_or(whole);
        if start == 0 && end == self.text.len() {
            return Visible {
                text: self.text.clone(),
                styles: self.styles.clone(),
                columns: 0..self.columns,
                start: 0,
            };
        }
        let skipped = self.styles.partition_point(|(range, _)| range.end <= start);
        let styles = self.styles[skipped..]
            .iter()
            .take_while(|(range, _)| range.start < end)
            .map(|(range, style)| {
                let range = range.start.max(start) - start..range.end.min(end) - start;
                (range, *style)
            });
        Visible {
            text: self.text[start..end].to_owned().into(),
            styles: styles.collect(),
            columns: left..right,
            start,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(text: &str) -> Source {
        Source {
            index: LineIndex::new(text.as_bytes()),
            syntax: Arc::new(Language::Rust.parse(text)),
            text: Arc::new(text.to_owned()),
        }
    }

    /// The styled pieces of each line, with `*` before marked ones.
    fn pieces(lines: &[Line]) -> Vec<Vec<String>> {
        let piece = |line: &Line, (range, style): &(Range<usize>, HighlightStyle)| {
            let mark = if style.background_color.is_some() {
                "*"
            } else {
                ""
            };
            format!("{mark}{}", &line.text[range.clone()])
        };
        lines
            .iter()
            .map(|line| line.styles.iter().map(|s| piece(line, s)).collect())
            .collect()
    }

    #[test]
    fn styles_follow_their_text_across_lines_and_tabs() {
        let text = "\tlet ñ = 1;\r\n/* a\n b */ x";
        let marked = text.find("let ñ").unwrap();
        let mark = marked..marked + "let ñ".len();
        let styled = source(text).style(std::slice::from_ref(&mark), theme::CHANGED_TEXT);
        assert_eq!(styled[0].text, "    let ñ = 1;");
        assert_eq!(
            pieces(&styled),
            [vec!["*let", "* ñ", "1"], vec!["/* a"], vec![" b */"]]
        );
    }

    #[test]
    fn long_lines_are_cut_to_what_is_visible() {
        let text = "é世".repeat(2000);
        let style = HighlightStyle::default();
        let marked = text.find('世').unwrap()..text.len();
        let line = Line::new(&text, vec![(marked, style)]);
        assert_eq!(line.columns, 6000);

        for (asked, covered) in [
            (0..100, 0..384),
            (383..384, 0..768),
            (1000..1200, 768..1536),
            (5900..9000, 5760..6000),
            (9000..9100, 5760..6000),
        ] {
            let part = line.visible(&asked);
            assert_eq!(part.columns, covered);
            assert_eq!(part.text.width(), covered.len());
            let start = if covered.start == 0 { "é".len() } else { 0 };
            assert_eq!(part.styles, [(start..part.text.len(), style)]);
        }
        let short = Line::new("ab", Vec::new()).visible(&(500..600));
        assert_eq!((short.text.as_ref(), short.columns), ("ab", 0..2));
    }

    #[test]
    fn changes_name_their_function_and_first_line() {
        let source = source("fn a() {\n\n    one();\n}\n");
        let range = verso_core::LineRange { start: 1, len: 2 };
        let block = Block {
            before: range,
            after: range,
        };
        let (change, around) = source.change(&block, Side::After);
        assert!(around.starts_with("fn a"));
        assert_eq!(change.function.as_deref(), Some("a"));
        assert_eq!(change.summary, "one();");
    }

    #[test]
    fn edited_lines_keep_the_styles_of_what_stays() {
        let style = HighlightStyle::default();
        let old = Line::new("let a = \"text\";", vec![(0..3, style), (8..14, style)]);
        let styles = |text, first, last, same| Line::restyled(text, first, last, same).styles;
        let (first, last) = (Some(&old), Some(&old));
        assert_eq!(
            styles("let a = \"tex_t\";", first, last, true),
            [(0..3, style), (8..15, style)]
        );
        assert_eq!(
            styles("let ab = \"text\";", first, last, true),
            [(0..3, style), (9..15, style)]
        );
        // Split in two before the equals sign.
        assert_eq!(styles("let a ", first, None, true), [(0..3, style)]);
        assert_eq!(styles("\t= \"text\";", None, last, true), [(6..12, style)]);
        assert_eq!(
            styles("aaa", Some(&Line::new("aa", vec![])), None, true),
            []
        );
    }

    #[test]
    fn positions_are_found_again_beside_tabs() {
        let text = "\ta\té";
        for (at, drawn) in [(0, 0), (1, 4), (2, 5), (3, 9), (5, 11)] {
            assert_eq!(Line::drawn(text, at), drawn);
            assert_eq!(Line::original(text, drawn), at);
        }
        assert_eq!([1, 3].map(|at| Line::original(text, at)), [0, 1]);
        assert_eq!(Line::original(text, 99), text.len());
    }
}
