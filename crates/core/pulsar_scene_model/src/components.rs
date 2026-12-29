//! The editor/runtime scene's own component types, stored directly in
//! `pulsar_scenedb::World`. There is no store wrapper around them: an object is
//! an `Entity` carrying some of these, and everything else (identity lookup,
//! hierarchy, selection) is derived from them on demand -- see
//! [`crate::world_ext::SceneWorldExt`].

use pulsar_scenedb::Entity;

/// Stable, human-readable identity for a scene object. Survives save/load
/// (unlike the raw `Entity` bits, which only mean something inside one live
/// `World`). Unique within a world; enforced at spawn time.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct StableId(pub String);

impl StableId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Parent link for the outliner. Independent of transform resolution: object
/// transforms are flat world-space values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Parent(pub Entity);

/// Position among an object's siblings. Lower sorts first; ties break on the
/// entity itself, so ordering is always total. Values are only comparable
/// within one parent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct SiblingIndex(pub u64);

/// Marks a selected object. Selection is ordinary world state, so the
/// renderer's gizmo and box select read it the same way the editor does.
///
/// Several objects can be selected at once. `order` is the order they were
/// picked in; the highest is the primary selection, the one the inspector
/// shows ([`crate::SceneWorldExt::selected_entity`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Selected {
    pub order: u64,
}

/// Flat per-entity transform: in world space, or relative to its
/// [`Parent`]. The position is f64, so an object keeps its millimetres on
/// a planet (an f32 steps by half a metre at Earth's radius); rotation (YXZ
/// Euler degrees) and scale are f32. Mirrored to the GPU as
/// [`TransformRow`].
///
/// Shared-written: [`Transform`] is a cell over this value, so an object can be
/// moved through `&World` (`world.shared_view().write::<Transform>(..)`) while
/// the frame reads it. Read it with [`Transform::load`]
/// (`SharedCell::load`); never insert a bare `TransformValue`, which is a
/// different component.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct TransformValue {
    pub position: [f64; 3],
    pub rotation: [f32; 3],
    pub scale: [f32; 3],
}

// SAFETY: `Copy`, no handles, 24 + 12 + 12 bytes with no padding.
unsafe impl pulsar_scenedb::SharedPlain for TransformValue {}

pulsar_scenedb::shared_component! {
    #[derive(Clone, Debug, Default, PartialEq)]
    pub struct Transform(TransformValue);
}

impl From<Transform> for TransformValue {
    fn from(transform: Transform) -> Self {
        transform.load()
    }
}

impl Default for TransformValue {
    fn default() -> Self {
        Self {
            position: [0.0; 3],
            rotation: [0.0; 3],
            scale: [1.0; 3],
        }
    }
}

/// Display name, independent of [`StableId`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Name(pub String);

/// An object's own visibility/lock flags. A hidden object hides everything
/// under it: whether it is shown is [`crate::shown::is_shown`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Visibility {
    pub visible: bool,
    pub locked: bool,
}

impl Default for Visibility {
    fn default() -> Self {
        Self {
            visible: true,
            locked: false,
        }
    }
}

/// Set on an object that is not shown: it or a parent of it is hidden.
/// Derived from [`Visibility`] and [`Parent`] by [`crate::shown::publish`],
/// never authored or saved. Holds the value of its GPU row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotShown(pub u32);

/// An object another participant of a shared editing session has selected,
/// and the color to outline it in (`0x00RRGGBB`). Not the local selection:
/// the inspector, the gizmo and box select never see it. Several people on
/// one object show the latest one's color.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RemoteSelected {
    pub color: u32,
}

/// Free-form scene props of an object (file-format `props`, plus the scene
/// props registered component classes project from their values). Component
/// values themselves live on component-instance entities
/// ([`crate::attachments`]); this holds no component list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RenderProps {
    pub props: std::collections::HashMap<String, serde_json::Value>,
}

/// On an object: the frame looks through it (its camera, or its transform if
/// it has none), over the view target and camera priority. Whoever takes the
/// view inserts it and removes it to give the view back.
///
/// `weight` is how much of the view it has: 1 all of it, less while blending
/// from or back to the camera that would show otherwise, which the frame's
/// camera is then interpolated with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewOverride {
    pub weight: f32,
}

impl Default for ViewOverride {
    fn default() -> Self {
        Self { weight: 1.0 }
    }
}
