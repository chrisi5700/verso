use crate::{Block, BlockKind, Side};
use std::collections::BTreeSet;

/// One row of the code pane. Every row has the same height.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Line {
        side: Side,
        line: usize,
        /// The change this line belongs to.
        block: Option<usize>,
    },
    /// Stands where a block's old lines used to be.
    Removed { block: usize },
    /// Introduces old lines unfolded inside the new file.
    Heading { block: usize },
    /// Something said about the line above. [`rows`] makes none of these.
    Note { note: usize },
}

/// What the code pane shows.
#[derive(Clone, Copy, Debug)]
pub enum View<'a> {
    /// One complete version.
    Whole(Side),
    /// The new version, with the old lines of some blocks above their
    /// replacement.
    Unfolded(&'a BTreeSet<usize>),
}

/// Lays out a file whose sides have `before` and `after` lines.
pub fn rows(blocks: &[Block], before: usize, after: usize, view: View<'_>) -> Vec<Row> {
    let (side, count) = match view {
        View::Whole(Side::Before) => (Side::Before, before),
        _ => (Side::After, after),
    };
    let mut rows = Vec::with_capacity(count + blocks.len());
    let mut next = 0;
    let lines = |rows: &mut Vec<Row>, side, range, block| {
        rows.extend(Iterator::map(range, |line| Row::Line { side, line, block }));
    };
    for (index, block) in blocks.iter().enumerate() {
        let range = block.side(side);
        lines(&mut rows, side, next..range.start, None);
        let open = matches!(view, View::Unfolded(open) if open.contains(&index));
        if open && block.before.len > 0 {
            rows.push(Row::Heading { block: index });
            let old = block.before.start..block.before.end();
            lines(&mut rows, Side::Before, old, Some(index));
        } else if side == Side::After && block.kind() == BlockKind::Removed {
            rows.push(Row::Removed { block: index });
        }
        lines(&mut rows, side, range.start..range.end(), Some(index));
        next = range.end();
    }
    lines(&mut rows, side, next..count, None);
    rows
}

/// The first row of a block, or the row where it would be if this view has no
/// lines for it.
pub fn row_of_block(rows: &[Row], blocks: &[Block], block: usize) -> usize {
    let shown = rows.iter().position(|row| match *row {
        Row::Line { block: of, .. } => of == Some(block),
        Row::Removed { block: of } | Row::Heading { block: of } => of == block,
        Row::Note { .. } => false,
    });
    shown.unwrap_or_else(|| {
        let start = |side| blocks.get(block).map_or(0, |b| b.side(side).start);
        rows.iter()
            .position(|row| matches!(*row, Row::Line { side, line, .. } if line >= start(side)))
            .unwrap_or(rows.len().saturating_sub(1))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use verso_core::LineRange;

    /// Before: a b c d. After: a X Y c.
    fn example() -> [Block; 2] {
        let range = |start, len| LineRange { start, len };
        [
            Block {
                before: range(1, 1),
                after: range(1, 2),
            },
            Block {
                before: range(3, 1),
                after: range(4, 0),
            },
        ]
    }

    /// Writes rows as `b1` or `a2` for lines, `-` and `#` for the others.
    fn show(rows: &[Row]) -> String {
        let show = |row: &Row| match row {
            Row::Line {
                side: Side::Before,
                line,
                ..
            } => format!("b{line}"),
            Row::Line { line, .. } => format!("a{line}"),
            Row::Removed { .. } => "-".into(),
            Row::Heading { .. } => "#".into(),
            Row::Note { .. } => "!".into(),
        };
        rows.iter().map(show).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn whole_files_are_complete_and_mark_removals() {
        let after = rows(&example(), 4, 4, View::Whole(Side::After));
        assert_eq!(show(&after), "a0 a1 a2 a3 -");
        let before = rows(&example(), 4, 4, View::Whole(Side::Before));
        assert_eq!(show(&before), "b0 b1 b2 b3");
    }

    #[test]
    fn unfolding_puts_old_lines_above_new_ones() {
        let unfold = |open: &[usize]| {
            let open = open.iter().copied().collect();
            show(&rows(&example(), 4, 4, View::Unfolded(&open)))
        };
        assert_eq!(unfold(&[]), "a0 a1 a2 a3 -");
        assert_eq!(unfold(&[0]), "a0 # b1 a1 a2 a3 -");
        assert_eq!(unfold(&[0, 1]), "a0 # b1 a1 a2 a3 # b3");
    }

    #[test]
    fn a_block_has_a_row_even_where_it_has_no_lines() {
        let range = |start, len| LineRange { start, len };
        let added = [Block {
            before: range(2, 0),
            after: range(2, 1),
        }];
        let before = rows(&added, 3, 4, View::Whole(Side::Before));
        assert_eq!(row_of_block(&before, &added, 0), 2);
        let after = rows(&example(), 4, 4, View::Whole(Side::After));
        assert_eq!(row_of_block(&after, &example(), 1), 4);
        assert_eq!(row_of_block(&[], &[], 0), 0);
    }
}
