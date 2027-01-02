//! Commands that create, remove, move and describe whole scene objects.
//!
//! Entry points are [`label`], [`scope`] and [`apply`]; the executor tries
//! each family module in turn and a family returns `None` / `Err(cmd)` for
//! variants it does not own. Adding an object-level command means adding one
//! arm to each of the three, next to its function below.

use super::{CommandResult, NewObject, NewParent, SceneCommand, TypedComponent};
use crate::scene_edit::SceneObjectData;
use crate::state::LevelEditorState;
use engine_backend::scene::hierarchy_transform::KeptPose;
use engine_backend::scene::level_rules;

/// Why a command with a non-finite transform did nothing
/// (`scene_edit::objects::validate_transform` refuses it; this names it for
/// the caller, since a no-op reason is static text).
const INVALID_TRANSFORM: &str =
    "Transform is not finite: position, rotation and scale must be finite numbers";

/// The Edit-menu translation key for the object commands, `None` when `cmd`
/// is not one of them.
pub(super) fn label(cmd: &SceneCommand) -> Option<&'static str> {
    Some(match cmd {
        SceneCommand::AddObject { .. }
        | SceneCommand::AddObjectWithComponents { .. }
        | SceneCommand::AddObjects { .. } => "LevelEditor.Undo.Add",
        SceneCommand::RemoveObject { .. } | SceneCommand::RemoveObjects { .. } => {
            "LevelEditor.Undo.Delete"
        }
        SceneCommand::DuplicateObject { .. } | SceneCommand::DuplicateObjects { .. } => {
            "LevelEditor.Undo.Duplicate"
        }
        SceneCommand::PasteObjects { .. } => "LevelEditor.Undo.Paste",
        SceneCommand::ReparentObject { .. } => "LevelEditor.Undo.Reparent",
        SceneCommand::SwapSiblings { .. } => "LevelEditor.Undo.Edit",
        SceneCommand::SetTransform { .. } => "LevelEditor.Undo.Move",
        SceneCommand::SetName { .. } => "LevelEditor.Undo.Rename",
        SceneCommand::SetVisibility { .. } | SceneCommand::SetVisibilityOnMany { .. } => {
            "LevelEditor.Undo.Visibility"
        }
        SceneCommand::SetPivots { .. } => "LevelEditor.Undo.SetOrigin",
        SceneCommand::UpdateObject { .. } => "LevelEditor.Undo.Edit",
        _ => return None,
    })
}

/// The objects an object command changes (captured before it runs), `None`
/// when `cmd` is not one of them.
pub(super) fn scope(cmd: &SceneCommand) -> Option<Vec<String>> {
    Some(match cmd {
        SceneCommand::AddObject { data, .. }
        | SceneCommand::AddObjectWithComponents { data, .. } => {
            // A new object has no id yet; the executor adds it from the result.
            (!data.id.is_empty())
                .then(|| data.id.clone())
                .into_iter()
                .collect()
        }
        SceneCommand::RemoveObject { id }
        | SceneCommand::ReparentObject { id, .. }
        | SceneCommand::SetTransform { id, .. }
        | SceneCommand::SetName { id, .. }
        | SceneCommand::SetVisibility { id, .. } => vec![id.clone()],
        SceneCommand::UpdateObject { data } => vec![data.id.clone()],
        SceneCommand::SwapSiblings { id, other } => vec![id.clone(), other.clone()],
        // New objects: the executor adds them from the result.
        SceneCommand::AddObjects { .. } => Vec::new(),
        SceneCommand::RemoveObjects { ids } | SceneCommand::SetVisibilityOnMany { ids, .. } => {
            ids.clone()
        }
        SceneCommand::SetPivots { entries } => entries.iter().map(|(id, _)| id.clone()).collect(),
        SceneCommand::DuplicateObject { source_id, .. } => vec![source_id.clone()],
        SceneCommand::DuplicateObjects { ids } => ids.clone(),
        // The copies are new: the executor adds them from the result.
        SceneCommand::PasteObjects { .. } => Vec::new(),
        _ => return None,
    })
}

/// Run an object command; hands `cmd` back untouched when it is not one.
pub(super) fn apply(
    state: &mut LevelEditorState,
    cmd: SceneCommand,
) -> Result<CommandResult, SceneCommand> {
    Ok(match cmd {
        SceneCommand::AddObject { data, parent_id } => add_object(state, data, parent_id),
        SceneCommand::AddObjectWithComponents {
            data,
            parent_id,
            components,
        } => add_object_with_components(state, data, parent_id, components),
        SceneCommand::AddObjects { objects } => add_objects(state, objects),
        SceneCommand::RemoveObject { id } => remove_object(state, &id),
        SceneCommand::RemoveObjects { ids } => remove_objects(state, &ids),
        SceneCommand::SetVisibilityOnMany {
            ids,
            visible,
            locked,
        } => set_visibility_on_many(state, &ids, visible, locked),
        SceneCommand::UpdateObject { data } => update_object(state, data),
        SceneCommand::ReparentObject { id, new_parent_id } => {
            reparent_object(state, &id, new_parent_id)
        }
        SceneCommand::DuplicateObject {
            source_id,
            count,
            position_offset,
        } => duplicate_object(state, &source_id, count, position_offset),
        SceneCommand::DuplicateObjects { ids } => duplicate_objects(state, &ids),
        SceneCommand::PasteObjects { clipboard } => paste_objects(state, &clipboard),
        SceneCommand::SetTransform {
            id,
            position,
            rotation,
            scale,
        } => set_transform(state, &id, position, rotation, scale),
        SceneCommand::SetName { id, name } => set_name(state, &id, name),
        SceneCommand::SetVisibility {
            id,
            visible,
            locked,
        } => set_visibility(state, &id, visible, locked),
        SceneCommand::SetPivots { entries } => set_pivots(state, &entries),
        SceneCommand::SwapSiblings { id, other } => swap_siblings(state, &id, &other),
        other => return Err(other),
    })
}

/// The sibling `id` would swap with moving one place up or down, if there is one.
pub(crate) fn sibling_neighbor(
    world: &pulsar_scenedb::World,
    id: &str,
    up: bool,
) -> Option<String> {
    let siblings = crate::scene_edit::collab::siblings_of(world, id);
    let at = siblings.iter().position(|s| s == id)?;
    let to = if up { at.checked_sub(1)? } else { at + 1 };
    siblings.get(to).cloned()
}

fn swap_siblings(state: &mut LevelEditorState, id: &str, other: &str) -> CommandResult {
    if !crate::scene_edit::objects::reorder_object_siblings(&mut state.scene.world_mut(), id, other)
    {
        return CommandResult::noop("The objects are not siblings");
    }
    state.scene.bump_revision(true);
    CommandResult::ok(vec![id.to_string(), other.to_string()])
}

fn add_object(
    state: &mut LevelEditorState,
    data: SceneObjectData,
    parent_id: Option<String>,
) -> CommandResult {
    if crate::scene_edit::objects::validate_transform(&data.transform).is_err() {
        return CommandResult::noop(INVALID_TRANSFORM);
    }
    let id = crate::scene_edit::objects::add_object(&mut state.scene.world_mut(), data, parent_id);
    if id.is_empty() {
        return CommandResult::noop("Object could not be added");
    }
    state.scene.bump_revision(true);
    CommandResult::ok(vec![id])
}

/// Adds the object and its components in one step; level rules are checked
/// before anything is written so a refused component leaves no object behind.
fn add_object_with_components(
    state: &mut LevelEditorState,
    data: SceneObjectData,
    parent_id: Option<String>,
    components: Vec<TypedComponent>,
) -> CommandResult {
    if crate::scene_edit::objects::validate_transform(&data.transform).is_err() {
        return CommandResult::noop(INVALID_TRANSFORM);
    }
    let planned: Vec<_> = components
        .iter()
        .map(|component| level_rules::NewComponent {
            class_name: &component.class_name,
            value: Some(component.value.as_ref() as &dyn std::any::Any),
            enabled: component.enabled,
        })
        .collect();
    if let Err(reason) = level_rules::check_new_components(&state.scene.world(), &planned) {
        return CommandResult::noop(reason);
    }
    drop(planned);
    let mut world = state.scene.world_mut();
    let id = crate::scene_edit::objects::add_object(&mut world, data, parent_id);
    if id.is_empty() {
        return CommandResult::noop("Object could not be added");
    }
    for component in components {
        crate::scene_edit::components::add_component_value_enabled(
            &mut world,
            &id,
            &component.class_name,
            Some(component.value),
            component.enabled,
        );
    }
    drop(world);
    state.scene.bump_revision(true);
    CommandResult::ok(vec![id])
}

/// [`add_object_with_components`] for several: everything is checked first, so
/// all are added or none.
fn add_objects(state: &mut LevelEditorState, objects: Vec<NewObject>) -> CommandResult {
    if objects.is_empty() {
        return CommandResult::noop("No objects to add");
    }
    {
        let world = state.scene.world();
        for (index, object) in objects.iter().enumerate() {
            if crate::scene_edit::objects::validate_transform(&object.data.transform).is_err() {
                return CommandResult::noop(INVALID_TRANSFORM);
            }
            let there = match &object.parent {
                None => true,
                Some(NewParent::Existing(id)) => {
                    crate::scene_edit::objects::get_object_transform(&world, id).is_some()
                }
                Some(NewParent::Earlier(earlier)) => *earlier < index,
            };
            if !there {
                return CommandResult::noop("A new object's parent is not there");
            }
        }
        let planned: Vec<_> = objects
            .iter()
            .flat_map(|object| &object.components)
            .map(|component| level_rules::NewComponent {
                class_name: &component.class_name,
                value: Some(component.value.as_ref() as &dyn std::any::Any),
                enabled: component.enabled,
            })
            .collect();
        if let Err(reason) = level_rules::check_new_components(&world, &planned) {
            return CommandResult::noop(reason);
        }
    }
    let mut created: Vec<String> = Vec::with_capacity(objects.len());
    let mut world = state.scene.world_mut();
    for object in objects {
        let parent = object.parent.and_then(|parent| match parent {
            NewParent::Existing(id) => Some(id),
            NewParent::Earlier(earlier) => created.get(earlier).cloned(),
        });
        let mut data = object.data;
        data.id = String::new();
        data.parent.clone_from(&parent);
        let id = crate::scene_edit::objects::add_object(&mut world, data, parent);
        if id.is_empty() {
            // Not reachable after the checks above; take back what was added.
            for added in &created {
                crate::scene_edit::objects::remove_object(&mut world, added);
            }
            return CommandResult::noop("Object could not be added");
        }
        for component in object.components {
            crate::scene_edit::components::add_component_value_enabled(
                &mut world,
                &id,
                &component.class_name,
                Some(component.value),
                component.enabled,
            );
        }
        created.push(id);
    }
    drop(world);
    state.scene.bump_revision(true);
    CommandResult::ok(created)
}

fn remove_objects(state: &mut LevelEditorState, ids: &[String]) -> CommandResult {
    let roots = {
        let world = state.scene.world();
        if ids
            .iter()
            .any(|id| crate::scene_edit::objects::get_object_transform(&world, id).is_none())
        {
            return CommandResult::noop("Object not found");
        }
        crate::scene_edit::objects::top_level(&world, ids)
    };
    if roots.is_empty() {
        return CommandResult::noop("No objects to delete");
    }
    let selected = crate::scene_edit::objects::get_selected_object_id(&state.scene.world());
    let mut world = state.scene.world_mut();
    for id in &roots {
        crate::scene_edit::objects::remove_object(&mut world, id);
    }
    // As `remove_object`: naming the selected object clears the selection.
    if selected.is_some_and(|selected| ids.contains(&selected)) {
        crate::scene_edit::objects::select_object(&mut world, None);
    }
    drop(world);
    state.scene.bump_revision(true);
    CommandResult::ok(roots)
}

fn set_visibility_on_many(
    state: &mut LevelEditorState,
    ids: &[String],
    visible: Option<bool>,
    locked: Option<bool>,
) -> CommandResult {
    {
        let world = state.scene.world();
        if ids
            .iter()
            .any(|id| crate::scene_edit::objects::get_object_transform(&world, id).is_none())
        {
            return CommandResult::noop("Object not found");
        }
    }
    let changed: Vec<String> = ids
        .iter()
        .flat_map(|id| set_visibility(state, id, visible, locked).affected_ids)
        .collect();
    if changed.is_empty() {
        CommandResult::noop("No visibility fields changed")
    } else {
        CommandResult::ok(changed)
    }
}

fn remove_object(state: &mut LevelEditorState, id: &str) -> CommandResult {
    let removed = crate::scene_edit::objects::remove_object(&mut state.scene.world_mut(), id);
    if removed {
        if crate::scene_edit::objects::get_selected_object_id(&state.scene.world()).as_deref()
            == Some(id)
        {
            crate::scene_edit::objects::select_object(&mut state.scene.world_mut(), None);
        }
        state.scene.bump_revision(true);
        CommandResult::ok(vec![id.to_owned()])
    } else {
        CommandResult::noop("Object not found")
    }
}

fn update_object(state: &mut LevelEditorState, data: SceneObjectData) -> CommandResult {
    let id = data.id.clone();
    if crate::scene_edit::objects::validate_transform(&data.transform).is_err() {
        return CommandResult::noop(INVALID_TRANSFORM);
    }
    if crate::scene_edit::objects::update_object(&mut state.scene.world_mut(), data) {
        state.scene.bump_revision(true);
        CommandResult::ok(vec![id])
    } else {
        CommandResult::noop("Object not found")
    }
}

/// An object cannot be sheared.
const RESHAPED_NOTICE: &str =
    "The object changed shape: its new or old parent is turned and stretched unevenly. \
     Undo, or give the parent the same scale on every axis";
const FLATTENED_NOTICE: &str = "The object cannot be seen now: its new parent has a scale of 0";

fn reparent_object(
    state: &mut LevelEditorState,
    id: &str,
    new_parent_id: Option<String>,
) -> CommandResult {
    let kept = crate::scene_edit::objects::reparent_object(
        &mut state.scene.world_mut(),
        id,
        new_parent_id,
    );
    let Some(kept) = kept else {
        return CommandResult::noop("Object not found or reparent rejected");
    };
    let notice = match kept {
        KeptPose::Whole => None,
        KeptPose::Reshaped => Some(RESHAPED_NOTICE),
        KeptPose::Flattened => Some(FLATTENED_NOTICE),
    };
    if let Some(notice) = notice {
        state.scene.pending_notice = Some(notice.to_owned());
    }
    state.scene.bump_revision(true);
    CommandResult::ok(vec![id.to_owned()])
}

fn duplicate_object(
    state: &mut LevelEditorState,
    source_id: &str,
    count: usize,
    position_offset: Option<[f32; 3]>,
) -> CommandResult {
    let src_pos = crate::scene_edit::objects::get_object(&state.scene.world(), source_id)
        .map(|o| o.transform.position);
    let mut created = Vec::new();
    for i in 0..count {
        // Results are bound before each `if let`: a scene guard
        // taken in its scrutinee would live through the block,
        // which locks the scene again.
        let duplicated =
            crate::scene_edit::objects::duplicate_object(&mut state.scene.world_mut(), source_id);
        if let Some(new_id) = duplicated {
            if let (Some(off), Some(src)) = (position_offset, src_pos) {
                let n = (i + 1) as f32;
                let copy = crate::scene_edit::objects::get_object(&state.scene.world(), &new_id);
                if let Some(mut copy) = copy {
                    copy.transform.position = [
                        src[0] + f64::from(off[0] * n),
                        src[1] + f64::from(off[1] * n),
                        src[2] + f64::from(off[2] * n),
                    ];
                    crate::scene_edit::objects::update_object(&mut state.scene.world_mut(), copy);
                }
            }
            created.push(new_id);
        } else {
            break;
        }
    }
    if created.is_empty() {
        CommandResult::noop("Source object not found")
    } else {
        state.scene.bump_revision(true);
        CommandResult::ok(created)
    }
}

fn duplicate_objects(state: &mut LevelEditorState, ids: &[String]) -> CommandResult {
    let created = crate::scene_edit::objects::duplicate_objects(&mut state.scene.world_mut(), ids);
    if created.is_empty() {
        return CommandResult::noop("Source object not found");
    }
    state.scene.bump_revision(true);
    CommandResult::ok(created)
}

fn paste_objects(
    state: &mut LevelEditorState,
    clipboard: &crate::scene_edit::clipboard::Clipboard,
) -> CommandResult {
    let target = state.scene.clipboard_origin();
    let outcome = clipboard.paste_into(&mut state.scene.world_mut(), &target);
    if let Some(notice) = outcome.notice() {
        state.scene.pending_notice = Some(notice);
    }
    if outcome.created.is_empty() {
        return CommandResult::noop("Nothing was pasted");
    }
    state.scene.bump_revision(true);
    CommandResult::ok(outcome.created)
}

fn set_transform(
    state: &mut LevelEditorState,
    id: &str,
    position: Option<[f64; 3]>,
    rotation: Option<[f32; 3]>,
    scale: Option<[f32; 3]>,
) -> CommandResult {
    // `scene_edit::objects::set_transform`, NOT `get_object`+`update_object`:
    // the old whole-object round trip triggered
    // `sync_registered_component_props_to_scene_db` -- a full
    // re-serialize/re-hydrate of every component on the object --
    // on every keystroke of a position/rotation/scale field, for a
    // change that has nothing to do with component data at all.
    if crate::scene_edit::objects::validate_transform_fields(position, rotation, scale).is_err() {
        return CommandResult::noop(INVALID_TRANSFORM);
    }
    // A shared write under the read lock: typing in a transform field never
    // waits for the frame.
    if crate::scene_edit::objects::set_transform(
        &state.scene.world(),
        id,
        position,
        rotation,
        scale,
    ) {
        state.scene.bump_revision(true);
        CommandResult::ok(vec![id.to_owned()])
    } else {
        CommandResult::noop("Object not found or no transform fields changed")
    }
}

fn set_name(state: &mut LevelEditorState, id: &str, name: String) -> CommandResult {
    if crate::scene_edit::objects::set_name(&mut state.scene.world_mut(), id, name) {
        state.scene.bump_revision(true);
        CommandResult::ok(vec![id.to_owned()])
    } else {
        CommandResult::noop("Object not found")
    }
}

fn set_visibility(
    state: &mut LevelEditorState,
    id: &str,
    visible: Option<bool>,
    locked: Option<bool>,
) -> CommandResult {
    let mut changed = false;
    if let Some(v) = visible {
        changed |= crate::scene_edit::objects::set_visible(&mut state.scene.world_mut(), id, v);
    }
    if let Some(l) = locked {
        changed |= crate::scene_edit::objects::set_locked(&mut state.scene.world_mut(), id, l);
    }
    if changed {
        state.scene.bump_revision(true);
        CommandResult::ok(vec![id.to_owned()])
    } else {
        CommandResult::noop("Object not found or no visibility fields changed")
    }
}

fn set_pivots(state: &mut LevelEditorState, entries: &[(String, [f32; 3])]) -> CommandResult {
    use engine_backend::scene::pivots::set_pivot_offset;
    use engine_backend::scene::SceneWorldExt;
    let mut changed = Vec::new();
    {
        let mut world = state.scene.world_mut();
        for (id, offset) in entries {
            if let Some(entity) = world.entity_for(id) {
                if set_pivot_offset(&mut world, entity, *offset) {
                    changed.push(id.clone());
                }
            }
        }
    }
    if changed.is_empty() {
        CommandResult::noop("No object's origin changed")
    } else {
        state.scene.bump_revision(true);
        CommandResult::ok(changed)
    }
}
