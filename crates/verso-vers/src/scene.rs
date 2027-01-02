//! What moves, as plain lists: things that are drawn, and bodies that they
//! belong to. Nothing here knows what an agent or a fire is.

use crate::model::Mesh;
use crate::space::{Place, V};

#[derive(Default)]
pub struct Scene {
    pub parts: Vec<Part>,
    pub bodies: Vec<Body>,
}

#[derive(Clone, Copy)]
pub struct Part {
    /// Which of `Library::meshes` it is.
    pub mesh: usize,
    pub place: Place,
    /// The one in `bodies` whose light it gets. None for what is
    /// outside or shines.
    pub body: Option<usize>,
    /// How flames bend: how far along they are, and how much.
    pub bend: [f32; 2],
}

/// Balls that are about as large as somebody. They throw the shadow, and the
/// light is the same for all of it.
pub type Body = Vec<(V, f32)>;

impl Scene {
    /// Adds somebody whose parts come next.
    pub fn body(&mut self, balls: Body) -> usize {
        self.bodies.push(balls);
        self.bodies.len() - 1
    }

    pub fn put(&mut self, body: Option<usize>, mesh: Mesh, place: Place) {
        self.put_model(body, mesh as usize, place);
    }

    pub fn put_model(&mut self, body: Option<usize>, mesh: usize, place: Place) {
        self.parts.push(Part {
            mesh,
            place,
            body,
            bend: [0.; 2],
        });
    }
}
