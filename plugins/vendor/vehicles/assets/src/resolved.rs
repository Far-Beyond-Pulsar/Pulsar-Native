//! A vehicle with everything its files name: what the components, the wheel
//! poses, the sounds and the editors work from.

use std::sync::Arc;

use glam::{Quat, Vec3};
use vehicles_sim::{Curve, VehicleSpec};

/// A `.vehicle` and the files it names, read once and shared by every object
/// that uses it.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedVehicle {
    pub spec: Arc<VehicleSpec>,
    /// The body's mesh, project-relative; empty: the object brings its own.
    pub mesh: String,
    /// What the body collides with, for an object without colliders of its
    /// own.
    pub shapes: Vec<BodyShape>,
    /// The collision layer of [`shapes`](Self::shapes).
    pub layer: String,
    /// Who changes gear.
    pub shifting: Shifting,
    /// As [`VehicleSpec::wheels`].
    pub wheels: Vec<WheelLook>,
    /// The engine's; `None` for a trailer or a silent one.
    pub engine_sound: Option<EngineSound>,
    pub cues: Cues,
    pub seats: Vec<Seat>,
}

/// A collider of the body. Physics makes it; places are in body axes from the
/// object's origin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BodyShape {
    pub kind: BodyShapeKind,
    pub center: Vec3,
    pub rotation: Quat,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BodyShapeKind {
    /// Full lengths of its sides, metres.
    Box {
        size: Vec3,
    },
    Sphere {
        radius: f32,
    },
    /// Along Y; `height` is the straight part between the caps.
    Capsule {
        radius: f32,
        height: f32,
    },
}

/// What shows a wheel. The mesh is the meshes plugin's to draw; vehicles only
/// move it.
#[derive(Clone, Debug, PartialEq)]
pub struct WheelLook {
    /// `FL`: what scripts and messages call it.
    pub name: String,
    pub part: WheelPart,
    /// The wheel's mesh, project-relative, for a child object that brings
    /// none; empty: none.
    pub mesh: String,
}

/// What moves with a wheel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WheelPart {
    /// A child object, by name.
    Object(String),
    /// A bone of the body's skeletal mesh, by name.
    Bone(String),
}

/// A looping recording of an engine at one speed. Audio plays it; vehicles
/// set how high and how loud.
#[derive(Clone, Debug, PartialEq)]
pub struct EngineSound {
    /// The sound file, project-relative (`sound_asset` in a `.vengine`).
    pub sound: String,
    /// The engine speed it was recorded at, rad/s: played as it is there, and
    /// at twice the pitch at twice the speed.
    pub recorded_speed: f32,
    /// How loud over the open throttle, 0 to 1.
    pub volume: Curve,
}

/// Sounds played once when something happens, project-relative; empty: none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cues {
    /// A gear goes in.
    pub shift: String,
    /// A tire starts to slide.
    pub skid: String,
    /// The body hits something.
    pub impact: String,
}

/// Somewhere to sit. Places are in body axes from the object's origin.
#[derive(Clone, Debug, PartialEq)]
pub struct Seat {
    pub name: String,
    pub at: Vec3,
    /// Where whoever sat there stands after getting out.
    pub exit: Vec3,
}

/// Who changes gear, as the engine's file says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Shifting {
    /// The gearbox picks the gear.
    #[default]
    Automatic,
    /// The driver asks for one up or down; the clutch works by itself.
    Sequential,
    /// The driver works the clutch and picks the gear.
    Manual,
}
