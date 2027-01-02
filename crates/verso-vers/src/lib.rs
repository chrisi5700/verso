//! The little world of `.vers` files: who works in Verso, as small helpers in
//! a house.
//!
//! - `models/*.glb` is what there is to see, and `shaders/*.wgsl` how it is
//!   drawn.
//! - `show` is what happens: functions that fill a `Scene`, which is nothing
//!   but lists.
//! - `bake` works out the light on what never moves, once for each size.
//! - `paint` draws a scene into any texture, and `surface` gets that texture
//!   on screen. Only `surface` has to change once GPUI can show textures.

mod bake;
mod cast;
mod light;
mod model;
mod paint;
mod rays;
mod scene;
mod show;
mod space;
mod surface;

pub use light::Mood;
pub use paint::Painter;
pub use show::{LOOP, World};
pub use surface::Surface;
