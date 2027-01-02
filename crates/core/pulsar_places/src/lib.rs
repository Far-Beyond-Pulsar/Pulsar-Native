//! Places of a scene: boxes, placements, openings that lead elsewhere, and
//! the ground that is on its way.
//!
//! These are the parts of `pulsar_solids` that the engine's scene code needs
//! (level streaming and picking). They are here, below it, so that a change to
//! what is solid does not rebuild that code. `pulsar_solids` re-exports the
//! types, and that is where plugins take them from.

mod changes;
pub mod coming;
mod legs;
mod passage;
mod space;

pub use changes::{ChangeLog, Everything};
pub use legs::{Leg, legs};
pub use passage::{Opening, Passage, PassagesRegistration, entered, passages};
pub use space::{Placement, Region};
