//! The world box around an object and everything under it: what "Set Origin"
//! and the tool that finds surfaces measure an object by.
//!
//! It is measured in two steps. [`measure`] takes what it needs from the world,
//! and the [`Measure`] goes through the triangles without it, so a caller can
//! let the scene go before geometry is read from the disk.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use engine_backend::scene::content::{self, Triangles};
use engine_backend::scene::hierarchy_transform::{world_matrix_of, world_transform_of};
use engine_backend::scene::pick::{local_bounds, local_bounds_of};
use engine_backend::scene::SceneWorldExt;
use glam::{DMat4, DVec3, Vec3};
use pulsar_scenedb::{Entity, World};

/// A world-space box.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Bounds {
    pub min: DVec3,
    pub max: DVec3,
}

impl Bounds {
    fn point(p: DVec3) -> Self {
        Self { min: p, max: p }
    }
    /// The box around `points`; `None` without any.
    fn around(points: impl Iterator<Item = DVec3>) -> Option<Self> {
        points.fold(None, |around, at| Some(Self::point(at).union_with(around)))
    }
    fn union_with(self, other: Option<Self>) -> Self {
        other.map_or(self, |other| self.union(other))
    }
    pub fn union(self, other: Self) -> Self {
        Self {
            min: self.min.min(other.min),
            max: self.max.max(other.max),
        }
    }
    pub fn center(self) -> DVec3 {
        (self.min + self.max) * 0.5
    }
    pub fn bottom(self) -> DVec3 {
        let c = self.center();
        DVec3::new(c.x, self.min.y, c.z)
    }
    pub fn top(self) -> DVec3 {
        let c = self.center();
        DVec3::new(c.x, self.max.y, c.z)
    }
}

/// What [`Measure::drawn`] made of an object.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Drawn {
    Measured(Bounds, Basis),
    /// It has no transform.
    Nowhere,
    /// Geometry was still to be read when the time ran out.
    OutOfTime,
}

/// What [`Measure::drawn`] measured an object by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Basis {
    /// The triangles of everything drawn: tight.
    Triangles,
    /// Something drawn has no triangles to go through, so its pick box counts,
    /// which may be larger than what is seen.
    Boxes,
    /// Nothing is drawn: the positions of the object and those under it.
    Position,
}

/// One object of a measured subtree.
struct Part {
    matrix: Option<DMat4>,
    triangles: Vec<Triangles>,
    /// The box around its pick shapes, in its local space.
    shape: Option<(Vec3, Vec3)>,
    /// The same of the kinds that hand out no triangles.
    unmeshed: Option<(Vec3, Vec3)>,
    position: Option<DVec3>,
}

impl Part {
    /// The box around its triangles. May read from the disk.
    fn triangle_bounds(&self) -> Option<Bounds> {
        let matrix = self.matrix?;
        let mut bounds: Option<Bounds> = None;
        for triangles in &self.triangles {
            triangles(&mut |triangle| {
                for vertex in triangle {
                    let at = matrix.transform_point3(vertex.as_dvec3());
                    bounds = Some(Bounds::point(at).union_with(bounds));
                }
            });
        }
        bounds
    }

    /// The world box around a box in the object's local space.
    fn box_bounds(&self, shape: Option<(Vec3, Vec3)>) -> Option<Bounds> {
        let (matrix, (min, max)) = self.matrix.zip(shape)?;
        let (min, max) = (min.as_dvec3(), max.as_dvec3());
        Bounds::around((0..8).map(|corner: u8| {
            let pick = |bit, low, high| if corner & bit == 0 { low } else { high };
            matrix.transform_point3(DVec3::new(
                pick(1, min.x, max.x),
                pick(2, min.y, max.y),
                pick(4, min.z, max.z),
            ))
        }))
    }
}

/// What was taken from the world to measure one object.
pub(crate) struct Measure {
    parts: Vec<Part>,
}

impl Measure {
    /// The box around the triangles of the object and of those under it.
    pub fn triangle_bounds(&self) -> Option<Bounds> {
        let parts = self.parts.iter().filter_map(Part::triangle_bounds);
        parts.reduce(Bounds::union)
    }

    /// The box around the positions of the object and of those under it.
    pub fn position_bounds(&self) -> Option<Bounds> {
        Bounds::around(self.parts.iter().filter_map(|part| part.position))
    }

    /// The box around what the object and those under it draw: the triangles of
    /// each, and the pick box of what hands out none. Gives up on reading more
    /// geometry at `deadline`.
    pub fn drawn(&self, deadline: Instant) -> Drawn {
        let mut basis = Basis::Triangles;
        let mut whole: Option<Bounds> = None;
        for part in &self.parts {
            if !part.triangles.is_empty() && Instant::now() >= deadline {
                return Drawn::OutOfTime;
            }
            let mut boxed = part.box_bounds(part.unmeshed);
            let tight = part.triangle_bounds();
            if tight.is_none() {
                boxed = part.box_bounds(part.shape);
            }
            if boxed.is_some() {
                basis = Basis::Boxes;
            }
            for bounds in [tight, boxed].into_iter().flatten() {
                whole = Some(bounds.union_with(whole));
            }
        }
        match (whole, self.position_bounds()) {
            (Some(bounds), _) => Drawn::Measured(bounds, basis),
            (None, Some(bounds)) => Drawn::Measured(bounds, Basis::Position),
            (None, None) => Drawn::Nowhere,
        }
    }
}

/// Takes from `world` what measuring each of `entities`, with everything under
/// it, needs: one pass over the kinds' triangles however many objects.
pub(crate) fn measure(world: &World, entities: &[Entity]) -> Vec<Measure> {
    let subtrees: Vec<Vec<Entity>> = entities
        .iter()
        .map(|&entity| {
            std::iter::once(entity)
                .chain(world.descendants_of(Some(entity)))
                .collect()
        })
        .collect();
    let all: HashSet<Entity> = subtrees.iter().flatten().copied().collect();
    let mut triangles: HashMap<Entity, Vec<Triangles>> = HashMap::new();
    for (object, handed) in content::triangles_of(world, &all) {
        triangles.entry(object).or_default().push(handed);
    }
    subtrees
        .into_iter()
        .map(|objects| Measure {
            parts: objects
                .into_iter()
                .map(|object| Part {
                    matrix: world_matrix_of(world, object),
                    triangles: triangles.get(&object).cloned().unwrap_or_default(),
                    shape: local_bounds(world, object),
                    unmeshed: local_bounds_of(world, object, |kind| kind.triangles.is_none()),
                    position: world_transform_of(world, object)
                        .map(|pose| DVec3::from_array(pose.position)),
                })
                .collect(),
        })
        .collect()
}
