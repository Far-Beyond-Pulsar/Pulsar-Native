//! The level editor's AI tools.
//!
//! Every tool is a plain function annotated with ToolbeltRS's `#[tool]`,
//! spread over the submodules by editor area. The macro submits each one to
//! `inventory` under its module path, and [`tool_registry`] collects
//! everything under this module with `PluginToolRegistry::from_namespace` --
//! adding a tool is writing the function, nothing else.
//!
//! The tool description and per-argument docs the model sees are the
//! function's rustdoc (summary + `# Arguments`), so those docs are part of
//! the tool's contract: say what a value means, its units, and what to call
//! next.
//!
//! Tools reach the open scene through the `&ToolContext`'s `current_file`
//! (the `.level` file the call was routed for) and mutate it only through
//! `execute_command`, so every edit is undoable exactly like the user's own.

use std::path::Path;
use std::sync::{Arc, OnceLock};

use anyhow::{anyhow, bail, Result};
use plugin_editor_api::{AiToolDefinition, PluginError};
use serde::Deserialize;
use serde_json::{json, Value};
use tool_registry::{PluginToolRegistry, ToolContext, ToolRegistry};

use super::sessions;
use crate::commands::{
    execute_command, CommandResult, ComponentData, SceneCommand, TypedComponent,
};
use crate::scene_edit::{self, SceneObjectData};
use crate::LevelEditorState;
use engine_backend::scene::{ObjectType, SceneWorldExt};
use pulsar_scenedb::World;

mod classes;
mod collab;
mod components;
mod create;
mod inspect;
pub(crate) use inspect::camera_of;
pub(super) use inspect::query_camera;
mod objects;
mod scene;
mod surface;
mod view;

pub type StateArc = Arc<parking_lot::RwLock<LevelEditorState>>;

// ── Registry ─────────────────────────────────────────────────────────────────

/// The shell's tools and every enabled plugin's
/// ([`crate::extend::AiToolNamespace`]), rebuilt when the project's plugins
/// change.
fn tool_registry() -> Arc<ToolRegistry> {
    static REGISTRY: OnceLock<parking_lot::Mutex<(u64, Option<Arc<ToolRegistry>>)>> =
        OnceLock::new();
    let mut cached = REGISTRY.get_or_init(Default::default).lock();
    let generation = pulsar_plugins::generation();
    if cached.0 != generation || cached.1.is_none() {
        let mut registry = ToolRegistry::new();
        registry.merge_plugin(&PluginToolRegistry::from_namespace(module_path!()));
        for namespace in crate::extend::ai_tool_namespaces() {
            registry.merge_plugin(&PluginToolRegistry::from_namespace(namespace.namespace));
        }
        *cached = (generation, Some(Arc::new(registry)));
    }
    cached.1.clone().expect("built above")
}

fn is_level_file(file_path: &Path) -> bool {
    file_path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(crate::extend::is_level_file_name)
}

pub fn ai_tools() -> Vec<AiToolDefinition> {
    tool_registry()
        .definitions()
        .into_iter()
        .map(|def| {
            let mut ai_def =
                AiToolDefinition::new(def.name, def.description, def.parameters_schema);
            if let Some(category) = def.category {
                ai_def = ai_def.with_category(category);
            }
            if let Some(effect) = def.effect {
                ai_def = ai_def.with_effect(effect);
            }
            ai_def
        })
        .collect()
}

pub fn capabilities_for_file(file_path: &Path) -> Vec<String> {
    if !is_level_file(file_path) {
        return Vec::new();
    }
    tool_registry()
        .names()
        .into_iter()
        .map(str::to_string)
        .collect()
}

pub fn execute_ai_tool(
    file_path: &Path,
    tool_name: &str,
    tool_args: Value,
) -> Result<Value, PluginError> {
    let ctx = ToolContext::new().with_current_file(file_path);
    tool_registry()
        .execute(tool_name, tool_args, &ctx)
        .map_err(|err| PluginError::Other {
            message: err.to_string(),
        })
}

// ── Scene access ─────────────────────────────────────────────────────────────

/// The live editor the call is for. Tools only ever act on this in-memory
/// state -- what the user sees -- never on the level file; the file path in
/// the context just picks among open editors (see `sessions::find_editor`).
pub fn open_scene(ctx: &ToolContext) -> Result<StateArc> {
    sessions::find_editor(ctx.current_file.as_deref()).map_err(|e| anyhow!(e))
}

/// Like [`open_scene`], for tools that change the level. Refused while
/// Play-In-Editor runs: stopping Play restores the pre-Play level, so an edit
/// made now would silently vanish, and a save would write the game's
/// runtime state into the level file. Refused too in a copy that may only be
/// looked at or is out of sync, and while a person is moving something
/// ([`refuse_while_moving`]).
pub fn edit_scene(ctx: &ToolContext) -> Result<StateArc> {
    let state = open_scene(ctx)?;
    if !state.read().scene.is_edit_mode() {
        bail!(
            "Play-In-Editor is running; the level can't be edited or saved until Play stops. \
             Stop it with level_editor_play_control {{\"action\": \"stop\"}} or ask the user to."
        );
    }
    if state.read().scene.is_out_of_sync() {
        let sync = state.read().scene.sync;
        if sync.is_synced() && sync.is_view_only() {
            bail!(
                "The host of this session lets this editor look at the project but not change \
                 it, so the level can't be edited or saved. Ask the user to have the host allow \
                 editing."
            );
        }
        bail!(
            "This copy of a multi-user project is not synced with its session, so the level \
             can't be edited or saved. Ask the user to connect to the session again."
        );
    }
    refuse_while_moving(&state)?;
    Ok(state)
}

/// Refused while a person is moving something in a viewport or making a brush
/// stroke: their release records the move as one undo step from where it
/// started. Asked once, before the call reads the level, so a move that begins
/// while the call runs is not seen.
fn refuse_while_moving(state: &StateArc) -> Result<()> {
    let moving = crate::state::moving::person_moving(&state.read());
    if let Some(moving) = moving {
        bail!(
            "The user is {}, so nothing was changed. Try again in a moment.",
            moving.describe()
        );
    }
    Ok(())
}

pub fn command_json(result: &CommandResult) -> Value {
    if result.changed {
        json!({ "changed": true, "affected_ids": result.affected_ids })
    } else {
        json!({ "changed": false, "reason": result.no_op_reason })
    }
}

pub fn require_object(state: &LevelEditorState, id: &str) -> Result<SceneObjectData> {
    scene_edit::objects::get_object(&state.scene.world(), id).ok_or_else(|| {
        anyhow!("No object with id '{id}'. Use level_editor_list_objects to find ids.")
    })
}

// ── Object kinds ─────────────────────────────────────────────────────────────

/// Object kinds are structural; what an object draws or lights is its
/// components (a `LightComponent`, a `StaticMeshComponent`), which a spawn
/// lists.
const KINDS: &str = "empty, folder, camera, blueprint";

fn object_type_from_kind(kind: &str) -> Result<ObjectType> {
    Ok(match kind {
        "empty" => ObjectType::Empty,
        "folder" => ObjectType::Folder,
        "camera" => ObjectType::Camera,
        "blueprint" => ObjectType::Blueprint,
        other => bail!(
            "Unknown kind '{other}'. Valid kinds: {KINDS}; a light, mesh or other content is a component in `components`"
        ),
    })
}

fn object_kind(object_type: &ObjectType) -> &'static str {
    match object_type {
        ObjectType::Empty => "empty",
        ObjectType::Folder => "folder",
        ObjectType::Camera => "camera",
        ObjectType::Blueprint => "blueprint",
    }
}

// ── Views ────────────────────────────────────────────────────────────────────

/// Compact description of an object: enough to pick it out and place it.
fn object_summary(world: &World, object: &SceneObjectData) -> Value {
    json!({
        "id": object.id,
        "name": object.name,
        "kind": object_kind(&object.object_type),
        "parent_id": object.parent,
        "child_count": object.children.len(),
        "position": object.transform.position,
        "rotation": object.transform.rotation,
        "scale": object.transform.scale,
        "visible": object.visible,
        "locked": object.locked,
        "components": scene_edit::components::get_component_class_names(world, &object.id),
    })
}

// ── Filters ──────────────────────────────────────────────────────────────────

/// Object selector shared by the list and bulk tools. Fields are AND-combined.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ObjectFilter {
    ids: Option<Vec<String>>,
    name_contains: Option<String>,
    kind: Option<String>,
    has_component: Option<String>,
    parent_id: Option<String>,
    root_only: Option<bool>,
    descendants_of: Option<String>,
    visible: Option<bool>,
    locked: Option<bool>,
}

const FILTER_DOC: &str = "keys (all optional, AND-combined): ids [string], name_contains (case-insensitive), kind, has_component (class name), parent_id (direct children of), root_only (bool), descendants_of (id; whole subtree), visible, locked";

impl ObjectFilter {
    fn parse(value: Option<Value>) -> Result<Self> {
        match value {
            None => Ok(Self::default()),
            Some(value) => serde_json::from_value(value)
                .map_err(|e| anyhow!("Invalid filter ({e}). Filter {FILTER_DOC}")),
        }
    }

    fn matches(&self, world: &World, object: &SceneObjectData) -> bool {
        if self
            .ids
            .as_ref()
            .is_some_and(|ids| !ids.contains(&object.id))
        {
            return false;
        }
        if let Some(needle) = &self.name_contains {
            if !object.name.to_lowercase().contains(&needle.to_lowercase()) {
                return false;
            }
        }
        if self
            .kind
            .as_deref()
            .is_some_and(|k| k != object_kind(&object.object_type))
        {
            return false;
        }
        if let Some(class) = &self.has_component {
            if !scene_edit::components::get_component_class_names(world, &object.id).contains(class)
            {
                return false;
            }
        }
        if self
            .parent_id
            .as_ref()
            .is_some_and(|p| object.parent.as_ref() != Some(p))
        {
            return false;
        }
        if self.root_only == Some(true) && object.parent.is_some() {
            return false;
        }
        if let Some(ancestor) = &self.descendants_of {
            if !is_descendant(world, &object.id, ancestor) {
                return false;
            }
        }
        if self.visible.is_some_and(|v| v != object.visible) {
            return false;
        }
        if self.locked.is_some_and(|l| l != object.locked) {
            return false;
        }
        true
    }

    /// Every object matching the filter, in hierarchy order.
    fn select(&self, world: &World) -> Vec<SceneObjectData> {
        scene_edit::objects::get_all_objects(world)
            .into_iter()
            .filter(|object| self.matches(world, object))
            .collect()
    }
}

fn is_descendant(world: &World, id: &str, ancestor: &str) -> bool {
    let mut current = scene_edit::objects::get_object(world, id).and_then(|o| o.parent);
    while let Some(parent) = current {
        if parent == ancestor {
            return true;
        }
        current = scene_edit::objects::get_object(world, &parent).and_then(|o| o.parent);
    }
    false
}

/// Ids from an explicit list or a filter; exactly one must be given.
fn target_ids(
    world: &World,
    ids: Option<Vec<String>>,
    filter: Option<Value>,
) -> Result<Vec<String>> {
    match (ids, filter) {
        (Some(ids), None) => Ok(ids),
        (None, Some(filter)) => Ok(ObjectFilter::parse(Some(filter))?
            .select(world)
            .into_iter()
            .map(|o| o.id)
            .collect()),
        (Some(_), Some(_)) => bail!("Pass either `ids` or `filter`, not both"),
        (None, None) => bail!("Pass `ids` or `filter` to choose the objects"),
    }
}

// ── JSON helpers ─────────────────────────────────────────────────────────────

/// Human description of a JSON value's shape, as the field listings show it.
fn json_type(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Bool(_) => "boolean".into(),
        Value::Number(_) => "number".into(),
        Value::String(_) => "string".into(),
        Value::Array(items) if !items.is_empty() && items.iter().all(Value::is_number) => {
            format!("array of {} numbers", items.len())
        }
        Value::Array(_) => "array".into(),
        Value::Object(_) => "group".into(),
    }
}

fn join_path(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_string()
    } else {
        format!("{path}.{key}")
    }
}

/// Every leaf field of `data` as `{path, type, value}`, with dotted paths
/// (`color.color`) -- the exact keys a patch may use.
fn field_paths(data: &Value) -> Vec<Value> {
    fn walk(value: &Value, path: String, out: &mut Vec<Value>) {
        match value {
            Value::Object(map) if !map.is_empty() => {
                for (key, child) in map {
                    walk(child, join_path(&path, key), out);
                }
            }
            leaf => out.push(json!({ "path": path, "type": json_type(leaf), "value": leaf })),
        }
    }
    let mut out = Vec::new();
    walk(data, String::new(), &mut out);
    out
}

/// `path (type)` for each field directly under `group`, for error messages.
fn describe_fields(group: &serde_json::Map<String, Value>, path: &str) -> String {
    group
        .iter()
        .map(|(key, value)| format!("{} ({})", join_path(path, key), json_type(value)))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Apply a patch to component data, checking it against the data's shape.
///
/// Keys may be dotted paths (`"color.color"`) or nested objects
/// (`{"color": {"color": ...}}`); both reach the same field. Unknown fields,
/// replacing a whole group with a value, and `null` are rejected with an
/// error naming the path and the fields that exist there -- so a wrong guess
/// comes back to the model as the correction, not as an opaque serde error.
fn apply_patch(target: &mut Value, patch: &Value) -> Result<()> {
    let Value::Object(patch) = patch else {
        bail!("`properties` must be a JSON object of field paths, e.g. {{\"color.color\": [1.0, 0.5, 0.2, 1.0]}}");
    };
    for (key, value) in patch {
        // `"a.b.c": v` is `{"a": {"b": {"c": v}}}`.
        let parts: Vec<&str> = key.split('.').collect();
        let nested = parts[1..]
            .iter()
            .rev()
            .fold(value.clone(), |inner, part| json!({ *part: inner }));
        apply_at(target, &nested, parts[0], "")?;
    }
    Ok(())
}

fn apply_at(target: &mut Value, value: &Value, key: &str, parent: &str) -> Result<()> {
    let path = join_path(parent, key);
    let Value::Object(group) = target else {
        bail!(
            "`{parent}` is a {}, not a group; it has no field `{key}`",
            json_type(target)
        );
    };
    if !group.contains_key(key) {
        if group.is_empty() {
            // No known shape (e.g. a class without JSON support): accept as is.
            group.insert(key.to_string(), value.clone());
            return Ok(());
        }
        let here = if parent.is_empty() {
            "top level"
        } else {
            parent
        };
        bail!(
            "Unknown field `{path}`. Fields at {here}: {}",
            describe_fields(group, parent)
        );
    }
    let current = group.get_mut(key).expect("checked above");
    match (current, value) {
        (_, Value::Null) => bail!(
            "`{path}`: null is not a value. To reset a field use level_editor_revert_component_property."
        ),
        (current @ Value::Object(_), Value::Object(patch)) => {
            for (child_key, child_value) in patch {
                apply_at(current, child_value, child_key, &path)?;
            }
            Ok(())
        }
        (Value::Object(children), value) => {
            // The classic mistake: `"color": [..]` where `color` is a group.
            let hint = children
                .iter()
                .find(|(_, child)| json_type(child) == json_type(value))
                .map(|(child_key, _)| {
                    let suggestion = join_path(&path, child_key);
                    format!(" Did you mean `{suggestion}`? e.g. {{\"{suggestion}\": {value}}}")
                })
                .unwrap_or_default();
            bail!(
                "`{path}` is a group of fields, not a single value; set a field inside it.{hint} \
                 Fields in `{path}`: {}",
                describe_fields(children, &path)
            )
        }
        (current, value) => {
            if json_type(current).starts_with("array of") && json_type(current) != json_type(value) {
                bail!(
                    "`{path}` must be an {} (current value {current}), got {value}",
                    json_type(current)
                );
            }
            *current = value.clone();
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::moving::ViewportPointer;
    use engine_backend::subsystems::render::SelectionMove;

    #[test]
    fn every_tool_is_collected_with_an_object_schema() {
        let definitions = ai_tools();
        assert!(definitions.len() >= 30, "only {} tools", definitions.len());
        for def in &definitions {
            assert!(def.name.starts_with("level_editor_"), "{}", def.name);
            assert!(
                !def.description.is_empty(),
                "{} has no description",
                def.name
            );
            assert_eq!(def.parameters_json_schema["type"], "object", "{}", def.name);
            assert!(
                def.parameters_json_schema["properties"]
                    .get("ctx")
                    .is_none(),
                "{} exposes its context",
                def.name
            );
        }
    }

    #[test]
    fn vectors_are_three_number_arrays() {
        let def = ai_tools()
            .into_iter()
            .find(|d| d.name == "level_editor_set_transform")
            .unwrap();
        let position = &def.parameters_json_schema["properties"]["position"];
        assert_eq!(position["type"], "array");
        assert_eq!(position["maxItems"], 3);
        assert!(position["description"].as_str().is_some());
    }

    #[test]
    fn capabilities_only_for_level_files() {
        assert!(!capabilities_for_file(Path::new("a.level")).is_empty());
        assert!(capabilities_for_file(Path::new("a.rs")).is_empty());
    }

    fn light_like() -> Value {
        json!({
            "color": { "color": [1.0, 1.0, 1.0, 1.0], "use_temperature": false },
            "intensity": { "intensity": 1000.0, "intensity_units": "Lumens" },
        })
    }

    #[test]
    fn patch_accepts_nested_and_dotted_paths() {
        let mut data = light_like();
        apply_patch(&mut data, &json!({ "intensity": { "intensity": 5 } })).unwrap();
        apply_patch(&mut data, &json!({ "color.color": [1.0, 0.5, 0.2, 1.0] })).unwrap();
        assert_eq!(data["intensity"]["intensity"], 5);
        assert_eq!(data["color"]["color"], json!([1.0, 0.5, 0.2, 1.0]));
        assert_eq!(data["color"]["use_temperature"], false);
    }

    #[test]
    fn replacing_a_group_suggests_the_field() {
        // The mistake a model made in practice.
        let err = apply_patch(&mut light_like(), &json!({ "color": [1, 0.8, 0.6, 1] }))
            .unwrap_err()
            .to_string();
        assert!(err.contains("`color` is a group"), "{err}");
        assert!(err.contains("Did you mean `color.color`"), "{err}");
    }

    #[test]
    fn unknown_fields_and_wrong_lengths_are_named() {
        let err = apply_patch(&mut light_like(), &json!({ "colour.color": [1, 1, 1, 1] }))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("Unknown field `colour`") && err.contains("color (group)"),
            "{err}"
        );

        let err = apply_patch(&mut light_like(), &json!({ "color.color": [1, 0, 0] }))
            .unwrap_err()
            .to_string();
        assert!(err.contains("array of 4 numbers"), "{err}");

        assert!(apply_patch(&mut light_like(), &json!({ "color.color": null })).is_err());
    }

    #[test]
    fn field_paths_list_every_leaf() {
        let paths: Vec<String> = field_paths(&light_like())
            .iter()
            .map(|f| {
                format!(
                    "{} {}",
                    f["path"].as_str().unwrap(),
                    f["type"].as_str().unwrap()
                )
            })
            .collect();
        assert!(
            paths.contains(&"color.color array of 4 numbers".to_string()),
            "{paths:?}"
        );
        assert!(
            paths.contains(&"intensity.intensity number".to_string()),
            "{paths:?}"
        );
    }

    /// Drives the tools the way the chat does: through `execute_ai_tool`
    /// with a level path, against a scene registered as open.
    #[test]
    fn tools_edit_an_open_level_undoably() {
        let dir = std::env::temp_dir().join(format!("le_ai_tools_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let level = dir.join("test.level");
        std::fs::write(&level, "{}").unwrap();
        let _registry = sessions::registry_lock();
        let state = open_editor(Some(&level));
        let call = |tool: &str, args: Value| {
            execute_ai_tool(&level, tool, args).unwrap_or_else(|e| panic!("{tool}: {e}"))
        };

        // Spawn an object with a component in one call, patching nested data.
        let spawned = call(
            "level_editor_spawn_object",
            json!({
                "name": "Lamp",
                "position": [1.0, 2.0, 3.0],
                "components": [{
                    "class_name": "LightComponent",
                    "properties": { "intensity": { "intensity": 1234.0 } },
                }],
            }),
        );
        let id = spawned["created_id"].as_str().unwrap().to_string();
        assert_eq!(
            spawned["object"]["kind"], "empty",
            "a lamp is its component"
        );
        assert_eq!(spawned["object"]["position"], json!([1.0, 2.0, 3.0]));

        let components = call("level_editor_get_components", json!({ "id": id }));
        assert_eq!(components["components"][0]["class_name"], "LightComponent");
        assert_eq!(
            components["components"][0]["data"]["intensity"]["intensity"],
            1234.0
        );

        // Edit a nested field by class name.
        let edited = call(
            "level_editor_set_component_properties",
            json!({ "id": id, "class_name": "LightComponent", "properties": { "intensity": { "intensity": 50.0 } } }),
        );
        assert_eq!(edited["changed"], true);
        let components = call("level_editor_get_components", json!({ "id": id }));
        assert_eq!(
            components["components"][0]["data"]["intensity"]["intensity"],
            50.0
        );

        // Data the class can't take is rejected, not dropped.
        let bad = execute_ai_tool(
            &level,
            "level_editor_set_component_properties",
            json!({ "id": id, "component_index": 0, "properties": { "intensity": { "intensity": "bright" } } }),
        );
        assert!(bad.is_err());

        // Relative moves, duplication with offsets, filters.
        call(
            "level_editor_move_objects",
            json!({ "ids": [id], "translate": [0.0, 1.0, 0.0] }),
        );
        let dupes = call(
            "level_editor_duplicate_object",
            json!({ "id": id, "count": 2, "offset": [5.0, 0.0, 0.0] }),
        );
        assert_eq!(dupes["affected_ids"].as_array().unwrap().len(), 2);
        let listed = call(
            "level_editor_list_objects",
            json!({ "filter": { "has_component": "LightComponent" } }),
        );
        assert_eq!(listed["total_matches"], 3);

        // Undo walks back the duplicate, then the component edit.
        call("level_editor_undo", json!({ "steps": 2 }));
        let listed = call("level_editor_list_objects", json!({}));
        assert_eq!(listed["total_matches"], 1);
        assert_eq!(listed["items"][0]["position"], json!([1.0, 2.0, 3.0]));
        assert!(state.read().scene.pending_selection_sync);

        // Component structure edits.
        call(
            "level_editor_duplicate_component",
            json!({ "id": id, "component_index": 0 }),
        );
        let disabled = call(
            "level_editor_set_component_enabled",
            json!({ "id": id, "component_index": 1, "enabled": false }),
        );
        assert_eq!(disabled["components"][1]["enabled"], false);
        call(
            "level_editor_remove_component",
            json!({ "id": id, "component_index": 1 }),
        );
        let components = call("level_editor_get_components", json!({ "id": id }));
        assert_eq!(components["components"].as_array().unwrap().len(), 1);

        // Deletion. (The spline tools are the splines plugin's:
        // `installed_plugins`' `tests/level_editor.rs`.)
        call(
            "level_editor_delete_objects",
            json!({ "filter": { "root_only": true } }),
        );
        assert_eq!(
            call("level_editor_query_scene", json!({}))["object_count"],
            0
        );

        sessions::unregister_editor(&state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── Several objects at once ──────────────────────────────────────────

    /// An editor with an open level, and the tools called on it.
    struct Bulk {
        state: StateArc,
        level: std::path::PathBuf,
        _dir: tempfile::TempDir,
        _registry: std::sync::MutexGuard<'static, ()>,
    }

    impl Bulk {
        fn new() -> Self {
            let registry = sessions::registry_lock();
            let dir = tempfile::tempdir().unwrap();
            let level = dir.path().join("Bulk.level");
            std::fs::write(&level, "{}").unwrap();
            let state = open_editor(Some(&level));
            Self {
                state,
                level,
                _dir: dir,
                _registry: registry,
            }
        }

        fn call(&self, tool: &str, args: Value) -> Value {
            execute_ai_tool(&self.level, tool, args).unwrap_or_else(|e| panic!("{tool}: {e}"))
        }

        fn refused(&self, tool: &str, args: Value) -> String {
            match execute_ai_tool(&self.level, tool, args) {
                Ok(answer) => panic!("{tool} went through: {answer}"),
                Err(error) => error.to_string(),
            }
        }

        /// A parent with a child, and three roots after it:
        /// `[parent, child, a, b, c]`.
        fn family(&self) -> [String; 5] {
            let made = self.call(
                "level_editor_spawn_objects",
                json!({ "objects": [
                    { "name": "Parent", "position": [1.0, 0.0, 0.0] },
                    { "name": "Child", "parent_id": "$0", "position": [0.0, 2.0, 0.0] },
                    { "name": "A" },
                    { "name": "B" },
                    { "name": "C" },
                ] }),
            );
            std::array::from_fn(|i| made["created_ids"][i].as_str().unwrap().to_string())
        }

        /// Everything a step could change: each object with its place.
        fn level_now(&self) -> Vec<(String, Value)> {
            let state = self.state.read();
            let world = state.scene.world();
            let mut all: Vec<_> = scene_edit::objects::get_all_objects(&world)
                .into_iter()
                .map(|o| {
                    let mut summary = object_summary(&world, &o);
                    summary["siblings"] = json!(scene_edit::collab::siblings_of(&world, &o.id));
                    (o.id, summary)
                })
                .collect();
            all.sort_by(|a, b| a.0.cmp(&b.0));
            all
        }

        fn selected(&self) -> Vec<String> {
            scene_edit::objects::selected_object_ids(&self.state.read().scene.world())
        }

        fn undo(&self) {
            assert!(self.state.write().scene.undo());
        }

        fn redo(&self) {
            assert!(self.state.write().scene.redo());
        }

        /// `tool` changes the level as one step: one undo puts everything
        /// back and one redo does it again. Returns the tool's answer.
        fn one_step(&self, tool: &str, args: Value) -> Value {
            let before = self.level_now();
            let answer = self.call(tool, args);
            let after = self.level_now();
            assert_ne!(before, after, "{tool} changed nothing");
            self.undo();
            assert_eq!(self.level_now(), before, "undo of {tool}");
            self.redo();
            assert_eq!(self.level_now(), after, "redo of {tool}");
            answer
        }
    }

    impl Drop for Bulk {
        fn drop(&mut self) {
            sessions::unregister_editor(&self.state);
        }
    }

    #[test]
    fn a_copy_from_another_level_is_one_undo_step() {
        let bulk = Bulk::new();
        let from = bulk._dir.path().join("From.level");
        std::fs::write(&from, "{}").unwrap();
        let source = open_editor(Some(&from));
        let spawned = execute_ai_tool(
            &from,
            "level_editor_spawn_objects",
            json!({ "objects": [
                { "name": "Town", "position": [1.0, 0.0, 0.0] },
                { "name": "House", "parent_id": "$0", "position": [0.0, 2.0, 0.0] },
            ] }),
        )
        .unwrap();
        let house = spawned["created_ids"][1].clone();

        // The child alone: it arrives at the top, where it was in the world.
        let named = from.to_string_lossy().into_owned();
        let call = json!({ "from_level": named, "ids": [house] });
        let answer = bulk.one_step("level_editor_copy_objects", call.clone());
        assert_eq!(answer["changed"], true, "{answer}");
        assert_eq!(answer["affected_ids"].as_array().unwrap().len(), 1);
        let copy = bulk.level_now().pop().unwrap().1;
        assert_eq!(copy["name"], "House");
        assert_eq!(copy["parent_id"], Value::Null);
        assert_eq!(copy["position"], json!([1.0, 2.0, 0.0]));
        assert_eq!(
            scene_edit::objects::get_all_objects(&source.read().scene.world()).len(),
            2
        );
        assert!(!scene_edit::clipboard::has_content());

        // The game's objects are not the level's.
        source.write().scene.enter_play_mode();
        let error = bulk.refused("level_editor_copy_objects", call);
        assert!(error.contains("is being played"), "{error}");

        sessions::unregister_editor(&source);
    }

    #[test]
    fn a_copy_that_cannot_be_made_changes_nothing() {
        let bulk = Bulk::new();
        let [parent, ..] = bulk.family();
        let level = bulk.level.to_string_lossy().into_owned();
        let before = bulk.level_now();

        let error = bulk.refused(
            "level_editor_copy_objects",
            json!({ "from_level": "Closed.level", "ids": [parent] }),
        );
        assert!(error.contains("is not open"), "{error}");
        let error = bulk.refused(
            "level_editor_copy_objects",
            json!({ "from_level": level, "ids": [parent, "gone"] }),
        );
        assert!(error.contains("no object with id 'gone'"), "{error}");
        let none = bulk.call(
            "level_editor_copy_objects",
            json!({ "from_level": level, "filter": { "name_contains": "nobody" } }),
        );
        assert_eq!(none["changed"], false);
        bulk.state.write().scene.enter_play_mode();
        let error = bulk.refused(
            "level_editor_copy_objects",
            json!({ "from_level": level, "ids": [parent] }),
        );
        assert!(error.contains("Play-In-Editor is running"), "{error}");
        assert_eq!(bulk.level_now(), before);
    }

    #[test]
    fn a_bulk_spawn_is_one_undo_step() {
        let bulk = Bulk::new();
        let [parent, child, ..] = bulk.family();
        let all = bulk.level_now();
        assert_eq!(all.len(), 5);
        bulk.undo();
        assert!(bulk.level_now().is_empty());
        assert!(!bulk.state.read().scene.can_undo(), "it was one step");
        bulk.redo();
        assert_eq!(bulk.level_now(), all);
        let object = bulk.call("level_editor_get_object", json!({ "id": child }));
        assert_eq!(object["parent_id"], json!(parent));
    }

    #[test]
    fn a_bulk_move_moves_a_child_with_its_parent_only_once() {
        let bulk = Bulk::new();
        let [parent, child, a, ..] = bulk.family();
        let answer = bulk.one_step(
            "level_editor_move_objects",
            json!({
                "ids": [child, parent, a, a],
                "translate": [0.0, 0.0, 3.0],
                "scale_by": [2.0, 2.0, 2.0],
            }),
        );
        assert_eq!(answer["changed_ids"], json!([child, parent, a]));
        assert_eq!(answer["errors"], json!([]));
        let get = |id: &str| bulk.call("level_editor_get_object", json!({ "id": id }));
        assert_eq!(get(&parent)["position"], json!([1.0, 0.0, 3.0]));
        assert_eq!(get(&a)["position"], json!([0.0, 0.0, 3.0]), "named twice");
        assert_eq!(get(&a)["scale"], json!([2.0, 2.0, 2.0]));
        // Its own transform is as it was: it follows its parent.
        assert_eq!(get(&child)["position"], json!([0.0, 2.0, 0.0]));
        assert_eq!(get(&child)["scale"], json!([1.0, 1.0, 1.0]));
    }

    #[test]
    fn a_bulk_flag_change_is_one_undo_step() {
        let bulk = Bulk::new();
        let [parent, child, a, ..] = bulk.family();
        let answer = bulk.one_step(
            "level_editor_set_object_flags",
            json!({ "ids": [parent, child, a], "visible": false, "locked": true }),
        );
        assert_eq!(answer["changed_ids"], json!([parent, child, a]));
        // Locked objects can be unlocked again.
        bulk.one_step(
            "level_editor_set_object_flags",
            json!({ "filter": { "locked": true }, "locked": false }),
        );
    }

    #[test]
    fn a_bulk_delete_is_one_undo_step_that_brings_back_order_and_selection() {
        let bulk = Bulk::new();
        let [parent, child, a, b, c] = bulk.family();
        {
            let state = bulk.state.write();
            scene_edit::objects::select_objects(
                &mut state.scene.world_mut(),
                &[a.clone(), child.clone()],
            );
        }
        let before = bulk.level_now();
        // The child before its parent, and not the last root.
        let answer = bulk.call(
            "level_editor_delete_objects",
            json!({ "ids": [child, a, parent] }),
        );
        assert_eq!(answer["deleted_ids"], json!([a, parent]));
        assert_eq!(answer["not_found_or_already_deleted"], json!([child]));
        let after = bulk.level_now();
        assert_eq!(
            after.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>(),
            {
                let mut left = vec![b.clone(), c.clone()];
                left.sort();
                left
            }
        );
        assert!(bulk.selected().is_empty());
        bulk.undo();
        assert_eq!(bulk.level_now(), before);
        assert_eq!(bulk.selected(), [a.clone(), child.clone()]);
        bulk.redo();
        assert_eq!(bulk.level_now(), after);
        assert!(bulk.selected().is_empty());
        bulk.undo();
        assert_eq!(bulk.level_now(), before);
    }

    /// A person's own selection is left alone by a step that did not change
    /// it, also after undo and redo saw other selections.
    #[test]
    fn undo_and_redo_of_a_move_leave_the_selection_alone() {
        let bulk = Bulk::new();
        let [_, _, a, b, _] = bulk.family();
        let select = |id: &String| {
            let state = bulk.state.write();
            scene_edit::objects::select_objects(
                &mut state.scene.world_mut(),
                std::slice::from_ref(id),
            );
        };
        select(&a);
        bulk.call(
            "level_editor_move_objects",
            json!({ "ids": [a], "translate": [1.0, 0.0, 0.0] }),
        );
        select(&b);
        bulk.undo();
        assert_eq!(bulk.selected(), [b.clone()]);
        select(&a);
        bulk.redo();
        assert_eq!(bulk.selected(), [a.clone()]);
        select(&b);
        bulk.undo();
        assert_eq!(bulk.selected(), [b.clone()]);
    }

    #[test]
    fn a_bulk_call_with_a_wrong_object_changes_nothing() {
        let bulk = Bulk::new();
        let [parent, child, a, ..] = bulk.family();
        bulk.call(
            "level_editor_set_object_flags",
            json!({ "ids": [a], "locked": true }),
        );
        let before = bulk.level_now();
        let undo_all_but_the_setup = |bulk: &Bulk| {
            assert_eq!(bulk.level_now(), before);
            // The two setup steps and no more.
            bulk.undo();
            bulk.undo();
            assert!(!bulk.state.read().scene.can_undo());
            bulk.redo();
            bulk.redo();
        };

        // The last entry is wrong in each way.
        for (entry, says) in [
            (json!({ "name": "X", "parent_id": "nobody" }), "nobody"),
            (
                json!({ "name": "X", "parent_id": "$1" }),
                "not an earlier entry",
            ),
            (json!({ "name": "X", "kind": "teapot" }), "teapot"),
            (
                json!({ "name": "X", "components": [{ "class_name": "Nonsense" }] }),
                "Nonsense",
            ),
        ] {
            let error = bulk.refused(
                "level_editor_spawn_objects",
                json!({ "objects": [{ "name": "Fine" }, entry] }),
            );
            assert!(error.contains("entry 1") && error.contains(says), "{error}");
        }
        for (tool, extra) in [
            (
                "level_editor_move_objects",
                json!({ "translate": [1.0, 0.0, 0.0] }),
            ),
            ("level_editor_delete_objects", json!({})),
            ("level_editor_set_object_flags", json!({ "visible": false })),
        ] {
            let mut args = extra.clone();
            args["ids"] = json!([parent, "nobody", child]);
            let error = bulk.refused(tool, args);
            assert!(error.contains("nobody"), "{tool}: {error}");
        }
        for (tool, args) in [
            (
                "level_editor_move_objects",
                json!({ "ids": [parent, a], "translate": [1.0, 0.0, 0.0] }),
            ),
            ("level_editor_delete_objects", json!({ "ids": [parent, a] })),
        ] {
            let error = bulk.refused(tool, args);
            assert!(
                error.contains(&a) && error.contains("locked"),
                "{tool}: {error}"
            );
        }
        undo_all_but_the_setup(&bulk);
    }

    /// A connection nobody is at the other end of.
    struct NoOne;

    impl crate::core::collab::HostWire for NoOne {
        fn accept(&mut self) -> Vec<::collab::host::ConnId> {
            Vec::new()
        }
        fn recv(&mut self, _: ::collab::host::ConnId, _: &mut Vec<Vec<u8>>) {}
        fn send(&mut self, _: ::collab::host::ConnId, _: ::collab::Lane, _: &[u8]) {}
        fn closed(&mut self) -> Vec<::collab::host::ConnId> {
            Vec::new()
        }
        fn kick(&mut self, _: ::collab::host::ConnId) {}
    }

    #[test]
    fn a_shared_session_refuses_a_bulk_call_larger_than_one_operation() {
        let bulk = Bulk::new();
        {
            let mut state = bulk.state.write();
            let session = crate::core::collab::LevelCollab::host(
                state.scene.live_scene(),
                "maps/bulk.level",
                "tok",
                Box::new(NoOne),
            );
            state.scene.collab = Some(Arc::new(parking_lot::Mutex::new(session)));
            let mut session = state.scene.collab.as_ref().unwrap().lock();
            session.pump();
        }
        // An added or deleted object counts twice.
        let max = engine_collaboration::ops::MAX_EDITS / 2;
        let objects = |count: usize| json!({ "objects": vec![json!({ "name": "O" }); count] });
        let error = bulk.refused("level_editor_spawn_objects", objects(max + 1));
        assert!(error.contains("Split it"), "{error}");
        assert!(bulk.level_now().is_empty());
        // The largest calls that go through can be undone and redone.
        let count = || bulk.level_now().len();
        bulk.call("level_editor_spawn_objects", objects(max));
        assert_eq!(count(), max);
        bulk.undo();
        assert_eq!(count(), 0);
        bulk.redo();
        assert_eq!(count(), max);
        bulk.call("level_editor_delete_objects", json!({ "filter": {} }));
        assert_eq!(count(), 0);
        bulk.undo();
        assert_eq!(count(), max);
        bulk.redo();
        assert_eq!(count(), 0);
        bulk.undo();
        assert_eq!(count(), max);
        // One more object than fits is refused, deleted as added.
        bulk.call("level_editor_spawn_objects", objects(1));
        let error = bulk.refused("level_editor_delete_objects", json!({ "filter": {} }));
        assert!(error.contains("Split it"), "{error}");
        assert_eq!(count(), max + 1);
    }

    /// A registered editor showing `level` (`None`: a never-saved level).
    fn open_editor(level: Option<&Path>) -> StateArc {
        let state: StateArc = Arc::new(parking_lot::RwLock::new(LevelEditorState::new()));
        state.write().scene.current_scene = level.map(Path::to_path_buf);
        sessions::register_editor(&state);
        state
    }

    #[test]
    fn a_level_open_twice_resolves_to_the_editor_on_screen() {
        let _registry = sessions::registry_lock();
        let dir = tempfile::tempdir().unwrap();
        let level = dir.path().join("Hangar.level");
        std::fs::write(&level, "{}").unwrap();
        let first = open_editor(Some(&level));
        let second = open_editor(Some(&level));
        let found = |path: Option<&Path>| sessions::find_editor(path).unwrap();

        for visible in [&second, &first, &second] {
            sessions::mark_shown(visible);
            assert!(Arc::ptr_eq(&found(Some(&level)), visible));
            // One level open is not a choice, however many editors show it.
            assert!(Arc::ptr_eq(&found(None), visible));
        }

        // Two levels are a choice, whichever is on screen.
        let other = open_editor(Some(&dir.path().join("Other.level")));
        sessions::mark_shown(&other);
        assert!(sessions::find_editor(None).is_err());
        assert!(Arc::ptr_eq(&found(Some(&level)), &second));

        for state in [&first, &second, &other] {
            sessions::unregister_editor(state);
        }
    }

    #[test]
    fn calls_reach_the_live_editor_not_the_file() {
        let _registry = sessions::registry_lock();
        let dir = std::env::temp_dir().join(format!("le_ai_route_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a.level"), dir.join("b.level"));
        std::fs::write(&a, "{}").unwrap();
        std::fs::write(&b, "{}").unwrap();
        let spawn = |path: &Path| {
            execute_ai_tool(
                path,
                "level_editor_spawn_object",
                json!({ "name": "Crate" }),
            )
        };

        // A never-saved level is reachable by naming no file.
        let unsaved = open_editor(None);
        spawn(Path::new("")).unwrap();
        // A name no editor shows is not it.
        assert!(spawn(Path::new("untitled.level"))
            .unwrap_err()
            .to_string()
            .contains("not open"));
        assert_eq!(
            scene_edit::objects::get_all_objects(&unsaved.read().scene.world()).len(),
            1
        );
        // A real level that isn't open is not silently redirected.
        assert!(spawn(&a).unwrap_err().to_string().contains("not open"));

        // With several open, the path picks the editor showing it.
        let editor_a = open_editor(Some(&a));
        spawn(&a).unwrap();
        assert_eq!(
            scene_edit::objects::get_all_objects(&editor_a.read().scene.world()).len(),
            1
        );
        assert!(spawn(Path::new(""))
            .unwrap_err()
            .to_string()
            .contains("Several levels"));

        // The file on disk is never written by an edit.
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "{}");

        // Play-In-Editor: reads work, edits and saves are refused.
        editor_a.write().scene.enter_play_mode();
        assert!(execute_ai_tool(&a, "level_editor_query_scene", json!({})).is_ok());
        let refused = spawn(&a).unwrap_err().to_string();
        assert!(refused.contains("Play-In-Editor is running"), "{refused}");
        assert!(execute_ai_tool(&a, "level_editor_save_scene", json!({})).is_err());
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "{}");

        sessions::unregister_editor(&unsaved);
        sessions::unregister_editor(&editor_a);
        // Dropped editors are gone.
        assert!(spawn(&b)
            .unwrap_err()
            .to_string()
            .contains("No level is open"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    thread_local! {
        /// Whether the test's brush stroke, on this thread, is in progress.
        static STROKE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    pulsar_plugins::inventory::submit! {
        crate::extend::Interaction {
            origin: pulsar_plugins::engine_origin!(),
            id: "test.stroke",
            in_progress: |_| STROKE.get(),
            finish: |_, _| {},
        }
    }

    /// A viewport of `state` that is on screen in the active window, and what
    /// its renderer says it is moving.
    fn viewport(state: &StateArc) -> (Arc<ViewportPointer>, SelectionMove) {
        let moving = SelectionMove::default();
        let viewport = ViewportPointer::new(moving.clone());
        viewport.set_window_active(true);
        state.write().pointers.add_viewport(&viewport);
        (viewport, moving)
    }

    /// Spawning is refused as the person is `doing` something.
    fn assert_refused(level: &Path, doing: &str) {
        let error = execute_ai_tool(level, "level_editor_spawn_object", json!({ "name": "No" }))
            .unwrap_err()
            .to_string();
        assert!(error.contains(doing), "{error}");
        assert!(error.contains("nothing was changed"), "{error}");
    }

    fn assert_allowed(level: &Path) {
        execute_ai_tool(level, "level_editor_spawn_object", json!({ "name": "Yes" })).unwrap();
    }

    fn object_count(state: &StateArc) -> usize {
        scene_edit::objects::get_all_objects(&state.read().scene.world()).len()
    }

    #[test]
    fn nothing_is_edited_while_a_gizmo_is_dragged_in_any_viewport() {
        let _registry = sessions::registry_lock();
        let level = Path::new(""); // the only open level
        let state = open_editor(None);
        let (_first, first_move) = viewport(&state);
        let (second, second_move) = viewport(&state);
        assert_allowed(level);

        for moving in [&first_move, &second_move] {
            moving.publish(true);
            assert_refused(level, "moving the selection");
            for tool in [
                "level_editor_undo",
                "level_editor_redo",
                "level_editor_save_scene",
            ] {
                let error = execute_ai_tool(level, tool, json!({})).unwrap_err();
                assert!(
                    error.to_string().contains("moving the selection"),
                    "{error}"
                );
            }
            // What would end the drag is refused; reading and the camera are not.
            for (tool, args) in [
                ("level_editor_select_object", json!({})),
                (
                    "level_editor_set_view_options",
                    json!({ "transform_tool": "rotate" }),
                ),
            ] {
                assert!(execute_ai_tool(level, tool, args).is_err(), "{tool}");
            }
            execute_ai_tool(level, "level_editor_query_scene", json!({})).unwrap();
            execute_ai_tool(
                level,
                "level_editor_set_view_options",
                json!({ "show_grid": false }),
            )
            .unwrap();
            moving.publish(false);
        }
        assert_eq!(object_count(&state), 1);
        assert_allowed(level);

        // A release that is lost leaves the renderer holding the drag. Nobody
        // holds the pointer in a hidden viewport, a window in the background
        // or a closed viewport.
        second_move.publish(true);
        second.set_shown(false);
        assert_allowed(level);
        second.set_shown(true);
        second.set_window_active(false);
        assert_allowed(level);
        second.set_window_active(true);
        assert_refused(level, "moving the selection");
        drop(second);
        assert_allowed(level);

        sessions::unregister_editor(&state);
    }

    #[test]
    fn nothing_is_edited_while_a_tool_holds_the_press() {
        let _registry = sessions::registry_lock();
        let level = Path::new(""); // the only open level
        let state = open_editor(None);
        let (viewport, _) = viewport(&state);

        viewport.set_tool_held(true);
        assert_refused(level, "using a tool");
        viewport.set_tool_held(false);
        assert_allowed(level);

        // A release lost to another program, or to a hidden tab.
        viewport.set_tool_held(true);
        viewport.set_window_active(false);
        viewport.set_window_active(true);
        assert_allowed(level);
        viewport.set_tool_held(true);
        viewport.set_shown(false);
        viewport.set_shown(true);
        assert_allowed(level);

        sessions::unregister_editor(&state);
    }

    #[test]
    fn nothing_is_copied_or_framed_while_a_person_drags() {
        let bulk = Bulk::new();
        let [parent, ..] = bulk.family();
        let from = bulk._dir.path().join("Held.level");
        std::fs::write(&from, "{}").unwrap();
        let source = open_editor(Some(&from));
        let copy = json!({ "from_level": from.to_string_lossy(), "ids": [] });

        // Held in the level that is copied from.
        let (held, _) = viewport(&source);
        held.set_tool_held(true);
        let error = bulk.refused("level_editor_copy_objects", copy.clone());
        assert!(error.contains("using a tool"), "{error}");
        held.set_tool_held(false);

        // Held in the level the call is for.
        let (held, _) = viewport(&bulk.state);
        held.set_tool_held(true);
        for (tool, args) in [
            ("level_editor_copy_objects", copy),
            ("level_editor_frame_object", json!({ "id": parent })),
        ] {
            let error = bulk.refused(tool, args);
            assert!(error.contains("using a tool"), "{error}");
        }

        sessions::unregister_editor(&source);
    }

    #[test]
    fn nothing_is_edited_during_a_brush_stroke() {
        let _registry = sessions::registry_lock();
        let level = Path::new(""); // the only open level
        let state = open_editor(None);
        let (viewport, _) = viewport(&state);

        viewport.set_tool_held(true);
        STROKE.set(true);
        assert_refused(level, "making a brush stroke");
        assert!(execute_ai_tool(level, "level_editor_undo", json!({})).is_err());
        // Released, with the last samples still to land.
        viewport.set_tool_held(false);
        assert_refused(level, "making a brush stroke");
        STROKE.set(false);
        assert_allowed(level);

        // A release lost to another program, with the plugin's stroke left open.
        viewport.set_tool_held(true);
        STROKE.set(true);
        viewport.set_window_active(false);
        viewport.set_window_active(true);
        assert_allowed(level);
        STROKE.set(false);

        sessions::unregister_editor(&state);
    }

    #[test]
    fn unopened_level_is_a_clear_error() {
        let _registry = sessions::registry_lock();
        let err = execute_ai_tool(
            Path::new("definitely/not/open.level"),
            "level_editor_query_scene",
            json!({}),
        )
        .unwrap_err();
        assert!(err.to_string().contains("No level is open"), "{err}");
    }
}
