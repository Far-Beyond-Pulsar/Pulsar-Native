//! A participant's copy whose connection dropped: an edit would reach nobody
//! and be replaced at the next sync, so none is made.

use engine_backend::scene::{SceneWorldExt, Transform as WorldTransform};
use engine_fs::sync_status::SyncStatusStore;

use super::super::objects;
use crate::commands::{execute_command, SceneCommand};
use crate::LevelEditorState;

fn add(state: &mut LevelEditorState) -> bool {
    let command = SceneCommand::AddObject {
        data: super::copies::empty("Lamp"),
        parent_id: None,
    };
    execute_command(state, command).changed
}

#[test]
fn a_copy_that_lost_its_session_takes_no_edits() {
    let mut state = LevelEditorState::new();
    let sync: &'static SyncStatusStore = Box::leak(Box::default());
    state.scene.sync = sync;
    assert!(add(&mut state), "no session");

    let lamp = objects::get_root_objects(&state.scene.world())[0]
        .id
        .clone();
    let entity = state.scene.world().entity_for(&lamp).unwrap();
    let before = state
        .scene
        .world()
        .get::<WorldTransform>(entity)
        .unwrap()
        .load();
    let drag = |state: &LevelEditorState| {
        let mut world = state.scene.world_mut();
        let mut transform = world.get_mut::<WorldTransform>(entity).unwrap();
        let mut moved = before;
        moved.position[0] += 5.0;
        transform.set(moved);
    };
    let place = |state: &LevelEditorState| {
        let world = state.scene.world();
        let place = world.get::<WorldTransform>(entity).unwrap().load();
        place.position[0] - before.position[0]
    };

    sync.begin(std::path::Path::new("/project"));
    sync.set_ready(true);
    assert!(add(&mut state), "synced");
    drag(&state);
    assert!(!state.scene.takes_back_drag(&[(entity, before)]));
    assert_eq!(place(&state), 5.0);
    assert!(state.scene.undo(), "the second lamp");

    // The connection drops.
    sync.set_ready(false);
    drag(&state);
    state.scene.pending_notice = None;
    assert!(!add(&mut state));
    assert!(state.scene.pending_notice.take().is_some(), "it says why");
    assert!(state.scene.takes_back_drag(&[(entity, before)]));
    assert_eq!(place(&state), 0.0, "back where it was");
    assert!(state.scene.pending_notice.take().is_some());
    assert!(!state.scene.undo(), "undo is an edit too");

    sync.set_ready(true);
    assert!(add(&mut state), "connected again");
}

#[test]
fn a_view_only_participant_takes_no_edits_until_allowed() {
    let mut state = LevelEditorState::new();
    let sync: &'static SyncStatusStore = Box::leak(Box::default());
    state.scene.sync = sync;
    sync.begin(std::path::Path::new("/project"));
    sync.set_ready(true);
    assert!(add(&mut state), "synced");

    sync.set_view_only(true);
    state.scene.pending_notice = None;
    assert!(!add(&mut state));
    let told = state.scene.pending_notice.take().expect("it says why");
    assert_eq!(told, rust_i18n::t!("LevelEditor.ViewOnly"));
    assert_eq!(state.scene.why_edits_are_refused(), Some(told));
    assert!(!state.scene.undo(), "undo is an edit too");

    sync.set_view_only(false);
    assert_eq!(state.scene.why_edits_are_refused(), None);
    assert!(add(&mut state), "allowed again");
}
