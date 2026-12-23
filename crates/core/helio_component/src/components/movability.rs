//! The authored mobility of a mesh or light.
//!
//! The scene's own word for what Helio calls `Movability` (it converts to
//! it): a reflected enum the properties panel shows as a dropdown, with each
//! variant's doc comment as its tooltip, and what a server without a renderer
//! goes by. It reaches the renderer as the movable flag of the mesh's
//! derived draw row (the meshes' `StaticMeshDraw`), which passes key their
//! caches on; CPU checks read it through [`object_movability`].

use pulsar_reflection::Reflectable;
use serde::{Deserialize, Deserializer, Serialize};

#[derive(Clone, Copy, Debug, Default, Serialize, PartialEq, Eq, Hash, Reflectable)]
pub enum ObjectMovability {
    /// Never moves or changes. Cheapest: drawn into the cached static shadow
    /// atlas and its ray-tracing geometry is never re-read. Moving it
    /// anyway leaves its old shadow behind until the static cache rebuilds.
    #[default]
    Static,
    /// Never moves, but a light's colour or intensity may change. Cached
    /// like Static, and still receives shadows from movable objects.
    Stationary,
    /// May move every frame. Its shadow is redrawn into the dynamic shadow
    /// atlas each frame, which costs more than Static.
    Movable,
    /// May move and deform every frame. Most expensive: everything derived
    /// from its geometry (ray-tracing BLAS) is re-checked on every change.
    Dynamic,
}

impl ObjectMovability {
    pub const ALL: [Self; 4] = [Self::Static, Self::Stationary, Self::Movable, Self::Dynamic];

    pub fn name(self) -> &'static str {
        match self {
            Self::Static => "Static",
            Self::Stationary => "Stationary",
            Self::Movable => "Movable",
            Self::Dynamic => "Dynamic",
        }
    }

    pub fn from_index(index: u64) -> Option<Self> {
        Self::ALL.get(index as usize).copied()
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|m| m.name().eq_ignore_ascii_case(name))
    }

    /// Whether its transform is promised never to change.
    pub fn is_fixed(self) -> bool {
        !self.can_move()
    }

    /// Whether its transform may change at runtime.
    pub fn can_move(self) -> bool {
        matches!(self, Self::Movable | Self::Dynamic)
    }
}

/// A component that authors its object's movability (a mesh or light instance):
/// how to read it off an instance. Submitted by the component's crate
/// (`inventory::submit!`), so [`object_movability`] names no kind.
pub struct MovabilityRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Stable id of the registration within its plugin (`"lights.movability"`): what
    /// the plugin catalog lists it by.
    pub name: &'static str,
    pub of: fn(&pulsar_scenedb::World, pulsar_scenedb::Entity) -> Option<ObjectMovability>,
}

impl pulsar_plugins::Contribution for MovabilityRegistration {
    const CATEGORY: &'static str = "scene.movability";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(MovabilityRegistration);

/// What may change about `object` at runtime: the least mobile of the
/// renderer's `Movability` placed on the object itself and the movability its
/// component instances author (every [`MovabilityRegistration`]'s: the
/// meshes', the lights').
/// `None` when nothing authors one. Read from the authored values; nothing
/// projects them.
pub fn object_movability(
    world: &pulsar_scenedb::World,
    object: pulsar_scenedb::Entity,
) -> Option<ObjectMovability> {
    MovabilityReader::new().read(world, object)
}

/// [`object_movability`] of many objects: who authors one is looked up once.
pub(crate) struct MovabilityReader(Vec<&'static MovabilityRegistration>);

impl MovabilityReader {
    pub(crate) fn new() -> Self {
        Self(pulsar_plugins::registered().collect())
    }

    pub(crate) fn read(
        &self,
        world: &pulsar_scenedb::World,
        object: pulsar_scenedb::Entity,
    ) -> Option<ObjectMovability> {
        #[cfg(feature = "gpu")]
        let own = world
            .get::<helio::Movability>(object)
            .map(|own| ObjectMovability::from(*own));
        #[cfg(not(feature = "gpu"))]
        let own = None;
        let authored = pulsar_scene_model::attachments::instances(world, object)
            .into_iter()
            .filter_map(|instance| self.0.iter().find_map(|by| (by.of)(world, instance)));
        own.into_iter()
            .chain(authored)
            .min_by_key(|movability| *movability as u8)
    }
}

#[cfg(feature = "gpu")]
impl From<helio::Movability> for ObjectMovability {
    fn from(value: helio::Movability) -> Self {
        match value {
            helio::Movability::Static => Self::Static,
            helio::Movability::Stationary => Self::Stationary,
            helio::Movability::Movable => Self::Movable,
            helio::Movability::Dynamic => Self::Dynamic,
        }
    }
}

#[cfg(feature = "gpu")]
impl From<ObjectMovability> for helio::Movability {
    fn from(value: ObjectMovability) -> Self {
        match value {
            ObjectMovability::Static => Self::Static,
            ObjectMovability::Stationary => Self::Stationary,
            ObjectMovability::Movable => Self::Movable,
            ObjectMovability::Dynamic => Self::Dynamic,
        }
    }
}

/// Accepts the variant name (serde's form) and the variant index (the
/// reflection JSON form); levels contain both, as they do for a light's type.
impl<'de> Deserialize<'de> for ObjectMovability {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Name(String),
            Index(u64),
        }
        let parsed = match Repr::deserialize(deserializer)? {
            Repr::Name(name) => Self::from_name(&name),
            Repr::Index(index) => Self::from_index(index),
        };
        parsed.ok_or_else(|| serde::de::Error::custom("unknown movability"))
    }
}

#[cfg(test)]
mod tests {
    use super::ObjectMovability;

    #[test]
    fn reads_names_and_indices() {
        let by_name: ObjectMovability =
            serde_json::from_value(serde_json::json!("Movable")).unwrap();
        let by_index: ObjectMovability = serde_json::from_value(serde_json::json!(3)).unwrap();
        assert_eq!(by_name, ObjectMovability::Movable);
        assert_eq!(by_index, ObjectMovability::Dynamic);
        assert_eq!(
            serde_json::to_value(ObjectMovability::Static).unwrap(),
            "Static"
        );
    }

    #[test]
    fn only_movable_modes_may_move() {
        assert!(ObjectMovability::Static.is_fixed());
        assert!(ObjectMovability::Stationary.is_fixed());
        assert!(!ObjectMovability::Movable.is_fixed());
        assert!(!ObjectMovability::Dynamic.is_fixed());
    }
}
