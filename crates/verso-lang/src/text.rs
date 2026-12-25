use lsp_types::{Position, PositionEncodingKind};
use verso_core::{LineIndex, LineRange};

/// How a server counts characters within a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Encoding {
    Utf8,
    Utf16,
    Utf32,
}

impl Encoding {
    /// Servers that do not say use UTF-16.
    pub(crate) fn negotiated(kind: Option<&PositionEncodingKind>) -> Self {
        match kind.map(PositionEncodingKind::as_str) {
            Some("utf-8") => Self::Utf8,
            Some("utf-32") => Self::Utf32,
            _ => Self::Utf16,
        }
    }

    fn width(self, c: char) -> usize {
        match self {
            Self::Utf8 => c.len_utf8(),
            Self::Utf16 => c.len_utf16(),
            Self::Utf32 => 1,
        }
    }
}

/// One version of a document, able to convert between LSP positions and bytes.
#[derive(Debug)]
pub(crate) struct Text {
    bytes: Vec<u8>,
    lines: LineIndex,
}

impl Text {
    pub(crate) fn new(bytes: Vec<u8>) -> Self {
        let lines = LineIndex::new(&bytes);
        Self { bytes, lines }
    }

    pub(crate) fn position(&self, offset: usize, encoding: Encoding) -> Option<Position> {
        let line = match self.lines.line_at(offset) {
            Some(line) => line,
            None if offset > self.bytes.len() => return None,
            // The end of the document is on the last line, unless that line
            // was terminated.
            None if self.bytes.last().is_none_or(|&b| b == b'\n') => self.lines.line_count(),
            None => self.lines.line_count() - 1,
        };
        let start = self.line_start(line)?;
        let before = std::str::from_utf8(&self.bytes[start..offset]).ok()?;
        // Reject an offset inside a character.
        std::str::from_utf8(&self.bytes[offset..self.line_end(line, start)]).ok()?;
        let character: usize = before.chars().map(|c| encoding.width(c)).sum();
        Some(Position::new(
            line.try_into().ok()?,
            character.try_into().ok()?,
        ))
    }

    /// Returns `None` if the position is not in this version of the document,
    /// or its line is not UTF-8 and so cannot be counted reliably.
    pub(crate) fn offset(&self, position: Position, encoding: Encoding) -> Option<usize> {
        let line = position.line as usize;
        let start = self.line_start(line)?;
        let text = std::str::from_utf8(&self.bytes[start..self.line_end(line, start)]).ok()?;
        let target = position.character as usize;
        let mut units = 0;
        for (at, c) in text.char_indices() {
            if units >= target {
                return (units == target).then_some(start + at);
            }
            units += encoding.width(c);
        }
        // LSP defines positions past the end of a line as its end.
        Some(start + text.len())
    }

    fn line_start(&self, line: usize) -> Option<usize> {
        let range = LineRange {
            start: line,
            len: 0,
        };
        self.lines.bytes(range).map(|bytes| bytes.start)
    }

    /// The end of a line's text, before its line ending.
    fn line_end(&self, line: usize, start: usize) -> usize {
        let range = LineRange {
            start: line,
            len: 1,
        };
        let text = &self.bytes[self.lines.bytes(range).unwrap_or(start..start)];
        let text = text.strip_suffix(b"\n").unwrap_or(text);
        let text = text.strip_suffix(b"\r").unwrap_or(text);
        start + text.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_in_every_encoding() {
        let text = Text::new("x\r\né😀z\r\n".into());
        // Byte 9 is `z`, after a two-byte and a four-byte character.
        for (encoding, character) in [
            (Encoding::Utf8, 6),
            (Encoding::Utf16, 3),
            (Encoding::Utf32, 2),
        ] {
            let position = Position::new(1, character);
            assert_eq!(text.position(9, encoding), Some(position));
            assert_eq!(text.offset(position, encoding), Some(9));
        }
    }

    #[test]
    fn handles_the_edges_of_a_document() {
        let text = Text::new("é\nab".into());
        let encoding = Encoding::Utf16;
        assert_eq!(text.position(1, encoding), None, "inside a character");
        assert_eq!(text.position(5, encoding), Some(Position::new(1, 2)));
        assert_eq!(text.position(6, encoding), None);
        assert_eq!(text.offset(Position::new(0, 99), encoding), Some(2));
        assert_eq!(text.offset(Position::new(9, 0), encoding), None);

        let terminated = Text::new("a\n".into());
        assert_eq!(terminated.position(2, encoding), Some(Position::new(1, 0)));
        assert_eq!(terminated.offset(Position::new(1, 0), encoding), Some(2));
        assert_eq!(
            Text::new(vec![]).position(0, encoding),
            Some(Position::new(0, 0))
        );
    }

    #[test]
    fn only_lines_that_are_not_utf8_are_unusable() {
        let text = Text::new(b"\xff x\nok\n".to_vec());
        assert_eq!(text.offset(Position::new(0, 2), Encoding::Utf16), None);
        assert_eq!(text.offset(Position::new(1, 1), Encoding::Utf16), Some(5));
    }
}
