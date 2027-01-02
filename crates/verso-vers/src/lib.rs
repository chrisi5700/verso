//! The little world of `.vers` files: who works in Verso, as small helpers in
//! a house. It is drawn as pictures and needs no graphics card.
//!
//! Everything is put together here from simple shapes. There are no model
//! files.

mod cast;
mod draw;
pub mod export;
mod house;
mod rays;
mod shape;
mod show;
mod space;

pub use draw::Mood;
pub use show::{LOOP, World};
