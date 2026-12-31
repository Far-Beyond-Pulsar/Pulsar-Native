//! Commands that place class instances and edit their overrides.
//!
//! A class instance is an object built from a class definition on disk;
//! its variables and component slots can be overridden per instance
//! and reverted back to the class default. Entry points are [`label`],
//! [`scope`] and [`apply`].

use super::{CommandResult, SceneCommand};
use crate::state::LevelEditorState;

/// The Edit-menu translation key for the class commands, `None` when `cmd`
/// is not one of them.
pub(super) fn label(cmd: &SceneCommand) -> Option<&'static str> {
    Some(match cmd {
        SceneCommand::InstantiateClass { .. } => "LevelEditor.Undo.Add",
        SceneCommand::ReplaceWithClass { .. } => "LevelEditor.Undo.CreateClass",
        SceneCommand::SetClassVariable { .. }
        | SceneCommand::RevertClassSlot { .. }
        | SceneCommand::MoveClassOverride { .. }
        | SceneCommand::ResetClassOverrides { .. } => "LevelEditor.Undo.Edit",
        _ => return None,
    })
}

/// The objects a class command changes (captured before it runs), `None`
/// when `cmd` is not one of them.
pub(super) fn scope(cmd: &SceneCommand) -> Option<Vec<String>> {
    Some(match cmd {
        SceneCommand::SetClassVariable { id, .. }
        | SceneCommand::RevertClassSlot { id, .. }
        | SceneCommand::MoveClassOverride { id, .. }
        | SceneCommand::ResetClassOverrides { id } => vec![id.clone()],
        // Placed objects are captured after the command, from its result.
        SceneCommand::InstantiateClass { .. } => Vec::new(),
        SceneCommand::ReplaceWithClass { ids, .. } => ids.clone(),
        _ => return None,
    })
}

/// Run a class command; hands `cmd` back untouched when it is not one.
pub(super) fn apply(
    state: &mut LevelEditorState,
    cmd: SceneCommand,
) -> Result<CommandResult, SceneCommand> {
    Ok(match cmd {
        SceneCommand::InstantiateClass {
            class_dir,
            transform,
            parent_id,
        } => instantiate_class(state, &class_dir, &transform, parent_id.as_deref()),
        SceneCommand::SetClassVariable { id, name, value } => {
            set_class_variable(state, &id, &name, value.as_ref())
        }
        SceneCommand::RevertClassSlot { id, slot_id, path } => {
            revert_class_slot(state, &id, &slot_id, path.as_deref())
        }
        SceneCommand::MoveClassOverride { id, place, target } => {
            let moved = crate::scene_edit::classes::move_override(
                &mut state.scene.world_mut(),
                &id,
                &place,
                &target,
            );
            if moved {
                state.scene.bump_revision(true);
                CommandResult::ok(vec![id])
            } else {
                CommandResult::noop("The value does not fit there, or something has one already")
            }
        }
        SceneCommand::ResetClassOverrides { id } => reset_class_overrides(state, &id),
        SceneCommand::ReplaceWithClass {
            ids,
            template,
            transform,
            parent_id,
        } => replace_with_class(state, &ids, &template, &transform, parent_id.as_deref()),
        other => return Err(other),
    })
}

fn instantiate_class(
    state: &mut LevelEditorState,
    class_dir: &std::path::Path,
    transform: &crate::scene_edit::Transform,
    parent_id: Option<&str>,
) -> CommandResult {
    let placed = crate::scene_edit::classes::instantiate_class_dir(
        &mut state.scene.world_mut(),
        class_dir,
        transform,
        parent_id,
    );
    match placed {
        Ok(ids) => {
            state.scene.bump_revision(true);
            CommandResult::ok(ids)
        }
        Err(error) => {
            tracing::error!("Could not place class: {error}");
            CommandResult::noop("Class could not be placed")
        }
    }
}

fn replace_with_class(
    state: &mut LevelEditorState,
    ids: &[String],
    template: &std::sync::Arc<pulsar_class::ClassTemplate>,
    transform: &crate::scene_edit::Transform,
    parent_id: Option<&str>,
) -> CommandResult {
    let placed = crate::scene_edit::new_class::replace_with_instance(
        &mut state.scene.world_mut(),
        ids,
        template,
        transform,
        parent_id,
    );
    let Some(placed) = placed else {
        return CommandResult::noop("The objects could not be replaced");
    };
    state.scene.select_object(placed.first().cloned());
    state.scene.bump_revision(true);
    CommandResult::ok(placed)
}

fn set_class_variable(
    state: &mut LevelEditorState,
    id: &str,
    name: &str,
    value: Option<&serde_json::Value>,
) -> CommandResult {
    let changed = match value {
        Some(value) => {
            // Its own statement, so the world is released before the fallback
            // takes it again.
            let built = crate::scene_edit::classes::set_variable_built(
                &mut state.scene.world_mut(),
                id,
                name,
                value.clone(),
            );
            match built {
                Some(changed) => changed,
                None => {
                    let registry = crate::scene_edit::classes::project_registry();
                    crate::scene_edit::classes::set_variable(
                        &mut state.scene.world_mut(),
                        id,
                        name,
                        value.clone(),
                        &registry,
                    )
                }
            }
        }
        None => {
            let registry = crate::scene_edit::classes::project_registry();
            crate::scene_edit::classes::revert_variable(
                &mut state.scene.world_mut(),
                id,
                name,
                &registry,
            )
        }
    };
    if changed {
        state.scene.bump_revision(true);
        CommandResult::ok(vec![id.to_owned()])
    } else {
        CommandResult::noop("Not a class instance, or nothing to revert")
    }
}

fn revert_class_slot(
    state: &mut LevelEditorState,
    id: &str,
    slot_id: &str,
    path: Option<&str>,
) -> CommandResult {
    // Its own statement, so the world is released before the fallback takes
    // it again.
    let built = crate::scene_edit::classes::revert_slot_built(
        &mut state.scene.world_mut(),
        id,
        slot_id,
        path,
    );
    let changed = match built {
        Some(changed) => changed,
        None => {
            let registry = crate::scene_edit::classes::project_registry();
            crate::scene_edit::classes::revert_slot(
                &mut state.scene.world_mut(),
                id,
                slot_id,
                path,
                &registry,
            )
        }
    };
    if changed {
        state.scene.bump_revision(true);
        CommandResult::ok(vec![id.to_owned()])
    } else {
        CommandResult::noop("Not a class instance, or nothing to revert")
    }
}

fn reset_class_overrides(state: &mut LevelEditorState, id: &str) -> CommandResult {
    use crate::scene_edit::classes;
    let built = classes::reset_overrides_built(&mut state.scene.world_mut(), id);
    if let Some(changed) = built {
        return if changed {
            state.scene.bump_revision(true);
            CommandResult::ok(vec![id.to_owned()])
        } else {
            CommandResult::noop("Nothing overridden")
        };
    }
    // Never built: its class may be in the project all the same.
    let registry = classes::project_registry();
    let Some(view) = classes::class_instance_view(&state.scene.world(), id, &registry) else {
        return CommandResult::noop("Not a class instance");
    };
    let mut changed = false;
    {
        let mut world = state.scene.world_mut();
        for var in view.variables.iter().filter(|v| v.overridden) {
            changed |= classes::revert_variable(&mut world, id, &var.name, &registry);
        }
        for slot in view
            .slots
            .iter()
            .filter(|s| s.removed || !s.overridden.is_empty())
        {
            changed |= classes::revert_slot(&mut world, id, &slot.slot_id, None, &registry);
        }
    }
    if changed {
        state.scene.bump_revision(true);
        CommandResult::ok(vec![id.to_owned()])
    } else {
        CommandResult::noop("Nothing overridden")
    }
}
