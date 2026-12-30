//! The editor's clipboard for scene objects: what Copy and Cut take and Paste
//! puts into the level.
//!
//! A copy is a detached capture, the same typed one undo history keeps
//! ([`super::history`]): the objects, everything inside them, their component
//! values and, for a placed class, its class and overrides. So a paste works
//! after the originals are deleted (Cut) and in another level of the project.
//! It is held in memory: the system clipboard is not written, and it ends with
//! the editor.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use engine_backend::scene::hierarchy_transform::world_transform_of;
use engine_backend::scene::{SceneWorldExt, TransformValue};
use parking_lot::Mutex;
use pulsar_scenedb::World;

use super::history::{capture_history_subset, PasteOutcome, SceneHistorySnapshot};
use super::ObjectId;

/// Which level, as loaded, a copy was taken from or is pasted into.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Origin {
    pub path: Option<PathBuf>,
    /// `SceneDomain::level_epoch`: another level, or the same one loaded again.
    pub epoch: u64,
}

/// Copied objects.
#[derive(Clone, Debug)]
pub struct Clipboard {
    snapshot: SceneHistorySnapshot,
    /// The objects that were selected; the others are inside them.
    roots: HashSet<ObjectId>,
    /// Where each copied object was in the world.
    poses: HashMap<ObjectId, TransformValue>,
    origin: Origin,
    /// The project it was taken from: its assets and classes are that
    /// project's.
    project: Option<String>,
}

impl Clipboard {
    /// Copy `roots` with everything inside them. `None` when there is nothing
    /// to copy.
    pub fn copy(world: &World, roots: &[ObjectId], origin: Origin) -> Option<Self> {
        let snapshot = capture_history_subset(world, roots);
        let poses: HashMap<ObjectId, TransformValue> = snapshot
            .object_ids()
            .filter_map(|id| {
                let pose = world_transform_of(world, world.entity_for(id)?)?;
                Some((id.clone(), pose))
            })
            .collect();
        (!poses.is_empty()).then(|| Self {
            snapshot,
            roots: roots.iter().cloned().collect(),
            poses,
            origin,
            project: engine_state::get_project_path().map(Into::into),
        })
    }

    /// Put copies of the objects into `world`, which holds the level `target`.
    ///
    /// A copy goes where its original was: under the same parent in the level
    /// it was copied from, else at the top level, at the same place in the
    /// world.
    pub(crate) fn paste_into(&self, world: &mut World, target: &Origin) -> PasteOutcome {
        self.snapshot
            .paste_into(world, &self.roots, &self.poses, *target == self.origin)
    }
}

static CLIPBOARD: Mutex<Option<Clipboard>> = Mutex::new(None);

pub fn set(clipboard: Clipboard) {
    *CLIPBOARD.lock() = Some(clipboard);
}

/// What Paste puts in: nothing after another project was opened.
pub fn get() -> Option<Box<Clipboard>> {
    let project: Option<String> = engine_state::get_project_path().map(Into::into);
    CLIPBOARD
        .lock()
        .as_ref()
        .filter(|held| held.project == project)
        .cloned()
        .map(Box::new)
}

/// Whether Paste has something to put in.
pub fn has_content() -> bool {
    let project: Option<String> = engine_state::get_project_path().map(Into::into);
    CLIPBOARD
        .lock()
        .as_ref()
        .is_some_and(|held| held.project == project)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::{execute_command, SceneCommand};
    use crate::scene_edit::{objects, ObjectType, SceneObjectData, Transform};
    use crate::LevelEditorState;

    fn add(state: &mut LevelEditorState, name: &str, parent: Option<ObjectId>) -> ObjectId {
        let data = SceneObjectData {
            id: String::new(),
            name: name.into(),
            object_type: ObjectType::Empty,
            transform: Transform::default(),
            visible: true,
            locked: false,
            parent: None,
            children: vec![],
            scene_path: String::new(),
            props: Default::default(),
            component_instances: None,
        };
        let command = SceneCommand::AddObject {
            data,
            parent_id: parent,
        };
        execute_command(state, command).affected_ids[0].clone()
    }

    fn names(state: &LevelEditorState) -> Vec<String> {
        let all = objects::get_all_objects(&state.scene.world());
        let mut names: Vec<_> = all.into_iter().map(|object| object.name).collect();
        names.sort();
        names
    }

    fn paste(state: &mut LevelEditorState, clipboard: &Clipboard) -> Vec<ObjectId> {
        let clipboard = Box::new(clipboard.clone());
        execute_command(state, SceneCommand::PasteObjects { clipboard }).affected_ids
    }

    fn copy(state: &LevelEditorState, id: &ObjectId) -> Clipboard {
        let origin = state.scene.clipboard_origin();
        Clipboard::copy(&state.scene.world(), std::slice::from_ref(id), origin).unwrap()
    }

    #[test]
    fn a_paste_copies_what_is_inside_and_is_one_undo_step() {
        let mut state = LevelEditorState::new();
        let folder = add(&mut state, "Town", None);
        add(&mut state, "House", Some(folder.clone()));
        let copied = copy(&state, &folder);

        let pasted = paste(&mut state, &copied);
        assert_eq!(pasted.len(), 2);
        assert!(!pasted.contains(&folder));
        assert_eq!(names(&state), ["House", "House", "Town", "Town (Copy)"]);
        let house = objects::get_object(&state.scene.world(), &pasted[1]).unwrap();
        assert_eq!(house.parent.as_ref(), Some(&pasted[0]));

        state.scene.undo();
        assert_eq!(names(&state), ["House", "Town"]);
    }

    #[test]
    fn what_was_cut_comes_back_under_its_own_name() {
        let mut state = LevelEditorState::new();
        let folder = add(&mut state, "Town", None);
        let house = add(&mut state, "House", Some(folder));
        let copied = copy(&state, &house);
        execute_command(&mut state, SceneCommand::RemoveObject { id: house });

        let pasted = paste(&mut state, &copied);
        assert_eq!(names(&state), ["House", "Town"]);
        let house = objects::get_object(&state.scene.world(), &pasted[0]).unwrap();
        assert!(house.parent.is_some(), "its folder is still there");
    }

    #[test]
    fn another_level_gets_it_at_the_top() {
        let mut first = LevelEditorState::new();
        let folder = add(&mut first, "Town", None);
        let house = add(&mut first, "House", Some(folder));
        let copied = copy(&first, &house);

        let mut second = LevelEditorState::new();
        second.scene.level_epoch += 1;
        let pasted = paste(&mut second, &copied);
        assert_eq!(names(&second), ["House"]);
        let house = objects::get_object(&second.scene.world(), &pasted[0]).unwrap();
        assert_eq!(house.parent, None);
    }
}
