use std::ops::Range;

/// A run of zero-based lines. When `len` is zero, `start` is the line before
/// which something was inserted or removed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LineRange {
    pub start: usize,
    pub len: usize,
}

impl LineRange {
    pub fn end(self) -> usize {
        self.start + self.len
    }
}

/// Converts between lines and byte offsets in one version of a document.
///
/// Lines end at `\n`, as they do in Git. A final `\n` does not start another
/// line.
#[derive(Clone, Debug)]
pub struct LineIndex {
    /// The start of every line, followed by the document length.
    bounds: Vec<usize>,
}

impl LineIndex {
    pub fn new(text: &[u8]) -> Self {
        let mut bounds = vec![0];
        bounds.extend(
            text.iter()
                .enumerate()
                .filter(|&(_, &byte)| byte == b'\n')
                .map(|(at, _)| at + 1),
        );
        if bounds.last() != Some(&text.len()) {
            bounds.push(text.len());
        }
        Self { bounds }
    }

    pub fn line_count(&self) -> usize {
        self.bounds.len() - 1
    }

    /// The bytes covered by `lines`, including line endings, or `None` if the
    /// range reaches past the end of the document.
    pub fn bytes(&self, lines: LineRange) -> Option<Range<usize>> {
        let end = lines.start.checked_add(lines.len)?;
        Some(*self.bounds.get(lines.start)?..*self.bounds.get(end)?)
    }

    /// The line containing `offset`, or `None` at or past the end.
    pub fn line_at(&self, offset: usize) -> Option<usize> {
        let line = self.bounds.partition_point(|&start| start <= offset);
        (line < self.bounds.len()).then(|| line - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(start: usize, len: usize) -> LineRange {
        LineRange { start, len }
    }

    #[test]
    fn maps_lines_to_bytes_and_back() {
        let index = LineIndex::new("é\n\nlast".as_bytes());
        assert_eq!(index.line_count(), 3);
        assert_eq!(index.bytes(lines(0, 1)), Some(0..3));
        assert_eq!(index.bytes(lines(1, 2)), Some(3..8));
        assert_eq!(index.bytes(lines(2, 2)), None);
        assert_eq!(index.line_at(2), Some(0));
        assert_eq!(index.line_at(3), Some(1));
        assert_eq!(index.line_at(7), Some(2));
        assert_eq!(index.line_at(8), None);
    }

    #[test]
    fn trailing_newline_does_not_start_a_line() {
        assert_eq!(LineIndex::new(b"a\n").line_count(), 1);
        assert_eq!(LineIndex::new(b"").line_count(), 0);
        assert_eq!(LineIndex::new(b"").bytes(lines(0, 0)), Some(0..0));
        assert_eq!(LineIndex::new(b"").line_at(0), None);
    }
}
