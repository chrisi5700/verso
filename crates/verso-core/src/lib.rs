//! Language-neutral types shared by every Verso crate.

mod lines;
mod path;

pub use lines::{LineIndex, LineRange};
pub use path::RepoPath;
