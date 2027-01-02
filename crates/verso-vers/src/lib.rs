//! The little world of `.vers` files: who works in Verso, as small helpers in
//! a house.
//!
//! - `models/` is what there is to see, with a catalog of it, and `shaders/`
//!   how it is drawn.
//! - `home` is what a `.vers` file says, and `room` what that means for who
//!   lives there.
//! - `life` is what happens: everybody does what their chat does. It fills a
//!   `Scene`, which is nothing but lists.
//! - `view` is one place as it is seen. `bake` works out the light on what
//!   never moves, once for each size.
//! - `paint` draws a scene into any texture, and `surface` gets that texture
//!   on screen. Only `surface` has to change once GPUI can show textures.

mod bake;
mod cast;
mod catalog;
mod files;
mod home;
mod library;
mod life;
mod light;
mod model;
mod paint;
mod rays;
mod room;
mod scene;
mod space;
mod surface;
mod view;

pub use cast::{Kind, Look};
pub use catalog::{Art, Catalog, Item, On, PlaceInfo, Placed, Slot, Wear};
pub use files::Files;
pub use home::{Counted, Exhibit, Home, Piece, Shown, Until, name_of, turned};
pub use library::{Library, catalog};
pub use life::{Doing, Guest, HOUSE, Life, Live, Seen};
pub use light::Mood;
pub use paint::Painter;
pub use room::{Room, TILE, Tile};
pub use scene::Scene;
pub use space::V;
pub use surface::Surface;
pub use view::{Ghost, Preview, View};
