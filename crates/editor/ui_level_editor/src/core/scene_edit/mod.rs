//! Editor scene operations, written directly against the SceneDB world.
//!
//! There is no store or facade here: the scene is a `pulsar_scenedb::SceneDb`
//! shared with the renderer (see [`engine_backend::scene::SharedScene`]) and every
//! function in this module takes the `World` it should read or edit. Callers
//! hold the lock, so a whole edit is one lock scope and nothing here can
//! deadlock by re-entering it.
//!
//! | Module | What |
//! |--------|------|
//! | [`objects`] | object queries, creation/removal, hierarchy, name/visibility/transform edits |
//! | [`components`] | attach/remove/enable/reorder component instances, live property edits |
//! | [`level_io`] | `.level` file save/load |
//! | `one_file` | what the file of a level in one file held, for its next save |
//! | `outside` | following what another program changed in a level's files |
//! | [`history`] | undo/redo snapshots (editor-owned; SceneDB has no undo) |
//! | [`classes`] | placed class instances: placement, rebuild, overrides, revert |
//! | `framing` | where the camera goes to look at an object |
//! | [`sky`] | the level's one sky (its `AtmosphereComponent`), for World Settings |
//!
//! Every attached component is its own entity holding its typed value.
//! JSON is used only at boundaries: persistence,
//! history, tools, and the payload of a class this build does not register.

use crate::world_settings_data::WorldSettingsData;
use engine_backend::ComponentInstance;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

pub mod apply_class;
pub(crate) mod arrival;
pub(crate) mod bounds;
pub mod classes;
pub mod clipboard;
pub mod collab;
pub mod components;
pub mod create;
pub(crate) mod framing;
pub mod history;
mod left_out;
pub mod level_io;
pub mod new_class;
pub mod objects;
pub(crate) mod one_file;
pub mod origin;
pub(crate) mod outside;
pub mod split_files;
pub(crate) mod view_aids;

#[cfg(test)]
mod default_level;
#[cfg(test)]
mod tests;

pub use engine_backend::scene::{ObjectId, ObjectType};
pub use history::{SceneHistoryDelta, SceneHistorySnapshot};

// ── Transform ─────────────────────────────────────────────────────────────

/// Editor transform: position, Euler rotation (degrees), and scale. The same
/// values the world stores in `engine_backend::scene::Transform`
/// (`engine_backend::scene::TransformValue`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Transform {
    /// f64: an object on a planet keeps its millimetres.
    pub position: [f64; 3],
    pub rotation: [f32; 3],
    pub scale: [f32; 3],
}

impl Default for Transform {
    fn default() -> Self {
        Self {
            position: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0],
            scale: [1.0, 1.0, 1.0],
        }
    }
}

impl From<engine_backend::scene::TransformValue> for Transform {
    fn from(t: engine_backend::scene::TransformValue) -> Self {
        Self {
            position: t.position,
            rotation: t.rotation,
            scale: t.scale,
        }
    }
}

impl From<&Transform> for engine_backend::scene::TransformValue {
    fn from(t: &Transform) -> Self {
        Self {
            position: t.position,
            rotation: t.rotation,
            scale: t.scale,
        }
    }
}

// ── SceneObjectData ────────────────────────────────────────────────────────

/// Value copy of one scene object, the shape editor panels and commands pass
/// around. Produced by [`objects::get_object`] / [`objects::get_all_objects`]
/// and consumed by [`objects::add_object`] / [`objects::update_object`]; the
/// world remains the only place the data lives.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SceneObjectData {
    pub id: ObjectId,
    pub name: String,
    pub object_type: ObjectType,
    pub transform: Transform,
    pub visible: bool,
    pub locked: bool,
    /// Parent object ID (`None` = root level).
    pub parent: Option<ObjectId>,
    /// Direct children (filled in on read, ignored on write).
    #[serde(default)]
    pub children: Vec<ObjectId>,
    #[serde(default)]
    pub scene_path: String,
    /// Type-specific properties that round-trip through the level file.
    /// Lights: `"color_r"`, `"color_g"`, `"color_b"`, `"intensity"`, `"range"`.
    ///
    /// This does **not** contain `__component_instances`. Component data flows
    /// exclusively through the [`components`] functions.
    #[serde(default, serialize_with = "in_order")]
    pub props: HashMap<String, Value>,
    /// Inline component instances of an object being added (older v2
    /// level files and add-object callers). Read models leave it `None`:
    /// the attached instances are read through [`components`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component_instances: Option<Value>,
}

/// A map with its keys in order, those in its values too: what did not change is
/// the same text in every save, and version control shows only what did.
fn in_order<T: Serialize, S: serde::Serializer>(
    map: &HashMap<String, T>,
    to: S,
) -> Result<S::Ok, S::Error> {
    let entries: Result<BTreeMap<_, _>, _> = map
        .iter()
        .map(|(key, value)| Ok((key, level_files::sorted(&serde_json::to_value(value)?))))
        .collect();
    let entries: BTreeMap<_, _> =
        entries.map_err(|error: serde_json::Error| serde::ser::Error::custom(error))?;
    entries.serialize(to)
}

// ── Level File Format ──────────────────────────────────────────────────────

/// JSON level file (version 2.x).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LevelFile {
    pub version: String,
    pub objects: Vec<SceneObjectData>,
    /// Reflection component instances keyed by object id.
    #[serde(default, serialize_with = "in_order")]
    pub components: HashMap<ObjectId, Vec<ComponentInstance>>,
    /// Legacy per-object Blueprint class bindings keyed by StableId.
    ///
    /// Retired by `ClassInstance`: loading migrates each entry to a
    /// `ClassInstance` on the bound object (overrides become
    /// `variable_overrides`) and saving no longer writes migrated entries.
    /// Only entries one `ClassInstance` per object cannot express (a second
    /// class on the same object) are carried over from the file on disk.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub blueprint_bindings: pulsar_scene::BlueprintBindings,
    #[serde(default)]
    pub metadata: LevelMetadata,
    /// Per-level simulation and gameplay settings. Missing values in older
    /// files use [`WorldSettingsData::default`].
    #[serde(default)]
    pub world_settings: WorldSettingsData,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editor: Option<LevelEditorFileState>,
}

/// Who wrote the file and when. Only describes it, so a level written by hand
/// or by a tool opens without any of it; saving fills it in.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LevelMetadata {
    pub created: String,
    pub modified: String,
    pub editor_version: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LevelEditorFileState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera: Option<LevelEditorCameraState>,
    /// The plugins' editor data, each under its key
    /// ([`crate::extend::EditorData`]). A key no enabled plugin reads is kept
    /// as it was.
    #[serde(flatten)]
    pub plugins: std::collections::BTreeMap<String, serde_json::Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LevelEditorCameraState {
    pub position: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
}

// ── Blueprint helpers ──────────────────────────────────────────────────────

/// Extract the legacy script asset path for a Blueprint object (a class
/// directory, which `objects::add_object` turns into a `ClassInstance`).
///
/// Checks `component_instances[ScriptComponent].data.script_asset` first
/// (modern path), falls back to the legacy `props["__component_instances"]`
/// array, and finally the flat `props["script_asset"]`. Returns an empty
/// string if none are present (the user will fill it in via the properties panel).
fn find_script_path(props: &HashMap<String, Value>, component_instances: Option<&Value>) -> String {
    // Helper: find ScriptComponent data in a component-instances array.
    fn find_in(arr: &[Value]) -> Option<&str> {
        arr.iter()
            .find(|inst| inst.get("class_name").and_then(|v| v.as_str()) == Some("ScriptComponent"))
            .and_then(|inst| inst.get("data"))
            .and_then(|data| data.get("script_asset"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
    }

    // 1. Dedicated field (modern).
    if let Some(arr) = component_instances.and_then(|v| v.as_array()) {
        if let Some(path) = find_in(arr) {
            return path.to_string();
        }
    }

    // 2. Legacy __component_instances inside props (older scene files).
    if let Some(arr) = props
        .get("__component_instances")
        .and_then(|v| v.as_array())
    {
        if let Some(path) = find_in(arr) {
            return path.to_string();
        }
    }

    // 3. Flat prop fallback.
    props
        .get("script_asset")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}
