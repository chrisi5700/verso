use crate::Side;
use similar::{Algorithm, DiffTag, capture_diff_slices_deadline};
use std::time::{Duration, Instant};
use verso_core::LineRange;
use verso_git::{Hunk, LineOrigin};

/// A run of changed lines with nothing unchanged in between.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Block {
    pub before: LineRange,
    pub after: LineRange,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockKind {
    Added,
    Removed,
    Edited,
}

impl Block {
    pub fn kind(&self) -> BlockKind {
        match (self.before.len, self.after.len) {
            (0, _) => BlockKind::Added,
            (_, 0) => BlockKind::Removed,
            _ => BlockKind::Edited,
        }
    }

    pub fn side(&self, side: Side) -> LineRange {
        match side {
            Side::Before => self.before,
            Side::After => self.after,
        }
    }
}

/// Divides hunks into blocks, in file order.
pub fn blocks(hunks: &[Hunk]) -> Vec<Block> {
    let mut blocks = Vec::new();
    for hunk in hunks {
        let mut block = empty(hunk.before.start, hunk.after.start);
        for line in &hunk.lines {
            match line.origin {
                LineOrigin::Removed { .. } => block.before.len += 1,
                LineOrigin::Added { .. } => block.after.len += 1,
                LineOrigin::Context { before, after } => {
                    blocks.push(block);
                    block = empty(before + 1, after + 1);
                }
            }
        }
        blocks.push(block);
    }
    blocks.retain(|block| block.before.len + block.after.len > 0);
    blocks
}

fn empty(before: usize, after: usize) -> Block {
    let at = |start| LineRange { start, len: 0 };
    Block {
        before: at(before),
        after: at(after),
    }
}

/// Comparing files with little in common may take very long. After this time
/// the rest is reported as one change.
const PATIENCE: Duration = Duration::from_millis(500);

/// Compares two texts that Git has not seen, such as unsaved edits. Differing
/// line endings are not changes, since Git may convert them.
pub fn compare(before: &str, after: &str) -> Vec<Block> {
    let before: Vec<_> = before.lines().collect();
    let after: Vec<_> = after.lines().collect();
    let range = |range: std::ops::Range<usize>| LineRange {
        start: range.start,
        len: range.len(),
    };
    let deadline = Some(Instant::now() + PATIENCE);
    let operations = capture_diff_slices_deadline(Algorithm::Histogram, &before, &after, deadline);
    let mut blocks: Vec<Block> = Vec::new();
    for change in operations.iter().filter(|op| op.tag() != DiffTag::Equal) {
        let (before, after) = (range(change.old_range()), range(change.new_range()));
        match blocks.last_mut() {
            Some(last) if last.before.end() == before.start && last.after.end() == after.start => {
                last.before.len += before.len;
                last.after.len += after.len;
            }
            _ => blocks.push(Block { before, after }),
        }
    }
    blocks
}

/// Accounts for an edit of the new version until the texts are compared again.
/// The `old` lines from `start` became `new` lines. Returns the block that now
/// covers them and how many blocks it replaced.
pub fn note_edit(blocks: &mut Vec<Block>, start: usize, old: usize, new: usize) -> (usize, usize) {
    let end = start + old;
    let first = blocks.partition_point(|block| block.after.end() < start);
    let last = blocks.partition_point(|block| block.after.start <= end);
    let last = last.max(first);
    // Everything from the first touched block to the last becomes one block.
    let from = blocks[first..last]
        .first()
        .map_or(start, |block| block.after.start.min(start));
    let to = blocks[first..last]
        .last()
        .map_or(end, |block| block.after.end().max(end));
    // Outside blocks, lines correspond one to one.
    let shift = |index: Option<usize>| {
        index.map_or(0, |index| {
            blocks[index].before.end() as isize - blocks[index].after.end() as isize
        })
    };
    let before_from = from as isize + shift(first.checked_sub(1));
    let before_to = to as isize + shift(last.checked_sub(1));
    let block = Block {
        before: LineRange {
            start: before_from as usize,
            len: (before_to - before_from) as usize,
        },
        after: LineRange {
            start: from,
            len: to - from + new - old,
        },
    };
    for later in &mut blocks[last..] {
        later.after.start = later.after.start + new - old;
    }
    blocks.splice(first..last, [block]);
    (first, last - first)
}

/// The line on the other side that corresponds to `line` on side `from`.
///
/// Inside a block, lines correspond by position, limited to the block's size.
pub fn map_line(blocks: &[Block], line: usize, from: Side) -> usize {
    let next = blocks.partition_point(|block| block.side(from).start <= line);
    let Some(block) = next.checked_sub(1).map(|index| blocks[index]) else {
        return line;
    };
    let (source, target) = (block.side(from), block.side(from.other()));
    if line < source.end() {
        target.start + (line - source.start).min(target.len.saturating_sub(1))
    } else {
        target.end() + (line - source.end())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(before: (usize, usize), after: (usize, usize)) -> Block {
        let range = |(start, len)| LineRange { start, len };
        Block {
            before: range(before),
            after: range(after),
        }
    }

    #[test]
    fn unsaved_text_is_compared_without_line_endings() {
        let blocks = compare("a\r\nb\r\nc\r\n", "a\nB\nc\nd");
        assert_eq!(blocks, [block((1, 1), (1, 1)), block((3, 0), (3, 1))]);
        assert_eq!(compare("", "x\n"), [block((0, 0), (0, 1))]);
        assert_eq!(compare("x", "x\n"), []);
    }

    #[test]
    fn edits_extend_the_changes_they_touch() {
        let start = [block((1, 2), (1, 4)), block((5, 2), (7, 0))];
        let edit = |start_line, old, new| {
            let mut blocks = start.to_vec();
            let replaced = note_edit(&mut blocks, start_line, old, new);
            (blocks, replaced)
        };
        // Before, inside and after everything, and across both.
        assert_eq!(
            edit(0, 0, 1),
            (
                vec![
                    block((0, 0), (0, 1)),
                    block((1, 2), (2, 4)),
                    block((5, 2), (8, 0))
                ],
                (0, 0)
            )
        );
        assert_eq!(edit(2, 1, 1), (start.to_vec(), (0, 1)));
        assert_eq!(
            edit(2, 3, 1).0,
            [block((1, 2), (1, 2)), block((5, 2), (5, 0))]
        );
        assert_eq!(edit(6, 1, 2).0, [start[0], block((4, 3), (6, 2))]);
        assert_eq!(edit(9, 1, 1).0[2], block((9, 1), (9, 1)));
        assert_eq!(edit(4, 4, 1), (vec![block((1, 7), (1, 4))], (0, 2)));
    }

    #[test]
    fn lines_map_across_every_kind_of_block() {
        // Edited 1-2 to 1-4, removed 5-6, added one line at the end.
        let blocks = [
            block((1, 2), (1, 4)),
            block((5, 2), (7, 0)),
            block((8, 0), (8, 1)),
        ];
        let to_after = |line| map_line(&blocks, line, Side::Before);
        let to_before = |line| map_line(&blocks, line, Side::After);
        assert_eq!([0, 1, 2, 3, 4].map(to_after), [0, 1, 2, 5, 6]);
        assert_eq!([5, 6, 7].map(to_after), [7, 7, 7]);
        assert_eq!([0, 1, 4, 5, 6, 7].map(to_before), [0, 1, 2, 3, 4, 7]);
        assert_eq!(map_line(&[], 9, Side::After), 9);
    }
}
