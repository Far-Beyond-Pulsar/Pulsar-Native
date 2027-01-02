//! The single write path for scene commands: [`execute_command`].
//!
//! This file only dispatches and does the undo bookkeeping. What each command
//! does (label, undo scope, apply) lives in its family module, next to its
//! siblings: [`super::object`], [`super::component`], [`super::class`],
//! [`super::selection`]; plugin commands carry their own (see
//! `extend::commands::ExtensionCommand`).

use super::{class, component, object, selection, CommandResult, NewParent, SceneCommand};
use crate::scene_edit::history::{capture_history_subset, UndoLabel};
use crate::state::LevelEditorState;
use engine_backend::scene::SceneWorldExt as _;

/// What a command's undo entry is called in the Edit menu; `None` for
/// commands that leave no undo entry (selection).
fn command_label(cmd: &SceneCommand) -> Option<UndoLabel> {
    match cmd {
        SceneCommand::Extension(command) => Some(UndoLabel::Text(command.label())),
        SceneCommand::SelectObject { .. } => None,
        _ => Some(UndoLabel::Key(
            object::label(cmd)
                .or_else(|| component::label(cmd))
                .or_else(|| class::label(cmd))
                .unwrap_or("LevelEditor.Undo.Edit"),
        )),
    }
}

/// The ids of the objects whose state is captured before the command runs
/// (the undo "before" snapshot).
fn command_scope(world: &pulsar_scenedb::World, cmd: &SceneCommand) -> Vec<String> {
    if let SceneCommand::Extension(command) = cmd {
        return command.scope(world);
    }
    if let SceneCommand::SetName { id, .. } = cmd {
        // With the objects whose fields follow the new name.
        let mut scope = vec![id.clone()];
        scope.extend(crate::scene_edit::objects::rename_referrers(world, id));
        scope.dedup();
        return scope;
    }
    if let SceneCommand::RemoveObjects { ids } = cmd {
        // No object twice, and parents before children in the capture: a
        // restore spawns them in that order.
        return crate::scene_edit::objects::top_level(world, ids);
    }
    object::scope(cmd)
        .or_else(|| component::scope(cmd))
        .or_else(|| class::scope(cmd))
        .or_else(|| selection::scope(cmd))
        .unwrap_or_default()
}

/// Whether `cmd` would change a sublevel's content, or put something inside
/// it. That content is generated from its own file and rebuilt from it, so an
/// edit here would be neither saved nor undoable.
fn edits_instance_content(
    world: &pulsar_scenedb::World,
    cmd: &SceneCommand,
    scope: &[String],
) -> bool {
    if matches!(cmd, SceneCommand::SelectObject { .. }) {
        return false;
    }
    let mut destinations = Vec::new();
    if let SceneCommand::AddObjects { objects } = cmd {
        destinations.extend(objects.iter().filter_map(|object| match &object.parent {
            Some(NewParent::Existing(id)) => Some(id),
            _ => None,
        }));
    }
    destinations.extend(match cmd {
        SceneCommand::AddObject { parent_id, .. }
        | SceneCommand::AddObjectWithComponents { parent_id, .. }
        | SceneCommand::InstantiateClass { parent_id, .. }
        | SceneCommand::ReplaceWithClass { parent_id, .. } => parent_id.as_ref(),
        SceneCommand::ReparentObject { new_parent_id, .. } => new_parent_id.as_ref(),
        SceneCommand::UpdateObject { data } => data.parent.as_ref(),
        _ => None,
    });
    scope.iter().chain(destinations).any(|id| {
        world.entity_for(id).is_some_and(|entity| {
            world
                .get::<engine_backend::scene::level_instances::LevelInstanceMember>(entity)
                .is_some()
        })
    })
}

/// Run the command through the family that owns it.
fn apply_command(state: &mut LevelEditorState, cmd: SceneCommand) -> CommandResult {
    if let SceneCommand::Extension(command) = cmd {
        return command.apply(state);
    }
    let cmd = match object::apply(state, cmd) {
        Ok(result) => return result,
        Err(cmd) => cmd,
    };
    let cmd = match component::apply(state, cmd) {
        Ok(result) => return result,
        Err(cmd) => cmd,
    };
    let cmd = match class::apply(state, cmd) {
        Ok(result) => return result,
        Err(cmd) => cmd,
    };
    match selection::apply(state, cmd) {
        Ok(result) => result,
        Err(_) => {
            tracing::error!("A scene command has no executor; add it to a family module");
            CommandResult::noop("Unhandled scene command")
        }
    }
}

/// Apply `cmd` to `state`.
///
/// Mutations write the shared `SceneDb` world the Helio renderer reads every
/// frame.  `scene_revision`
/// is bumped on every mutation, causing the polling task in
/// `LevelEditorPanel` to notify the GPUI hierarchy and properties panels.
///
/// GPUI-thread callers (panel action handlers) should additionally call
/// `cx.notify()` after this returns.
///
/// Also the sole write path onto the undo stack: for
/// every variant except `SelectObject` (selection isn't undo-worthy), the
/// scene's pre-command state is captured before running `cmd` and committed
/// to `state.scene`'s undo history only if the command actually changed
/// something (`CommandResult::changed`) -- a no-op command shouldn't leave a
/// stale checkpoint an undo would just restore right back to.
///
/// While the level loads or is held (`SceneDomain::is_held`) every command but a
/// selection does nothing. So does a command that would change a sublevel's
/// content, which belongs to the sublevel's own file.
pub fn execute_command(state: &mut LevelEditorState, cmd: SceneCommand) -> CommandResult {
    execute_command_in_run(state, cmd, None)
}

/// [`execute_command`] for one change of a value being typed: the changes of
/// one `run` are one undo step.
pub(crate) fn execute_command_in_run(
    state: &mut LevelEditorState,
    cmd: SceneCommand,
    run: Option<u64>,
) -> CommandResult {
    let is_undoable = !matches!(cmd, SceneCommand::SelectObject { .. });
    if is_undoable && state.scene.refuses_edits() {
        return CommandResult::noop("The level loads, is being converted, or its regions open");
    }
    let scope = command_scope(&state.scene.world(), &cmd);
    if edits_instance_content(&state.scene.world(), &cmd, &scope) {
        return CommandResult::noop("A sublevel's objects are edited in the sublevel's own level");
    }
    let label = command_label(&cmd);
    if is_undoable {
        // A previewed pose is not the level's: take it off before capturing.
        let shared = state.scene.shared_scene();
        crate::extend::run_edit_hooks(&shared, Some(&scope));
        crate::extend::begin_recording(&shared, &scope);
    }
    let pre_state = is_undoable.then(|| capture_history_subset(&state.scene.world(), &scope));
    // A shared session learns what the command did from the objects it touches.
    let shared_before = is_undoable
        .then(|| state.scene.collab_capture(&scope))
        .flatten();

    let result = apply_command(state, cmd);
    if result.changed && is_undoable {
        state.scene.edit_count += 1;
    }

    // An edit may have added, retargeted, disabled or removed a sublevel display
    // (or copied one): bring the contents it shows up to date now, so the
    // viewport and hierarchy never show a stale level. Generated content is not
    // part of the undo snapshot below; restoring the display regenerates it.
    if result.changed {
        let mut world = state.scene.world_mut();
        if engine_backend::scene::sublevel_display::needs_level_instance_sync(&world) {
            // Never reads a file here (this is the UI thread): a level that is
            // not read yet comes from a worker, applied by the viewport's frame.
            let changed =
                engine_backend::scene::sublevel_display::sync_level_instances_deferred(&mut world);
            drop(world);
            if changed {
                state.scene.bump_revision(false);
            }
        }
    }

    // A tool may keep the edit (auto-key): then it is not the level's.
    let taken = result.changed
        && is_undoable
        && crate::extend::take_recorded(&state.scene.shared_scene(), &scope);
    if taken {
        state.scene.bump_revision(false);
    } else if result.changed {
        if let Some(pre) = pre_state {
            let mut post_scope = scope;
            for id in &result.affected_ids {
                if !post_scope.iter().any(|existing| existing == id) {
                    post_scope.push(id.clone());
                }
            }
            let post = capture_history_subset(&state.scene.world(), &post_scope);
            state.scene.commit_run_checkpoint(pre, post, label, run);
            state.scene.collab_record(shared_before, &post_scope);
        }
    }
    result
}
