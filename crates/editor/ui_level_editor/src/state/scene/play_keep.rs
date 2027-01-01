//! What a person keeps from a Play.
//!
//! Stop puts the level back as it was. Before that, a person can keep the
//! changes of the selected objects: they are captured as they are at that
//! moment and applied after the restore, as one undo step.
//!
//! The level's undo history is put aside for the Play, so that what is edited
//! during it cannot be undone into the level afterwards. World Settings are
//! not put back by Stop, so the steps that changed them during the Play join
//! the history again.

use std::collections::{BTreeMap, HashSet};

use engine_backend::scene::SceneWorldExt as _;
use plugin_editor_api::undo::{lock, History};
use pulsar_scenedb::{Entity, World};

use super::{SceneDomain, SceneEdit, MAX_UNDO_HISTORY};
use crate::scene_edit;
use crate::scene_edit::history::{capture_history_subset, SceneHistorySnapshot, UndoLabel};

/// What a Play set aside and what it keeps.
#[derive(Default)]
pub(super) struct PlayKeep {
    /// The level's history, and the level it belongs to.
    history: Option<(u64, History<SceneEdit>)>,
    /// The objects that were there when Play began.
    authored: HashSet<Entity>,
    /// Object id to the object as the person saw it when they kept it.
    kept: BTreeMap<String, SceneHistorySnapshot>,
}

impl SceneDomain {
    pub(super) fn begin_play_keep(&mut self, authored: HashSet<Entity>) {
        let aside = std::mem::replace(
            &mut *lock(&self.history),
            History::with_capacity(MAX_UNDO_HISTORY),
        );
        *self.play_keep.lock() = PlayKeep {
            history: Some((self.level_epoch, aside)),
            authored,
            kept: BTreeMap::new(),
        };
    }

    /// Keep the changes of the selected objects, as they are now, when Play
    /// stops. Says what will happen in [`Self::pending_notice`].
    pub fn keep_play_changes(&mut self) {
        let notice = match self.capture_kept() {
            Ok(0) => "Nothing is kept: select objects that were in the level when Play began."
                .to_string(),
            Ok(1) => "Stop will keep the changes of 1 object.".to_string(),
            Ok(count) => format!("Stop will keep the changes of {count} objects."),
            Err(why) => why.to_string(),
        };
        self.pending_notice = Some(notice);
    }

    fn capture_kept(&mut self) -> Result<usize, &'static str> {
        if !self.is_play_mode() {
            return Err("Changes are kept from a Play: start one first.");
        }
        if self.collab.is_some() {
            return Err("Changes cannot be kept from a Play in a shared session yet.");
        }
        let captured: Vec<_> = {
            let keep = self.play_keep.lock();
            let world = self.world();
            world
                .selection()
                .into_iter()
                .filter_map(|entity| {
                    let id = world.stable_id_of(entity)?;
                    // A placed class is kept whole, by its root.
                    let root = scene_edit::classes::class_root_of(&world, id).unwrap_or(entity);
                    let id = world.stable_id_of(root)?.to_string();
                    let authored = keep.authored.contains(&root)
                        && !engine_backend::scene::level_instances::is_member(&world, root);
                    authored.then(|| {
                        let now = scene_edit::history::capture_object(&world, &id);
                        (id, now)
                    })
                })
                .collect()
        };
        let count = captured.len();
        self.play_keep.lock().kept.extend(captured);
        Ok(count)
    }

    /// Bring the level's history back and apply what was kept to the restored
    /// level.
    pub(super) fn end_play_keep(&mut self, restored: bool) {
        let keep = std::mem::take(&mut *self.play_keep.lock());
        let Some((epoch, history)) = keep.history else {
            return;
        };
        // Another level was opened meanwhile: it has its own history.
        if epoch != self.level_epoch {
            return;
        }
        let played = std::mem::replace(&mut *lock(&self.history), history);
        {
            let mut history = lock(&self.history);
            history.seal();
            for edit in played.undo_entries() {
                if let SceneEdit::Settings(change) = edit {
                    history.push(SceneEdit::Settings(change.clone()));
                }
            }
            history.seal();
        }
        if !restored || keep.kept.is_empty() {
            return;
        }
        let (before, after) = {
            let mut world = self.world_mut();
            apply_kept(&mut world, keep.kept)
        };
        self.commit_labeled_checkpoint(
            before,
            after,
            Some(UndoLabel::Key("LevelEditor.Undo.KeepPlay")),
        );
        self.edit_count += 1;
        self.bump_revision(true);
    }
}

/// Apply the kept objects that are still in the level; the state of those
/// objects before and after.
fn apply_kept(
    world: &mut World,
    kept: BTreeMap<String, SceneHistorySnapshot>,
) -> (SceneHistorySnapshot, SceneHistorySnapshot) {
    let kept: Vec<_> = kept
        .into_iter()
        .filter(|(id, _)| world.entity_for(id).is_some())
        .collect();
    let ids: Vec<String> = kept.iter().map(|(id, _)| id.clone()).collect();
    let before = capture_history_subset(world, &ids);
    for (id, mut now) in kept {
        now.keep_place_of(&scene_edit::history::capture_object(world, &id));
        let scope = [id];
        if let Err(error) = scene_edit::history::restore_history_delta(world, &now, &scope) {
            tracing::error!(object = %scope[0], %error, "a kept Play change was not applied");
        }
    }
    (before, capture_history_subset(world, &ids))
}

#[cfg(test)]
mod tests {
    use crate::commands::{execute_command, SceneCommand};
    use crate::scene_edit::objects::{get_object_transform, set_transform};
    use crate::scene_edit::{ObjectType, SceneObjectData, Transform};
    use crate::state::LevelEditorState;

    fn add(state: &mut LevelEditorState, name: &str, parent: Option<&str>) -> String {
        let data = SceneObjectData {
            id: String::new(),
            name: name.to_string(),
            object_type: ObjectType::Empty,
            transform: Transform::default(),
            visible: true,
            locked: false,
            parent: parent.map(str::to_string),
            children: vec![],
            scene_path: String::new(),
            props: Default::default(),
            component_instances: None,
        };
        let command = SceneCommand::AddObject {
            data,
            parent_id: parent.map(str::to_string),
        };
        execute_command(state, command).affected_ids.remove(0)
    }

    fn move_to(state: &mut LevelEditorState, id: &str, x: f64) {
        set_transform(&state.scene.world(), id, Some([x, 0.0, 0.0]), None, None);
    }

    fn x_of(state: &LevelEditorState, id: &str) -> f64 {
        get_object_transform(&state.scene.world(), id)
            .expect("the object is in the level")
            .position[0]
    }

    #[test]
    fn stop_keeps_the_selected_changes_as_one_undo_step() {
        let mut state = LevelEditorState::new();
        let parent = add(&mut state, "Cart", None);
        let child = add(&mut state, "Crate", Some(&parent));
        let other = add(&mut state, "Barrel", None);

        state.scene.enter_play_mode();
        // The game moves all three, and spawns one of its own.
        move_to(&mut state, &parent, 5.0);
        move_to(&mut state, &child, 2.0);
        move_to(&mut state, &other, 7.0);
        let spawned = add(&mut state, "Bullet", None);
        state
            .scene
            .select_objects(&[parent.clone(), spawned.clone()]);
        state.scene.keep_play_changes();
        let notice = state.scene.pending_notice.take().expect("it says");
        assert_eq!(notice, "Stop will keep the changes of 1 object.");
        // What changes after that is not kept.
        move_to(&mut state, &parent, 9.0);
        state.scene.exit_play_mode();

        assert_eq!(x_of(&state, &parent), 5.0);
        assert_eq!(x_of(&state, &child), 0.0, "only what was selected");
        assert_eq!(x_of(&state, &other), 0.0);
        assert!(get_object_transform(&state.scene.world(), &spawned).is_none());

        assert!(state.scene.undo());
        assert_eq!(x_of(&state, &parent), 0.0);
        assert!(state.scene.redo());
        assert_eq!(x_of(&state, &parent), 5.0);
    }

    #[test]
    fn what_is_edited_during_play_cannot_be_undone_into_the_level() {
        let mut state = LevelEditorState::new();
        let id = add(&mut state, "Crate", None);
        state.scene.enter_play_mode();
        move_to(&mut state, &id, 5.0);
        let typed = SceneCommand::SetTransform {
            id: id.clone(),
            position: Some([8.0, 0.0, 0.0]),
            rotation: None,
            scale: None,
        };
        assert!(execute_command(&mut state, typed).changed);
        state.scene.exit_play_mode();

        // The step left is the one from before Play: adding the object.
        assert_eq!(x_of(&state, &id), 0.0);
        assert!(state.scene.undo());
        assert!(get_object_transform(&state.scene.world(), &id).is_none());
        assert!(!state.scene.can_undo());
    }

    #[test]
    fn world_settings_changed_during_play_stay_and_can_be_undone() {
        let mut state = LevelEditorState::new();
        let scale = |state: &LevelEditorState| state.scene.world_settings.time_scale;
        state
            .scene
            .edit_world_settings(None, |settings| settings.time_scale = 2.0);
        state.scene.enter_play_mode();
        state
            .scene
            .edit_world_settings(None, |settings| settings.time_scale = 3.0);
        state.scene.exit_play_mode();

        assert_eq!(scale(&state), 3.0);
        assert!(state.scene.undo());
        assert_eq!(scale(&state), 2.0);
        assert!(state.scene.undo());
        assert_eq!(scale(&state), 1.0);
    }

    #[test]
    fn nothing_is_kept_outside_play() {
        let mut state = LevelEditorState::new();
        let id = add(&mut state, "Crate", None);
        state.scene.select_objects(&[id]);
        state.scene.keep_play_changes();
        let notice = state.scene.pending_notice.take().expect("it says why");
        assert_eq!(notice, "Changes are kept from a Play: start one first.");
    }
}
