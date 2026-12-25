//! A changed file, prepared for drawing. Preparing one reads and parses both
//! versions, so it runs on a background thread.

use crate::project::ChangedFile;
use gpui::{HighlightStyle, SharedString, rgb};
use std::ops::Range;
use verso_core::LineIndex;
use verso_git::{FileVersion, Repository};
use verso_review::{Block, BlockKind, Side, inline_changes};
use verso_syntax::{Language, Syntax};

use crate::theme;

/// Larger files are not shown, because preparing them takes too long.
const MAX_BYTES: usize = 16 << 20;
const TAB: &str = "    ";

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

pub struct Line {
    pub text: SharedString,
    pub styles: Vec<(Range<usize>, HighlightStyle)>,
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
            summary: summary.unwrap_or("Blank lines").to_owned().into(),
        }
    }

    /// Splits the text into styled lines, marking the `changed` ranges.
    fn style(&self, changed: &[Range<usize>], background: u32) -> Text {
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
                        background_color: Some(rgb(background).into()),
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
    fn new(text: &str, mut styles: Vec<(Range<usize>, HighlightStyle)>) -> Self {
        if !text.contains('\t') {
            return Self {
                text: text.to_owned().into(),
                styles,
            };
        }
        let moved = |at: usize| {
            let tabs = text.as_bytes()[..at].iter().filter(|&&b| b == b'\t');
            at + tabs.count() * (TAB.len() - 1)
        };
        for (range, _) in &mut styles {
            *range = moved(range.start)..moved(range.end);
        }
        Self {
            text: text.replace('\t', TAB).into(),
            styles,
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
        let styled = source(text).style(std::slice::from_ref(&mark), 0);
        assert_eq!(styled.lines[0].text, "    let ñ = 1;");
        assert_eq!(
            pieces(&styled),
            [vec!["*let", "* ñ"], vec!["/* a"], vec![" b */"]]
        );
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
