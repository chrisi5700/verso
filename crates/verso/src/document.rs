//! A changed file, prepared for drawing. Preparing one reads and parses both
//! versions, so it runs on a background thread.

use crate::project::ChangedFile;
use gpui::{HighlightStyle, SharedString};
use std::ops::Range;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
use verso_core::LineIndex;
use verso_git::{FileVersion, Repository};
use verso_review::{Block, BlockKind, Side, inline_changes};
use verso_syntax::{Language, Syntax};

use crate::theme;

/// Larger files are not shown, because preparing them takes too long.
const MAX_BYTES: usize = 16 << 20;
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
}

/// One entry in the list of changes. There is one for every block.
pub struct Change {
    /// The function containing the change.
    pub function: Option<SharedString>,
    /// The first changed line that is not blank.
    pub summary: SharedString,
}

#[derive(Default)]
pub struct Text {
    pub lines: Vec<Line>,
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
}

impl Document {
    /// Fails with a message for the reader.
    pub fn load(repository: &Repository, file: &ChangedFile) -> Result<Self, String> {
        if file.binary {
            return Err("This is a binary file.".into());
        }
        let before = Source::read(repository, file.before.as_ref())?;
        let after = Source::read(repository, file.after.as_ref())?;
        let blocks = file.blocks(after.index.line_count());

        let mut changed_before = Vec::new();
        let mut changed_after = Vec::new();
        for block in blocks.iter().filter(|b| b.kind() == BlockKind::Edited) {
            let (Some(old), Some(new)) = (
                before.index.bytes(block.before),
                after.index.bytes(block.after),
            ) else {
                return Err("This file changed while it was being read.".into());
            };
            let inline = inline_changes(&before.text[old.clone()], &after.text[new.clone()]);
            if let Some(inline) = inline {
                let shift = |by: usize| move |r: Range<usize>| r.start + by..r.end + by;
                changed_before.extend(inline.before.into_iter().map(shift(old.start)));
                changed_after.extend(inline.after.into_iter().map(shift(new.start)));
            }
        }
        let changes = blocks
            .iter()
            .map(|block| match block.kind() {
                BlockKind::Removed => before.change(block, Side::Before),
                _ => after.change(block, Side::After),
            })
            .collect();
        Ok(Self {
            before: before.style(&changed_before, theme::CHANGED_OLD_TEXT),
            after: after.style(&changed_after, theme::CHANGED_TEXT),
            blocks,
            changes,
        })
    }

    pub fn side(&self, side: Side) -> &Text {
        match side {
            Side::Before => &self.before,
            Side::After => &self.after,
        }
    }
}

struct Source {
    text: String,
    index: LineIndex,
    syntax: Syntax,
}

impl Source {
    fn read(repository: &Repository, version: Option<&FileVersion>) -> Result<Self, String> {
        let bytes = match version {
            Some(version) => repository.read(version).map_err(|e| e.to_string())?,
            None => Vec::new(),
        };
        if bytes.len() > MAX_BYTES {
            return Err("This file is too large to show.".into());
        }
        // Git also takes a NUL byte near the start as the sign of a binary file.
        if bytes.iter().take(8000).any(|&b| b == 0) {
            return Err("This is a binary file.".into());
        }
        // Replacing invalid characters never adds or removes a line.
        let text = String::from_utf8(bytes)
            .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned());
        let language = version
            .and_then(|version| version.path.to_path())
            .and_then(|path| Language::for_path(&path));
        Ok(Self {
            index: LineIndex::new(text.as_bytes()),
            syntax: language.map(|l| l.parse(&text)).unwrap_or_default(),
            text,
        })
    }

    fn change(&self, block: &Block, side: Side) -> Change {
        let bytes = self.index.bytes(block.side(side)).unwrap_or(0..0);
        let text = &self.text[bytes.clone()];
        let summary = text.lines().map(str::trim).find(|line| !line.is_empty());
        let indent = text.len() - text.trim_start().len();
        let function = self.syntax.function_at(bytes.start + indent);
        Change {
            function: function.map(|function| function.name.clone().into()),
            summary: match summary {
                Some(line) => line.chars().take(MAX_SUMMARY).collect::<String>().into(),
                None => "Blank lines".into(),
            },
        }
    }

    /// Splits the text into styled lines, marking the `changed` ranges.
    fn style(&self, changed: &[Range<usize>], background: theme::Color) -> Text {
        let mut tokens = self.syntax.tokens.as_slice();
        let mut changed = changed;
        let mut start = 0;
        let mut lines = Vec::with_capacity(self.index.line_count());
        for full in self.text.split_inclusive('\n') {
            let text = full.trim_end_matches(['\n', '\r']);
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
            start += full.len();
        }
        Text { lines }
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
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(text: &str) -> Source {
        Source {
            index: LineIndex::new(text.as_bytes()),
            syntax: Language::Rust.parse(text),
            text: text.to_owned(),
        }
    }

    /// The styled pieces of each line, with `*` before marked ones.
    fn pieces(text: &Text) -> Vec<Vec<String>> {
        let piece = |line: &Line, (range, style): &(Range<usize>, HighlightStyle)| {
            let mark = if style.background_color.is_some() {
                "*"
            } else {
                ""
            };
            format!("{mark}{}", &line.text[range.clone()])
        };
        let lines = text.lines.iter();
        lines
            .map(|line| line.styles.iter().map(|s| piece(line, s)).collect())
            .collect()
    }

    #[test]
    fn styles_follow_their_text_across_lines_and_tabs() {
        let text = "\tlet ñ = 1;\r\n/* a\n b */ x";
        let marked = text.find("let ñ").unwrap();
        let mark = marked..marked + "let ñ".len();
        let styled = source(text).style(std::slice::from_ref(&mark), theme::CHANGED_TEXT);
        assert_eq!(styled.lines[0].text, "    let ñ = 1;");
        assert_eq!(
            pieces(&styled),
            [vec!["*let", "* ñ"], vec!["/* a"], vec![" b */"]]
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
        let change = source.change(&block, Side::After);
        assert_eq!(change.function.as_deref(), Some("a"));
        assert_eq!(change.summary, "one();");
    }
}
