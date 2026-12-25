//! How a changed file is divided and laid out for review.
//!
//! The complete file is always shown. Nothing here extracts changed lines from
//! the code around them.

mod blocks;
mod inline;
mod rows;

pub use blocks::{Block, BlockKind, blocks, compare, map_line, note_edit};
pub use inline::{InlineChanges, inline_changes};
pub use rows::{Row, View, row_of_block, rows};

/// One of the two versions being compared.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Side {
    Before,
    After,
}

impl Side {
    pub fn other(self) -> Self {
        match self {
            Self::Before => Self::After,
            Self::After => Self::Before,
        }
    }
}
