//! Language-neutral types shared by every Verso crate.

mod lines;
mod path;
mod process;

pub use lines::{LineIndex, LineRange};
pub use path::RepoPath;
pub use process::{background_command, git_command};
