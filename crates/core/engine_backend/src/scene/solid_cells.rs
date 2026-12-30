//! The solid cells contract: an object whose content is a grid of cells says
//! which of them are solid, for the code that collides with them. The content
//! and the simulation are separate plugins and neither names the other.
//!
//! The content registers a [`SolidCellsRegistration`]; a simulation asks
//! [`solid_cells_revision`] each frame for the objects that collide with their
//! content, and [`solid_cells_of`] only when the revision moved.

use pulsar_scenedb::{Entity, World};

/// The solid cells of one object, in its local space before its transform's
/// position and roll. Cell `[x, y]` covers `x * cell[0]` to
/// `(x + 1) * cell[0]`, and the same for y.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SolidCells {
    /// A cell's size in world units, the object's scale applied; positive.
    pub cell: [f32; 2],
    pub cells: Vec<[i32; 2]>,
}

/// One kind of content made of cells.
pub struct SolidCellsRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    pub name: &'static str,
    /// A value that changes whenever [`Self::cells`] may answer differently;
    /// `None` when the object has no such content. Asked every frame, so it
    /// reads no cell.
    pub revision: fn(&World, Entity) -> Option<u64>,
    /// The object's solid cells; `None` when it has no such content or the
    /// content is not loaded yet.
    pub cells: fn(&World, Entity) -> Option<SolidCells>,
}

impl pulsar_plugins::Contribution for SolidCellsRegistration {
    const CATEGORY: &'static str = "scene.solid_cells";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_owned()
    }

    fn label(&self) -> String {
        format!("Solid cells of `{}`", self.name)
    }
}

pulsar_plugins::registration!(SolidCellsRegistration);

/// The revision of the object's solid cells; `None` when no content of cells is
/// on it. The first registration that knows the object answers.
pub fn solid_cells_revision(world: &World, object: Entity) -> Option<u64> {
    pulsar_plugins::registered::<SolidCellsRegistration>()
        .find_map(|content| (content.revision)(world, object))
}

/// The object's solid cells, from the content [`solid_cells_revision`] is of.
pub fn solid_cells_of(world: &World, object: Entity) -> Option<SolidCells> {
    pulsar_plugins::registered::<SolidCellsRegistration>()
        .find(|content| (content.revision)(world, object).is_some())
        .and_then(|content| (content.cells)(world, object))
}
