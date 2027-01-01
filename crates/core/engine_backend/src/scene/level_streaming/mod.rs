//! Which ordinary objects of a level are in the world, by distance.
//!
//! A level that opts in ([`StreamingSettings`]) is split by the worker that
//! prepares it ([`plan`]): what must always be there stays in the level, the rest
//! goes into cells. While the game runs, [`LevelStreaming`] hydrates the cells
//! near the viewer and takes the others out, a few milliseconds a tick. The
//! cells that are out wait on disk when they were put there ([`store`]).
//!
//! A class streams only when its plugin says so ([`super::ClassSpec::streams`],
//! or [`super::ClassSpec::solid`] for what bodies stand on: that is in the world
//! wherever a body is or is going, [`StreamingBodiesRegistration`]).
//! The design and what does not stream yet: `docs/public/docs/engine-dev/scene-data/level-streaming.md`.

use std::any::Any;

/// The prop of an object that stays in the world whatever its classes say, with
/// everything under it: something scripts look up from afar.
pub const ALWAYS_LOADED_PROP: &str = "always_loaded";

/// The prop with the range, in metres, from which an object is brought in with
/// everything under it that has none of its own ([`load_range_of`]).
pub const LOAD_RANGE_PROP: &str = "load_range";

pub mod bodies;
mod changed;
mod cooked;
pub mod events;
mod grid;
mod heard;
pub mod layers;
mod measured;
pub mod missed;
mod plan;
mod report;
mod run;
mod scripted;
mod share;
pub mod sources;
pub mod squares;
mod store;
mod unload;
mod written;

pub use bodies::{StreamingBodiesRegistration, StreamingBody};
pub use changed::ChangedPart;
pub use cooked::{cook, cooked_path, open_cooked};
pub(super) use measured::REACH_KEY;
pub use plan::{
    heads, load_range_of, placeless, ClassStays, KeptGroup, KeptReason, PlannedCell, StreamedCells,
    StreamingReport, StreamingSettings,
};
pub(super) use plan::{part_of, BUILT_KEY};
pub use report::{CellReason, CellReport, CellStage};
pub use run::LevelStreaming;
pub use scripted::LevelScripts;
pub use share::{Shared, UnitNow};
pub use sources::{AreaState, SourceId, StreamingSource, StreamingSourceRegistration};
pub use unload::Unloaded;

/// How far a component matters around its object, in the object's own units (a
/// mesh's bounding radius, a light's range) or in metres, as its class is
/// registered. `None`: this one has no known
/// reach, so its object stays in the world.
pub type Reach = fn(&dyn Any) -> Option<f32>;

/// How far something goes around its object.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum HowFar {
    /// In metres, whatever the object's scale.
    Metres(f32),
    /// In the object's own units: it grows with the object.
    Scaled(f32),
    /// As far as what the object and those under it show, of which it is made.
    Shown,
}

impl HowFar {
    /// Nothing goes infinitely far, or no one knows how far.
    fn is_known(&self) -> bool {
        match self {
            Self::Metres(reach) | Self::Scaled(reach) => reach.is_finite(),
            Self::Shown => true,
        }
    }
}

/// How far a solid component goes around its object. `None`: that is not known,
/// or it is needed from anywhere, so its object stays in the world.
///
/// One that is [as large as what it shows](HowFar::Shown) is not solid before
/// that is loaded ([`super::content::is_arriving`]). Until then bodies wait for
/// it as for a cell that is still being read.
pub type SolidReach = fn(&dyn Any) -> Option<HowFar>;

/// The assets a component's reach is read from, such as a mesh and its
/// skeleton, as paths in the project (`meshes/house.mesh`): a level's files have
/// them, and are the same on every machine. All of them, or a change of one that
/// is left out goes unseen. The reach has to be that of the files as they are
/// when it is asked for, and not one remembered for a while.
pub type ReachAssets = fn(&dyn Any) -> Vec<String>;

/// Does to the value a level gives (the second) what the class's own loading
/// did to the one in the world (the first), such as a mesh that lists the
/// material slots of its file. What differs after that is play's doing.
pub type AsLoaded = fn(&dyn Any, &mut dyn Any);

/// A class whose objects may leave the world while they are far away
/// ([`super::ClassSpec::streams`], [`super::ClassSpec::streams_metres`]).
pub struct StreamingClassRegistration {
    /// The plugin that registers it.
    pub origin: &'static str,
    /// The class, by its registered name.
    pub class_name: &'static str,
    pub reach: Reach,
    /// The reach does not grow with the object's scale.
    pub in_metres: bool,
    /// `None` for a class whose reach follows from its own values alone.
    pub reach_assets: Option<ReachAssets>,
    /// It is only there to be seen ([`super::ClassSpec::scenery`]).
    pub scenery: bool,
    /// `None` for a class whose loading changes nothing a level saves.
    pub as_loaded: Option<AsLoaded>,
}

impl pulsar_plugins::Contribution for StreamingClassRegistration {
    const CATEGORY: &'static str = "level.streaming_class";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.class_name.to_string()
    }
}

pulsar_plugins::registration!(StreamingClassRegistration);

/// What a class that declares no reach says of its objects leaving the world
/// ([`super::ClassSpec::role`]). One that says nothing keeps them in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StreamingRole {
    /// Data that only its own object, or what is near, reads: it goes where
    /// its object goes.
    Passive,
    /// It acts by itself, seen or not.
    Behaviour,
    /// Something looks it up from anywhere in the level.
    Resident,
}

/// The [`StreamingRole`] of a class.
pub struct StreamingRoleRegistration {
    /// The plugin that registers it.
    pub origin: &'static str,
    /// The class, by its registered name.
    pub class_name: &'static str,
    pub role: StreamingRole,
}

impl pulsar_plugins::Contribution for StreamingRoleRegistration {
    const CATEGORY: &'static str = "level.streaming_role";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.class_name.to_string()
    }
}

pulsar_plugins::registration!(StreamingRoleRegistration);

/// A class that is solid to bodies and whose objects may leave the world while
/// they are far away from the viewer and from every body
/// ([`super::ClassSpec::solid`]).
pub struct SolidClassRegistration {
    /// The plugin that registers it.
    pub origin: &'static str,
    /// The class, by its registered name.
    pub class_name: &'static str,
    pub reach: SolidReach,
    /// As [`StreamingClassRegistration::reach_assets`].
    pub reach_assets: Option<ReachAssets>,
}

impl pulsar_plugins::Contribution for SolidClassRegistration {
    const CATEGORY: &'static str = "level.solid_class";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.class_name.to_string()
    }
}

pulsar_plugins::registration!(SolidClassRegistration);

/// A box in world space, its sides along the axes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Box3 {
    pub(crate) min: [f64; 3],
    pub(crate) max: [f64; 3],
}

impl Box3 {
    pub(crate) const EMPTY: Self = Self {
        min: [f64::INFINITY; 3],
        max: [f64::NEG_INFINITY; 3],
    };

    pub(crate) fn sphere(centre: [f64; 3], radius: f64) -> Self {
        Self {
            min: centre.map(|c| c - radius),
            max: centre.map(|c| c + radius),
        }
    }

    pub(crate) fn with(self, other: Self) -> Self {
        let axis = [0, 1, 2];
        Self {
            min: axis.map(|a| self.min[a].min(other.min[a])),
            max: axis.map(|a| self.max[a].max(other.max[a])),
        }
    }

    /// With `margin` more on every side.
    pub(crate) fn grown(self, margin: f64) -> Self {
        Self {
            min: self.min.map(|v| v - margin),
            max: self.max.map(|v| v + margin),
        }
    }

    /// Whether all of `other` is in it.
    pub(crate) fn has(&self, other: Self) -> bool {
        (0..3).all(|axis| self.min[axis] <= other.min[axis] && self.max[axis] >= other.max[axis])
    }

    pub(crate) fn centre(&self) -> [f64; 3] {
        [0, 1, 2].map(|a| (self.min[a] + self.max[a]) * 0.5)
    }

    pub(crate) fn diagonal(&self) -> f64 {
        length([0, 1, 2].map(|a| self.max[a] - self.min[a]))
    }

    /// 0 inside.
    pub(crate) fn distance_to(&self, point: [f64; 3]) -> f64 {
        length([0, 1, 2].map(|a| {
            (self.min[a] - point[a])
                .max(point[a] - self.max[a])
                .max(0.0)
        }))
    }
}

pub(crate) fn length(v: [f64; 3]) -> f64 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}
