use crate::Side;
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
