//! The engine's scene vocabulary.
//!
//! A scene is a `pulsar_scenedb::SceneDb`. Objects are entities carrying the
//! plain components in [`components`]; this crate adds no store around them.
//! [`world_ext::SceneWorldExt`] gives stateless helpers (identity lookup,
//! hierarchy, selection) that are derived from those components on demand, and
//! [`attachments`] holds every attached component instance as its own entity
//! linked to its owner.

#![warn(clippy::undocumented_unsafe_blocks)]

pub mod aboard;
pub mod angles;
pub mod attachments;
pub mod camera_cuts;
mod child_index;
pub mod components;
pub mod drawn_view;
pub mod frames;
#[cfg(feature = "gpu")]
pub mod gpu_rows;
pub mod helm;
pub mod hierarchy_transform;
pub mod holders;
mod id_index;
pub mod instance;
pub mod journal_follower;
pub mod level_instances;
pub mod level_version;
pub mod motion;
pub mod object_ref;
pub mod partitions;
pub mod past;
pub mod payload_catalog;
pub mod piloted;
pub mod pivots;
pub mod presentation;
pub mod runtime;
pub mod shown;
mod spread_map;
pub mod sub_objects;
pub mod sublevels;
pub mod talk;
mod transform_script;
pub mod view_transition;
pub mod world_ext;

use serde::{Deserialize, Serialize};

pub use attachments::{
    AmbiguousComponent, ClassSlot, ComponentAttachments, ComponentInstanceId, ComponentMeta,
    ComponentOwner, InstanceError, NewInstance, UnresolvedComponent,
};
pub use components::{
    Name, NotShown, Parent, RemoteSelected, RenderProps, Selected, SiblingIndex, StableId,
    Transform, TransformValue, ViewOverride, Visibility,
};
pub use frames::{FrameKey, FramePose, FrameTime, RigidFrame, SpaceSlot};
#[cfg(feature = "gpu")]
pub use gpu_rows::{
    ObjectFrame, ObjectHidden, ObjectParent, ObjectRemoteSelected, ObjectSelected, TransformRow,
};
pub use instance::{ComponentInstance, EditorObjectId};
pub use level_instances::{InternalPart, LevelInstanceMember, LevelInstanceRoot};
pub use partitions::ContentSpace;
pub use payload_catalog::{
    ContentId, PayloadCatalog, PayloadCatalogError, PayloadMutation, PayloadRef,
};
pub use sub_objects::{HandleSet, InstanceHandle, InstanceSelection, Transient};
pub use sublevels::{SubLevelActorRow, SubLevelIndex, DEFAULT_SUBLEVEL_INDEX};
pub use world_ext::{
    clear_id_namespace, follow_indexes, give_new_id, new_id_namespace_owner, next_sibling_place,
    set_id_namespace, SceneError, SceneWorldExt, SpawnObject,
};

/// Same type as [`EditorObjectId`]; the alias the editor spells it as.
pub type ObjectId = EditorObjectId;

/// What an object is structurally. What it draws, lights or simulates is its
/// components' (a mesh, a light, an emitter: each kind's plugin owns its
/// component), never a variant here, so the scene model names no kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum ObjectType {
    Empty,
    Folder,
    Camera,
    Blueprint,
}

/// Levels saved before object types were structural name a kind
/// (`{"Light": "Point"}`, `{"Mesh": "Cube"}`, `"ParticleSystem"`,
/// `"AudioSource"`): such objects load as `Empty`, their components saying
/// what they are.
impl<'de> Deserialize<'de> for ObjectType {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Name(String),
            // Never read: the map is only there so this arm takes exactly a map, as
            // tagged object types were saved; anything else stays an error.
            Tagged(#[expect(dead_code)] std::collections::BTreeMap<String, serde::de::IgnoredAny>),
        }
        Ok(match Repr::deserialize(de)? {
            Repr::Name(name) => match name.as_str() {
                "Folder" => ObjectType::Folder,
                "Camera" => ObjectType::Camera,
                "Blueprint" => ObjectType::Blueprint,
                _ => ObjectType::Empty,
            },
            Repr::Tagged(_) => ObjectType::Empty,
        })
    }
}
