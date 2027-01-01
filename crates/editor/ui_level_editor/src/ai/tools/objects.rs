//! Object tools: find, inspect, spawn, duplicate, delete, transform, rename,
//! show/hide/lock, select and rearrange the hierarchy.

use super::*;
use crate::commands::{NewObject, NewParent, TransformField, TransformOnMany};
use crate::scene_edit::clipboard::Clipboard;
use crate::scene_edit::Transform;
use engine_backend::scene::level_rules;
use std::collections::HashSet;
use std::path::Path;
use tool_registry_macros::tool;

// ── Spawning ─────────────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ComponentSpec {
    class_name: String,
    #[serde(default)]
    properties: Option<Value>,
    #[serde(default = "enabled_default")]
    enabled: bool,
}

fn enabled_default() -> bool {
    true
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SpawnSpec {
    name: String,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    parent_id: Option<String>,
    #[serde(default)]
    position: Option<[f64; 3]>,
    #[serde(default)]
    rotation: Option<[f32; 3]>,
    #[serde(default)]
    scale: Option<[f32; 3]>,
    #[serde(default)]
    visible: Option<bool>,
    #[serde(default)]
    locked: Option<bool>,
    #[serde(default)]
    components: Vec<ComponentSpec>,
}

/// The object and typed components an `AddObjectWithComponents` for `spec`
/// needs, so the object and its components are one undo step. Component
/// data is decoded here, at the tool boundary.
fn spawn_data(spec: SpawnSpec) -> Result<(SceneObjectData, Option<String>, Vec<TypedComponent>)> {
    let object_type = object_type_from_kind(spec.kind.as_deref().unwrap_or("empty"))?;
    let components = spec
        .components
        .into_iter()
        .map(|c| {
            let data = components::build_component_data(&c.class_name, c.properties.as_ref())?;
            Ok(TypedComponent {
                value: components::decode_component(&c.class_name, &data)?,
                class_name: c.class_name,
                enabled: c.enabled,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let defaults = Transform::default();
    let data = SceneObjectData {
        id: String::new(),
        name: spec.name,
        object_type,
        transform: Transform {
            position: spec.position.unwrap_or(defaults.position),
            rotation: spec.rotation.unwrap_or(defaults.rotation),
            scale: spec.scale.unwrap_or(defaults.scale),
        },
        visible: spec.visible.unwrap_or(true),
        locked: spec.locked.unwrap_or(false),
        parent: spec.parent_id.clone(),
        children: vec![],
        scene_path: String::new(),
        props: Default::default(),
        component_instances: None,
    };
    Ok((data, spec.parent_id, components))
}

fn spawn(state: &mut LevelEditorState, spec: SpawnSpec) -> Result<String> {
    if let Some(parent) = &spec.parent_id {
        require_object(state, parent)?;
    }
    let (data, parent_id, components) = spawn_data(spec)?;
    let result = execute_command(
        state,
        SceneCommand::AddObjectWithComponents {
            data,
            parent_id,
            components,
        },
    );
    result
        .affected_ids
        .into_iter()
        .next()
        .ok_or_else(|| anyhow!("Object could not be added: {}", result.no_op_reason))
}

// ── Several objects at once ──────────────────────────────────────────────────
//
// A bulk tool checks every object first and then runs one command: one undo
// step, one record for a shared session, and a call that fails changes nothing.

/// Refuse the call while no command would run.
fn require_editable(state: &mut LevelEditorState) -> Result<()> {
    if state.scene.refuses_edits() {
        bail!("Nothing was changed: the level loads, is being converted, or its regions open. Try again shortly.");
    }
    Ok(())
}

/// What an object that is added or deleted counts as for
/// [`require_shareable`]: taking it back creates it again and puts it in its
/// place among its siblings.
const CHANGES_PER_OBJECT: usize = 2;

/// A shared session sends one undo step as one operation, which holds so many
/// changes. A larger step would reach nobody or could not be undone, so the
/// call is refused.
fn require_shareable(state: &LevelEditorState, changes: usize) -> Result<()> {
    let max = engine_collaboration::ops::MAX_EDITS;
    if state.scene.collab.is_some() && changes > max {
        bail!(
            "Nothing was changed: a shared session takes at most {max} changes in one undo \
             step (an added or deleted object is {CHANGES_PER_OBJECT}) and this call makes \
             {changes}. Split it into smaller calls."
        );
    }
    Ok(())
}

/// How many objects `roots` and everything under them are to a shared session:
/// what a class generates and what a sublevel shows is not shared.
fn shared_objects(world: &World, roots: &[String]) -> usize {
    roots
        .iter()
        .filter_map(|id| world.entity_for(id))
        .map(|entity| {
            let under = world
                .descendants_of(Some(entity))
                .into_iter()
                .filter(|&it| {
                    !pulsar_class::world::is_generated_child(world, it)
                        && !engine_backend::scene::level_instances::is_member(world, it)
                })
                .count();
            1 + under
        })
        .sum()
}

/// [`target_ids`] without what a filter picked of a sublevel's content: a
/// filter cannot leave it out, and it is not this level's to change. Naming one
/// in `ids` still fails the call.
fn bulk_targets(
    world: &World,
    ids: Option<Vec<String>>,
    filter: Option<Value>,
) -> Result<Vec<String>> {
    let picked = filter.is_some();
    let mut ids = target_ids(world, ids, filter)?;
    if picked {
        ids.retain(|id| !scene_edit::objects::is_instance_member(world, id));
    }
    Ok(ids)
}

/// Each of `ids` is an object of this level's own.
fn require_own_objects(world: &World, ids: &[String]) -> Result<()> {
    for id in ids {
        if world.entity_for(id).is_none() {
            bail!("Nothing was changed: no object with id '{id}'. Use level_editor_list_objects to find ids.");
        }
        if scene_edit::objects::is_instance_member(world, id) {
            bail!("Nothing was changed: '{id}' belongs to a sublevel and is edited in the sublevel's own level.");
        }
    }
    Ok(())
}

/// [`require_own_objects`], none of them locked.
fn require_unlocked(world: &World, ids: &[String]) -> Result<()> {
    require_own_objects(world, ids)?;
    for id in ids {
        if scene_edit::objects::get_object_visibility(world, id).is_some_and(|(_, locked)| locked) {
            bail!("Nothing was changed: '{id}' is locked. Unlock it with level_editor_set_object_flags first.");
        }
    }
    Ok(())
}

/// The entries of a spawn call, every one checked.
fn new_objects(world: &World, entries: Vec<Value>) -> Result<Vec<NewObject>> {
    let mut objects: Vec<NewObject> = Vec::with_capacity(entries.len());
    for (index, entry) in entries.into_iter().enumerate() {
        let object = new_object(world, index, entry)
            .map_err(|error| anyhow!("Nothing was created: entry {index}: {error}"))?;
        objects.push(object);
    }
    // What a level holds only one of is counted over the whole call.
    let planned: Vec<(usize, level_rules::NewComponent<'_>)> = objects
        .iter()
        .enumerate()
        .flat_map(|(index, object)| {
            object.components.iter().map(move |component| {
                let value = component.value.as_ref() as &dyn std::any::Any;
                let new = level_rules::NewComponent {
                    class_name: &component.class_name,
                    value: Some(value),
                    enabled: component.enabled,
                };
                (index, new)
            })
        })
        .collect();
    let (entry_of, planned): (Vec<_>, Vec<_>) = planned.into_iter().unzip();
    if let Err(reason) = level_rules::check_new_components(world, &planned) {
        // The first entry the level cannot take.
        let at = (1..=planned.len())
            .find(|&count| level_rules::check_new_components(world, &planned[..count]).is_err())
            .and_then(|count| entry_of.get(count - 1))
            .copied()
            .unwrap_or_default();
        bail!(
            "Nothing was created: entry {at} ('{}'): {reason}",
            objects[at].data.name
        );
    }
    drop(planned);
    Ok(objects)
}

fn new_object(world: &World, index: usize, entry: Value) -> Result<NewObject> {
    let mut spec: SpawnSpec = serde_json::from_value(entry)?;
    let name = spec.name.clone();
    let named = |error: anyhow::Error| anyhow!("('{name}') {error}");
    let mut parent = None;
    if let Some(reference) = spec.parent_id.as_deref().and_then(|p| p.strip_prefix('$')) {
        let earlier = reference
            .parse::<usize>()
            .ok()
            .filter(|&earlier| earlier < index)
            .ok_or_else(|| named(anyhow!("parent ${reference} is not an earlier entry")))?;
        parent = Some(NewParent::Earlier(earlier));
        spec.parent_id = None;
    } else if let Some(id) = &spec.parent_id {
        require_own_objects(world, std::slice::from_ref(id)).map_err(named)?;
        parent = Some(NewParent::Existing(id.clone()));
    }
    let (data, _, components) = spawn_data(spec).map_err(named)?;
    scene_edit::objects::validate_transform(&data.transform).map_err(|e| named(anyhow!(e)))?;
    Ok(NewObject {
        data,
        parent,
        components,
    })
}

/// Create a new object, optionally with components, in one undoable step.
///
/// An object's appearance and behaviour come from its components. For
/// example a visible cube is an object with a `StaticMeshComponent`; a lamp
/// is an object with a `LightComponent`. Look up classes with
/// level_editor_list_component_classes and their data with
/// level_editor_describe_component_class.
///
/// # Arguments
/// * `name` - Display name.
/// * `kind` - What the object is structurally: empty (default), folder,
///   camera, blueprint. Use `folder` to group objects; a light, mesh or
///   other content is a component (`components`).
/// * `parent_id` - Parent object id; omit for a root object.
/// * `position` - `[x, y, z]` in metres. Default origin.
/// * `rotation` - Euler angles `[pitch, yaw, roll]` in degrees. Default zero.
/// * `scale` - `[x, y, z]` scale factors. Default `[1, 1, 1]`.
/// * `visible` - Default true.
/// * `locked` - Locked objects can't be picked in the viewport. Default false.
/// * `components` - Components to attach, each
///   `{"class_name": "...", "properties": {field path: value}}`. Field paths
///   come from level_editor_describe_component_class (call it first). A red
///   point light: `[{"class_name": "LightComponent", "properties":
///   {"color.color": [1.0, 0.1, 0.1, 1.0], "intensity.intensity": 2000.0}}]`.
#[tool(category = "level_editor", effect = "writes")]
pub fn level_editor_spawn_object(
    ctx: &ToolContext,
    name: String,
    kind: Option<String>,
    parent_id: Option<String>,
    position: Option<[f64; 3]>,
    rotation: Option<[f32; 3]>,
    scale: Option<[f32; 3]>,
    visible: Option<bool>,
    locked: Option<bool>,
    components: Option<Vec<Value>>,
) -> Result<Value> {
    let components = components
        .unwrap_or_default()
        .into_iter()
        .map(serde_json::from_value)
        .collect::<Result<Vec<ComponentSpec>, _>>()
        .map_err(|e| anyhow!("Invalid component entry: {e}"))?;
    let spec = SpawnSpec {
        name,
        kind,
        parent_id,
        position,
        rotation,
        scale,
        visible,
        locked,
        components,
    };
    let state_arc = edit_scene(ctx)?;
    let mut state = state_arc.write();
    let id = spawn(&mut state, spec)?;
    let world = state.scene.world();
    let object = scene_edit::objects::get_object(&world, &id).map(|o| object_summary(&world, &o));
    Ok(json!({ "created_id": id, "object": object }))
}

/// Create many objects at once (e.g. a row of props or a whole layout).
///
/// Each entry takes the same fields as level_editor_spawn_object. An entry
/// may name a parent created earlier in the same call by referring to it as
/// `"$<index>"` (e.g. `"parent_id": "$0"`). The call is one undo step. If one
/// entry is wrong, nothing is created and the error names the entry.
///
/// # Arguments
/// * `objects` - List of `{name, kind?, parent_id?, position?, rotation?,
///   scale?, visible?, locked?, components?}`.
#[tool(category = "level_editor", effect = "writes")]
pub fn level_editor_spawn_objects(ctx: &ToolContext, objects: Vec<Value>) -> Result<Value> {
    let state_arc = edit_scene(ctx)?;
    let mut state = state_arc.write();
    require_editable(&mut state)?;
    let objects = new_objects(&state.scene.world(), objects)?;
    require_shareable(&state, objects.len() * CHANGES_PER_OBJECT)?;
    let mut created = Vec::new();
    if !objects.is_empty() {
        let result = execute_command(&mut state, SceneCommand::AddObjects { objects });
        if !result.changed {
            bail!("Nothing was created: {}", result.no_op_reason);
        }
        created = result.affected_ids;
    }
    Ok(json!({
        "created_ids": created,
        "created_count": created.len(),
        "errors": [],
    }))
}

// ── Finding ──────────────────────────────────────────────────────────────────

/// List objects, optionally filtered, in hierarchy order.
///
/// # Arguments
/// * `filter` - Object filter; keys (all optional, AND-combined): ids
///   [string], name_contains (case-insensitive), kind, has_component (class
///   name), parent_id (direct children of), root_only (bool), descendants_of
///   (id; whole subtree), visible, locked.
/// * `offset` - Skip this many matches. Default 0.
/// * `limit` - Maximum results. Default 100, max 1000.
#[tool(category = "level_editor", effect = "read_only")]
pub fn level_editor_list_objects(
    ctx: &ToolContext,
    filter: Option<Value>,
    offset: Option<usize>,
    limit: Option<usize>,
) -> Result<Value> {
    let filter = ObjectFilter::parse(filter)?;
    let state_arc = open_scene(ctx)?;
    let state = state_arc.read();
    let world = state.scene.world();
    let matched = filter.select(&world);
    let offset = offset.unwrap_or(0);
    let limit = limit.unwrap_or(100).clamp(1, 1000);
    let items: Vec<Value> = matched
        .iter()
        .skip(offset)
        .take(limit)
        .map(|o| object_summary(&world, o))
        .collect();
    Ok(json!({ "total_matches": matched.len(), "offset": offset, "items": items }))
}

/// Everything about one object: transform, flags, parent/children, extra
/// properties, full component data and placed-class info.
///
/// # Arguments
/// * `id` - Object id.
#[tool(category = "level_editor", effect = "read_only")]
pub fn level_editor_get_object(ctx: &ToolContext, id: String) -> Result<Value> {
    let state_arc = open_scene(ctx)?;
    let state = state_arc.read();
    let object = require_object(&state, &id)?;
    let world = state.scene.world();
    let mut out = object_summary(&world, &object);
    out["children"] = json!(object.children);
    out["props"] = json!(object.props);
    out["components"] = Value::Array(
        scene_edit::components::get_components(&world, &id)
            .into_iter()
            .enumerate()
            .map(|(index, c)| {
                json!({ "index": index, "class_name": c.class_name, "enabled": c.enabled, "data": c.data })
            })
            .collect(),
    );
    out["is_class_instance"] = json!(scene_edit::classes::is_class_root(&world, &id));
    out["is_generated_by_class"] = json!(scene_edit::classes::is_generated_child(&world, &id));
    out["selected"] =
        json!(scene_edit::objects::get_selected_object_id(&world).as_deref() == Some(id.as_str()));
    Ok(out)
}

fn hierarchy_node(world: &World, id: &str, depth: usize, max_depth: usize) -> Value {
    let Some(object) = scene_edit::objects::get_object(world, id) else {
        return Value::Null;
    };
    let mut node = json!({
        "id": object.id,
        "name": object.name,
        "kind": object_kind(&object.object_type),
        "components": scene_edit::components::get_component_class_names(world, id),
    });
    if depth < max_depth {
        node["children"] = Value::Array(
            object
                .children
                .iter()
                .map(|child| hierarchy_node(world, child, depth + 1, max_depth))
                .collect(),
        );
    } else if !object.children.is_empty() {
        node["child_count"] = json!(object.children.len());
    }
    node
}

/// The object hierarchy as a tree (the Hierarchy panel).
///
/// # Arguments
/// * `root_id` - Start from this object; omit for the whole level.
/// * `max_depth` - Levels to expand. Default 4.
#[tool(category = "level_editor", effect = "read_only")]
pub fn level_editor_get_hierarchy(
    ctx: &ToolContext,
    root_id: Option<String>,
    max_depth: Option<usize>,
) -> Result<Value> {
    let state_arc = open_scene(ctx)?;
    let state = state_arc.read();
    let max_depth = max_depth.unwrap_or(4);
    let world = state.scene.world();
    let tree = match root_id {
        Some(id) => {
            require_object(&state, &id)?;
            vec![hierarchy_node(&world, &id, 0, max_depth)]
        }
        None => scene_edit::objects::get_root_objects(&world)
            .iter()
            .map(|o| hierarchy_node(&world, &o.id, 0, max_depth))
            .collect(),
    };
    Ok(json!({ "tree": tree }))
}

// ── Editing ──────────────────────────────────────────────────────────────────

/// Set an object's position, rotation and/or scale. Omitted fields are
/// unchanged.
///
/// # Arguments
/// * `id` - Object id.
/// * `position` - `[x, y, z]` in metres.
/// * `rotation` - Euler angles `[pitch, yaw, roll]` in degrees.
/// * `scale` - `[x, y, z]` scale factors.
#[tool(category = "level_editor", effect = "writes")]
pub fn level_editor_set_transform(
    ctx: &ToolContext,
    id: String,
    position: Option<[f64; 3]>,
    rotation: Option<[f32; 3]>,
    scale: Option<[f32; 3]>,
) -> Result<Value> {
    let state_arc = edit_scene(ctx)?;
    let mut state = state_arc.write();
    require_object(&state, &id)?;
    let result = execute_command(
        &mut state,
        SceneCommand::SetTransform {
            id,
            position,
            rotation,
            scale,
        },
    );
    Ok(command_json(&result))
}

/// Move, rotate and/or scale several objects relative to where they are
/// now (e.g. "raise all the lamps by 2 m"). If one object named or picked
/// is locked, the whole call fails and nothing moves.
///
/// # Arguments
/// * `ids` - Objects to change. Give this or `filter`.
/// * `filter` - Select objects instead (same keys as level_editor_list_objects).
/// * `translate` - `[x, y, z]` metres added to the position.
/// * `rotate` - `[pitch, yaw, roll]` degrees added to the rotation.
/// * `scale_by` - `[x, y, z]` factors multiplied into the scale.
#[tool(category = "level_editor", effect = "writes")]
pub fn level_editor_move_objects(
    ctx: &ToolContext,
    ids: Option<Vec<String>>,
    filter: Option<Value>,
    translate: Option<[f64; 3]>,
    rotate: Option<[f32; 3]>,
    scale_by: Option<[f32; 3]>,
) -> Result<Value> {
    let state_arc = edit_scene(ctx)?;
    let mut state = state_arc.write();
    require_editable(&mut state)?;
    let ids = bulk_targets(&state.scene.world(), ids, filter)?;
    require_unlocked(&state.scene.world(), &ids)?;
    // An object under another of them follows it: moving it too would apply
    // the change twice.
    let roots = scene_edit::objects::top_level(&state.scene.world(), &ids);
    let mut transforms = Vec::new();
    let mut moved = HashSet::new();
    let mut changes = 0;
    for id in &roots {
        let Some(t) = scene_edit::objects::get_object_transform(&state.scene.world(), id) else {
            continue;
        };
        let wide = |v: [f32; 3]| v.map(f64::from);
        let fields = [
            translate.map(|d| {
                let to = std::array::from_fn(|i| t.position[i] + d[i]);
                (TransformField::Position, t.position, to)
            }),
            rotate.map(|d| {
                let to = std::array::from_fn(|i| t.rotation[i] + d[i]);
                (TransformField::Rotation, wide(t.rotation), wide(to))
            }),
            scale_by.map(|f| {
                let to = std::array::from_fn(|i| t.scale[i] * f[i]);
                (TransformField::Scale, wide(t.scale), wide(to))
            }),
        ];
        for (field, from, to) in fields.into_iter().flatten() {
            let to: [f64; 3] = to;
            if !to.iter().all(|v| v.is_finite()) {
                bail!("Nothing was changed: '{id}' would get a {field:?} that is not finite.");
            }
            if from == to {
                continue;
            }
            changes += 1;
            moved.insert(id.clone());
            for axis in (0..3).filter(|&axis| from[axis] != to[axis]) {
                transforms.push(TransformOnMany {
                    ids: vec![id.clone()],
                    field,
                    axis,
                    value: to[axis],
                });
            }
        }
    }
    require_shareable(&state, changes)?;
    // Named objects that moved, themselves or with one above them.
    let changed: Vec<String> = {
        let world = state.scene.world();
        let mut seen = HashSet::new();
        ids.iter()
            .filter(|id| seen.insert(id.as_str()))
            .filter(|id| moves_with(&world, id, &moved))
            .cloned()
            .collect()
    };
    if !transforms.is_empty() {
        let result = execute_command(
            &mut state,
            SceneCommand::ApplyToMany {
                transforms,
                properties: Vec::new(),
            },
        );
        if !result.changed {
            bail!("Nothing was changed: {}", result.no_op_reason);
        }
    }
    Ok(json!({ "changed_ids": changed, "errors": [] }))
}

/// Whether `id` or an object above it is one of `moved`.
fn moves_with(world: &World, id: &str, moved: &HashSet<String>) -> bool {
    let mut at = world.entity_for(id);
    while let Some(entity) = at {
        if world
            .stable_id_of(entity)
            .is_some_and(|id| moved.contains(id))
        {
            return true;
        }
        at = world.parent_of(entity);
    }
    false
}

/// Rename an object.
///
/// # Arguments
/// * `id` - Object id.
/// * `name` - New display name.
#[tool(category = "level_editor", effect = "writes")]
pub fn level_editor_rename_object(ctx: &ToolContext, id: String, name: String) -> Result<Value> {
    let state_arc = edit_scene(ctx)?;
    let mut state = state_arc.write();
    require_object(&state, &id)?;
    Ok(command_json(&execute_command(
        &mut state,
        SceneCommand::SetName { id, name },
    )))
}

/// Show/hide and lock/unlock objects.
///
/// # Arguments
/// * `ids` - Objects to change. Give this or `filter`.
/// * `filter` - Select objects instead (same keys as level_editor_list_objects).
/// * `visible` - Show (true) or hide (false).
/// * `locked` - Lock (true) prevents picking in the viewport.
#[tool(category = "level_editor", effect = "writes")]
pub fn level_editor_set_object_flags(
    ctx: &ToolContext,
    ids: Option<Vec<String>>,
    filter: Option<Value>,
    visible: Option<bool>,
    locked: Option<bool>,
) -> Result<Value> {
    if visible.is_none() && locked.is_none() {
        bail!("Pass `visible` and/or `locked`");
    }
    let state_arc = edit_scene(ctx)?;
    let mut state = state_arc.write();
    require_editable(&mut state)?;
    let mut ids = bulk_targets(&state.scene.world(), ids, filter)?;
    require_own_objects(&state.scene.world(), &ids)?;
    let mut seen = HashSet::new();
    ids.retain(|id| seen.insert(id.clone()));
    let changes = {
        let world = state.scene.world();
        ids.iter()
            .filter_map(|id| scene_edit::objects::get_object_visibility(&world, id))
            .map(|(shown, held)| {
                usize::from(visible.is_some_and(|v| v != shown))
                    + usize::from(locked.is_some_and(|l| l != held))
            })
            .sum()
    };
    require_shareable(&state, changes)?;
    let mut changed = Vec::new();
    if !ids.is_empty() {
        let result = execute_command(
            &mut state,
            SceneCommand::SetVisibilityOnMany {
                ids,
                visible,
                locked,
            },
        );
        if !result.changed {
            bail!("Nothing was changed: {}", result.no_op_reason);
        }
        changed = result.affected_ids;
    }
    Ok(json!({ "changed_ids": changed }))
}

/// Duplicate an object (with its components; a placed class duplicates as a
/// new instance of the class).
///
/// # Arguments
/// * `id` - Object to copy.
/// * `count` - Number of copies. Default 1, max 500.
/// * `offset` - `[x, y, z]` metres between successive copies: copy n is
///   placed at the original position + n × offset. Great for rows and stacks.
#[tool(category = "level_editor", effect = "writes")]
pub fn level_editor_duplicate_object(
    ctx: &ToolContext,
    id: String,
    count: Option<usize>,
    offset: Option<[f32; 3]>,
) -> Result<Value> {
    let state_arc = edit_scene(ctx)?;
    let mut state = state_arc.write();
    require_object(&state, &id)?;
    let result = execute_command(
        &mut state,
        SceneCommand::DuplicateObject {
            source_id: id,
            count: count.unwrap_or(1).clamp(1, 500),
            position_offset: offset,
        },
    );
    Ok(command_json(&result))
}

/// Copy objects of one open level into another, with everything under them, as
/// Copy and Paste in the editor do. It is one undo step in the level that
/// receives them, which is the one `file_path` names; `from_level` is not
/// changed, and neither the user's clipboard nor the selection is. A copy goes
/// to the top level, at the same place in the world. Within one level it stays
/// under its parent and is named "<name> (Copy)". A component that the
/// receiving level cannot take a second of is left out, and `left_out` says why.
/// Both levels must be open: open one with editor_open_file.
///
/// # Arguments
/// * `from_level` - Path of the open level to copy from, absolute or relative to the project.
/// * `ids` - Objects of `from_level` to copy. Give this or `filter`.
/// * `filter` - Select objects of `from_level` instead (same keys as level_editor_list_objects).
#[tool(category = "level_editor", effect = "writes")]
pub fn level_editor_copy_objects(
    ctx: &ToolContext,
    from_level: String,
    ids: Option<Vec<String>>,
    filter: Option<Value>,
) -> Result<Value> {
    let target = edit_scene(ctx)?;
    if from_level.trim().is_empty() {
        bail!("Nothing was changed: `from_level` is the path of the level to copy from.");
    }
    let source = sessions::find_editor(Some(Path::new(&from_level)))
        .map_err(|error| anyhow!("Nothing was changed: {error}"))?;
    // A drag there is not over: its objects may go back.
    super::refuse_while_moving(&source)?;
    // Read and let go before the other level is locked: they may be one.
    let (copied, count) = {
        let state = source.read();
        if !state.scene.is_edit_mode() {
            bail!("Nothing was changed: {from_level} is being played, so its objects are where the game has them. Stop Play first.");
        }
        if state.scene.is_loading() {
            bail!("Nothing was changed: {from_level} is still loading. Try again shortly.");
        }
        let world = state.scene.world();
        let roots = copy_roots(&world, ids, filter)?;
        let count = shared_objects(&world, &roots);
        let origin = state.scene.clipboard_origin();
        (Clipboard::copy(&world, &roots, origin), count)
    };
    let Some(copied) = copied else {
        return Ok(json!({ "changed": false, "reason": "No objects to copy" }));
    };
    let mut state = target.write();
    require_editable(&mut state)?;
    require_shareable(&state, count * CHANGES_PER_OBJECT)?;
    // What the paste leaves out it says in a notice to the user.
    let earlier = state.scene.pending_notice.take();
    let result = execute_command(
        &mut state,
        SceneCommand::PasteObjects {
            clipboard: Box::new(copied),
        },
    );
    let left_out = state.scene.pending_notice.clone();
    if left_out.is_none() {
        state.scene.pending_notice = earlier;
    }
    let mut answer = command_json(&result);
    if let Some(left_out) = left_out {
        answer["left_out"] = json!(left_out);
    }
    Ok(answer)
}

/// The objects a copy takes, in the order of the hierarchy and without those
/// under another of them. A placed class's own children and a sublevel's
/// objects are not copied on their own, as for the user.
fn copy_roots(
    world: &World,
    ids: Option<Vec<String>>,
    filter: Option<Value>,
) -> Result<Vec<String>> {
    let picked = filter.is_some();
    let mut ids = bulk_targets(world, ids, filter)?;
    if picked {
        ids.retain(|id| !scene_edit::classes::is_generated_child(world, id));
    }
    require_own_objects(world, &ids)?;
    if let Some(id) = ids
        .iter()
        .find(|id| scene_edit::classes::is_generated_child(world, id))
    {
        bail!("Nothing was changed: '{id}' is part of a placed class and is copied with it. Name the placed object.");
    }
    let chosen: HashSet<&String> = ids.iter().collect();
    let in_order: Vec<String> = scene_edit::objects::get_all_objects(world)
        .into_iter()
        .map(|object| object.id)
        .filter(|id| chosen.contains(id))
        .collect();
    Ok(scene_edit::objects::top_level(world, &in_order))
}

/// Delete objects. Deleting an object also deletes everything under it. If
/// one object named or picked is locked, the whole call fails and nothing is
/// deleted.
///
/// # Arguments
/// * `ids` - Objects to delete. Give this or `filter`.
/// * `filter` - Select objects instead (same keys as level_editor_list_objects).
#[tool(category = "level_editor", effect = "destructive")]
pub fn level_editor_delete_objects(
    ctx: &ToolContext,
    ids: Option<Vec<String>>,
    filter: Option<Value>,
) -> Result<Value> {
    let state_arc = edit_scene(ctx)?;
    let mut state = state_arc.write();
    require_editable(&mut state)?;
    let ids = bulk_targets(&state.scene.world(), ids, filter)?;
    require_unlocked(&state.scene.world(), &ids)?;
    let roots = scene_edit::objects::top_level(&state.scene.world(), &ids);
    let removed = shared_objects(&state.scene.world(), &roots);
    require_shareable(&state, removed * CHANGES_PER_OBJECT)?;
    // Named again, or gone with an object above it.
    let mut listed: HashSet<&String> = roots.iter().collect();
    let covered: Vec<&String> = ids.iter().filter(|id| !listed.remove(id)).collect();
    let mut deleted = Vec::new();
    if !roots.is_empty() {
        let result = execute_command(
            &mut state,
            SceneCommand::RemoveObjects { ids: roots.clone() },
        );
        if !result.changed {
            bail!("Nothing was changed: {}", result.no_op_reason);
        }
        deleted = result.affected_ids;
    }
    Ok(json!({ "deleted_ids": deleted, "not_found_or_already_deleted": covered }))
}

/// Select an object in the editor (or clear the selection), so the user
/// sees it in the details panel and viewport gizmo.
///
/// # Arguments
/// * `id` - Object to select; omit or null to clear the selection.
#[tool(category = "level_editor", effect = "writes")]
pub fn level_editor_select_object(ctx: &ToolContext, id: Option<String>) -> Result<Value> {
    let state_arc = open_scene(ctx)?;
    // Another selection ends the drag the user holds.
    super::refuse_while_moving(&state_arc)?;
    let mut state = state_arc.write();
    if let Some(id) = &id {
        require_object(&state, id)?;
    }
    execute_command(&mut state, SceneCommand::SelectObject { id: id.clone() });
    crate::extend::follow_selection(&mut state);
    Ok(json!({ "selected_id": id }))
}

// ── Hierarchy ────────────────────────────────────────────────────────────────

/// Move an object under a new parent, or to the root.
///
/// # Arguments
/// * `id` - Object to move.
/// * `new_parent_id` - New parent's id; omit or null for the root.
#[tool(category = "level_editor", effect = "writes")]
pub fn level_editor_reparent_object(
    ctx: &ToolContext,
    id: String,
    new_parent_id: Option<String>,
) -> Result<Value> {
    let state_arc = edit_scene(ctx)?;
    let mut state = state_arc.write();
    require_object(&state, &id)?;
    if let Some(parent) = &new_parent_id {
        require_object(&state, parent)?;
        if !scene_edit::objects::can_reparent(&state.scene.world(), &id, Some(parent)) {
            bail!("Can't move '{id}' under '{parent}': that would create a cycle");
        }
    }
    let result = execute_command(
        &mut state,
        SceneCommand::ReparentObject { id, new_parent_id },
    );
    Ok(command_json(&result))
}

/// Change an object's order among its siblings in the hierarchy.
///
/// An undo step like any other edit.
///
/// # Arguments
/// * `id` - Object to move.
/// * `direction` - `up` or `down` one step, or `swap` with `target_id`.
/// * `target_id` - Sibling to swap places with (for `swap`).
#[tool(category = "level_editor", effect = "writes")]
pub fn level_editor_reorder_object(
    ctx: &ToolContext,
    id: String,
    direction: String,
    target_id: Option<String>,
) -> Result<Value> {
    let state_arc = edit_scene(ctx)?;
    let mut state = state_arc.write();
    require_object(&state, &id)?;
    // One undoable command (and, in a shared session, a replicated sibling move).
    let other = match direction.as_str() {
        "up" | "down" => crate::core::commands::object::sibling_neighbor(
            &state.scene.world(),
            &id,
            direction == "up",
        ),
        "swap" => Some(target_id.ok_or_else(|| anyhow!("`swap` needs `target_id`"))?),
        other => bail!("Unknown direction '{other}'. Use up, down or swap."),
    };
    let changed = match other {
        Some(other) => {
            execute_command(
                &mut state,
                SceneCommand::SwapSiblings {
                    id: id.clone(),
                    other,
                },
            )
            .changed
        }
        None => false,
    };
    let world = state.scene.world();
    let siblings: Vec<String> =
        match scene_edit::objects::get_object(&world, &id).and_then(|o| o.parent) {
            Some(parent) => scene_edit::objects::get_children(&world, &parent),
            None => scene_edit::objects::get_root_objects(&world)
                .into_iter()
                .map(|o| o.id)
                .collect(),
        };
    Ok(json!({ "changed": changed, "sibling_order": siblings }))
}
