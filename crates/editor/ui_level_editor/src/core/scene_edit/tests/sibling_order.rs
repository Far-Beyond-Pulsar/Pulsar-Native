//! Undo and redo keep objects in their places among their siblings.

use crate::core::commands::{execute_command, SceneCommand};
use crate::scene_edit::objects::{get_children, reorder_object_siblings};
use crate::scene_edit::{ObjectType, SceneObjectData, Transform};
use crate::state::LevelEditorState;

fn add(state: &mut LevelEditorState, id: &str, parent: Option<&str>) {
    let data = SceneObjectData {
        id: id.to_owned(),
        name: id.to_owned(),
        object_type: ObjectType::Empty,
        transform: Transform::default(),
        visible: true,
        locked: false,
        parent: parent.map(str::to_owned),
        children: vec![],
        scene_path: String::new(),
        props: Default::default(),
        component_instances: None,
    };
    let parent_id = parent.map(str::to_owned);
    run(state, SceneCommand::AddObject { data, parent_id });
}

/// A level with `a`, `b` and `c`, in that order, under `row`.
fn row() -> LevelEditorState {
    let mut state = LevelEditorState::new();
    add(&mut state, "row", None);
    for id in ["a", "b", "c"] {
        add(&mut state, id, Some("row"));
    }
    state
}

fn run(state: &mut LevelEditorState, command: SceneCommand) {
    assert!(execute_command(state, command).changed);
}

fn under(state: &LevelEditorState, parent: &str) -> Vec<String> {
    get_children(&state.scene.world(), parent)
}

fn remove(state: &mut LevelEditorState, id: &str) {
    run(state, SceneCommand::RemoveObject { id: id.to_owned() });
}

#[test]
fn undo_of_a_delete_puts_the_object_back_in_its_place() {
    let mut state = row();
    remove(&mut state, "b");
    assert_eq!(under(&state, "row"), ["a", "c"]);

    assert!(state.scene.undo());
    assert_eq!(under(&state, "row"), ["a", "b", "c"]);
    assert!(state.scene.redo());
    assert_eq!(under(&state, "row"), ["a", "c"]);
    assert!(state.scene.undo());
    assert_eq!(under(&state, "row"), ["a", "b", "c"]);
}

#[test]
fn undo_of_a_swap_restores_the_order() {
    let mut state = row();
    let (id, other) = ("a".to_owned(), "c".to_owned());
    run(&mut state, SceneCommand::SwapSiblings { id, other });
    assert_eq!(under(&state, "row"), ["c", "b", "a"]);

    assert!(state.scene.undo());
    assert_eq!(under(&state, "row"), ["a", "b", "c"]);
    assert!(state.scene.redo());
    assert_eq!(under(&state, "row"), ["c", "b", "a"]);
}

#[test]
fn undo_of_a_reparent_puts_the_object_back_in_its_place() {
    let mut state = row();
    add(&mut state, "bin", None);
    add(&mut state, "d", Some("bin"));
    let command = SceneCommand::ReparentObject {
        id: "b".to_owned(),
        new_parent_id: Some("bin".to_owned()),
    };
    run(&mut state, command);

    assert!(state.scene.undo());
    assert_eq!(under(&state, "row"), ["a", "b", "c"]);
    assert_eq!(under(&state, "bin"), ["d"]);
    assert!(state.scene.redo());
    assert_eq!(under(&state, "row"), ["a", "c"]);
    assert_eq!(under(&state, "bin"), ["d", "b"]);
}

/// The order may have come from elsewhere, as from another program's save.
#[test]
fn undo_of_another_edit_leaves_the_order_alone() {
    let mut state = row();
    let (id, name) = ("a".to_owned(), "Lamp".to_owned());
    run(&mut state, SceneCommand::SetName { id, name });
    assert!(reorder_object_siblings(
        &mut state.scene.world_mut(),
        "a",
        "c"
    ));

    assert!(state.scene.undo());
    assert_eq!(under(&state, "row"), ["c", "b", "a"]);
}

/// Stop spawns the level anew; steps made before the Play still fit it.
#[test]
fn a_delete_from_before_a_play_is_undone_in_its_place() {
    let mut state = row();
    remove(&mut state, "b");
    state.scene.enter_play_mode();
    state.scene.exit_play_mode();

    assert!(state.scene.undo());
    assert_eq!(under(&state, "row"), ["a", "b", "c"]);
}
