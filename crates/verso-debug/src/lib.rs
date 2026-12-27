//! Debuggers, through the debug adapter protocol.
//!
//! [`Session`] is one program being debugged. Everything that differs between
//! debuggers is in their definitions, see `debuggers.toml`.

mod client;
mod config;
mod marks;
mod processes;
mod session;
mod values;

pub use config::{Debugger, Debuggers, Exceptions};
pub use marks::{At, Breakpoint, Filter, Marks};
pub use processes::{Process, processes};
pub use session::{
    Accepted, Frame, Host, Instruction, Phase, Session, Setup, State, Step, StepTarget, Stop,
    Target, Thread,
};
pub use values::{Row, RowKind, Variable, Wanted, rows};
