//! Solid things that go where physics takes them, without an object each: the
//! rocks of an asteroid field, the pieces that break off a terrain.
//!
//! Whoever has them gives them through a [`LooseSource`], which its plugin's
//! root registers with a [`LooseRegistration`]. Physics asks which are near
//! what moves ([`LooseSource::near`]) and which fall by themselves
//! ([`LooseSource::falling`]), takes those into the simulation
//! ([`LooseSource::body`]) and says where they went ([`LooseSource::moved`])
//! until they lie still and nothing that moves is near them any more. So a
//! field of thousands costs what is near a player.
//!
//! A source is shared with the reader's thread and answers there.

use std::sync::Arc;

use glam::{IVec3, Mat3, Vec3};
use pulsar_scenedb::{Entity, World};

use crate::{Everything, Met, Placement, Ray, Region};

/// A body of a source, as the source names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LooseId(pub u64);

impl Everything for LooseId {
    /// No body's name: all of them.
    const EVERYTHING: Self = Self(u64::MAX);
}

/// What is solid of a body. Cubes: cell `c` is from `c` to `c + 1`, times the side of a
/// cell, in the body's frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SolidCells {
    pub cells: Vec<IVec3>,
    /// What is met first where the cubes are only the inside of a body: its
    /// surface, which runs outside them. In parts that close it together: a
    /// body that is dug shares those that are as they were.
    pub skin: Vec<Arc<Skin>>,
}

/// A part of a surface: corners in sides of a cell, and the three of each
/// triangle, counterclockwise as seen from outside.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Skin {
    pub vertices: Vec<Vec3>,
    pub triangles: Vec<[u32; 3]>,
}

/// What a body weighs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Weight {
    /// Kilograms.
    pub mass: f32,
    /// In the body's frame, metres.
    pub centre: Vec3,
    /// About the centre, in the body's axes, kg m².
    pub inertia: Mat3,
}

/// A body as it enters the simulation.
#[derive(Clone, Debug)]
pub struct LooseBody {
    /// Its frame's origin and turn, in the world.
    pub at: Placement,
    /// Of its centre of mass, metres a second.
    pub velocity: Vec3,
    /// Radians a second about the world's axes, through its centre of mass.
    pub spin: Vec3,
    /// The share of the gravity there that it feels.
    pub gravity: f32,
    /// The share of its speed and of its spin that it loses in a second,
    /// about.
    pub damping: [f32; 2],
    pub weight: Weight,
    /// Its shape, which bodies may share, and the side of a cell in metres.
    pub cells: Arc<SolidCells>,
    pub cell: f32,
}

/// Where a run of the simulation left a body.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LooseMoved {
    pub id: LooseId,
    pub at: Placement,
    pub velocity: Vec3,
    pub spin: Vec3,
    /// It lies still, as nothing pushes it.
    pub rests: bool,
    /// The simulation let go of it: nothing that moves is near. It goes on as
    /// its source says, until it is near something again.
    pub left: bool,
}

/// Some loose bodies: everything one component has.
pub trait LooseSource: Send + Sync {
    /// Adds the bodies that may reach into `region` of the world.
    fn near(&self, region: &Region, out: &mut Vec<LooseId>);

    /// Adds the bodies that go by themselves, with nothing near: what just
    /// broke off, until it lies still ([`LooseMoved::rests`]).
    fn falling(&self, out: &mut Vec<LooseId>) {
        let _ = out;
    }

    /// A body as it is now. None when there is no such body (any more).
    fn body(&self, id: LooseId) -> Option<LooseBody>;

    /// Adds the bodies that are not what [`Self::body`] said since `cursor`,
    /// other than by [`Self::moved`]: dug, put elsewhere, gone. Cursors are as
    /// [`crate::SolidSource::changes`]'; [`LooseId::EVERYTHING`] is all.
    fn changes(&self, cursor: u64, out: &mut Vec<LooseId>) -> u64;

    /// The body a line of the world meets first, near something that moves or
    /// not, and where. One that meets none by itself says so for all.
    fn raycast(&self, ray: &Ray) -> Option<(LooseId, Met)> {
        let _ = ray;
        None
    }

    /// Where the bodies in the simulation are after a run of it.
    fn moved(&self, bodies: &[LooseMoved]);
}

/// A source in a scene.
#[derive(Clone)]
pub struct PlacedLoose {
    /// The component that has the bodies, and its object: whose they are in
    /// what physics reports.
    pub component: Entity,
    pub object: Entity,
    pub source: Arc<dyn LooseSource>,
}

/// A plugin's loose bodies.
pub struct LooseRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Stable id within the plugin.
    pub name: &'static str,
    /// Adds the scene's sources, one a component at most. Asked every frame,
    /// so it only hands over what is already there.
    pub sources: fn(&World, &mut Vec<PlacedLoose>),
}

impl pulsar_plugins::Contribution for LooseRegistration {
    const CATEGORY: &'static str = "scene.loose_bodies";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(LooseRegistration);

/// Every source in the scene.
pub fn sources(world: &World) -> Vec<PlacedLoose> {
    let mut placed = Vec::new();
    for registration in pulsar_plugins::registered::<LooseRegistration>() {
        (registration.sources)(world, &mut placed);
    }
    placed
}
