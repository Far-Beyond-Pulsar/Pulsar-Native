//! Undo and redo after another program changed the files of the open level.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use engine_backend::scene::SceneWorldExt as _;
use level_files::Region;
use pulsar_scenedb::World;

use super::outside::{elsewhere, here, in_files, rename, report};
use super::regions::{object, Editor};
use crate::core::commands::SceneCommand;
use crate::scene_edit::classes::project_registry;
use crate::scene_edit::components::{add_component_value, get_components, set_component_enabled};
use crate::scene_edit::level_io::{prepare_regions, write_level};
use crate::scene_edit::objects::{
    add_folder, get_object, remove_object, reparent_object, set_name, update_object,
};
use crate::scene_edit::outside::Report;
use crate::scene_edit::split_files::{closings, files_of};
use crate::scene_edit::SceneObjectData;
use crate::state::regions::{bring_closed_regions, open_prepared, AFTER_SLICE, SLICE};
use crate::ui::save::{save_now, snapshot, SaveKind};

/// An editor with a split level, and another program that saves `edit`.
fn follow(editor: &Editor, edit: impl FnOnce(&mut World)) {
    elsewhere(&editor.level, edit);
    assert_eq!(report(editor, &[]), Report::default());
}

fn step(editor: &Editor, step: fn(&mut crate::state::SceneDomain) -> bool) -> bool {
    let mut state = editor.state.write();
    let stepped = step(&mut state.scene);
    state.scene.has_unsaved_changes |= stepped;
    stepped
}

fn undo(editor: &Editor) -> bool {
    step(editor, |scene| scene.undo())
}

fn redo(editor: &Editor) -> bool {
    step(editor, |scene| scene.redo())
}

fn notice(editor: &Editor) -> Option<String> {
    editor.state.write().scene.pending_notice.take()
}

fn get(editor: &Editor, id: &str) -> SceneObjectData {
    let state = editor.state.read();
    let object = get_object(&state.scene.world(), id);
    object.expect("the object is in the level")
}

fn shift(editor: &Editor, id: &str, x: f64) {
    editor.run(SceneCommand::SetTransform {
        id: id.to_owned(),
        position: Some([x, 0.0, 10.0]),
        rotation: None,
        scale: None,
    });
}

fn shift_in(world: &mut World, id: &str, x: f64) {
    let mut object = get_object(world, id).unwrap();
    object.transform.position[0] = x;
    assert!(update_object(world, object));
}

/// Saving what undo left is no conflict, and the files are what is open.
fn save_and_compare(editor: &Editor) {
    editor.save();
    assert_eq!(in_files(&editor.level), here(editor));
    assert_eq!(report(editor, &[]), Report::default());
}

#[test]
fn undo_takes_back_the_edit_and_leaves_other_values_from_outside() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let id = editor.id("start-0").unwrap();
    shift(&editor, &id, 50.0);
    editor.save();
    follow(&editor, |world| {
        assert!(set_name(world, &id, "Lamp".into()));
    });

    for _ in 0..2 {
        assert!(undo(&editor));
        let object = get(&editor, &id);
        assert_eq!(object.transform.position[0], 0.0);
        assert_eq!(object.name, "Lamp");
        assert!(redo(&editor));
        let object = get(&editor, &id);
        assert_eq!(object.transform.position[0], 50.0);
        assert_eq!(object.name, "Lamp");
    }
    assert!(undo(&editor));
    assert_eq!(notice(&editor), None);
    save_and_compare(&editor);
}

#[test]
fn undo_of_a_component_leaves_what_else_changed_in_it() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let id = editor.id("start-0").unwrap();
    {
        let state = editor.state.read();
        add_component_value(
            &mut state.scene.world_mut(),
            &id,
            "RigidbodyComponent",
            None,
        );
    }
    editor.save();
    let body = || {
        let state = editor.state.read();
        let body = get_components(&state.scene.world(), &id).remove(0);
        (body.data["general"]["mass"].as_f64().unwrap(), body.enabled)
    };
    let (mass, _) = body();
    editor.run(SceneCommand::SetComponentProperty {
        id: id.clone(),
        class_name: "RigidbodyComponent".into(),
        component_index: 0,
        prop_name: "mass".into(),
        value: Box::new(12.5f32),
    });
    assert_eq!(body(), (12.5, true));
    editor.save();
    follow(&editor, |world| {
        assert!(set_component_enabled(world, &id, 0, false));
    });
    assert_eq!(body(), (12.5, false));
    assert!(undo(&editor));
    assert_eq!(body(), (mass, false));
    save_and_compare(&editor);
}

#[test]
fn undo_leaves_out_the_same_value_and_says_so_once() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let id = editor.id("start-0").unwrap();
    let mut data = get(&editor, &id);
    data.name = "Mine".into();
    data.visible = false;
    editor.run(SceneCommand::UpdateObject { data });
    editor.save();
    follow(&editor, |world| {
        assert!(set_name(world, &id, "Theirs".into()));
    });
    assert_eq!(notice(&editor), None);

    assert!(undo(&editor));
    let object = get(&editor, &id);
    assert_eq!((object.name.as_str(), object.visible), ("Theirs", true));
    assert!(notice(&editor).is_some());
    assert!(redo(&editor));
    let object = get(&editor, &id);
    assert_eq!((object.name.as_str(), object.visible), ("Theirs", false));
    assert_eq!(notice(&editor), None);
    save_and_compare(&editor);
}

#[test]
fn a_step_with_nothing_left_is_dropped() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let (first, other) = (editor.id("start-0").unwrap(), editor.id("start-3").unwrap());
    rename(&editor, &other, "Kept");
    rename(&editor, &first, "Mine");
    rename(&editor, &first, "Mine too");
    editor.save();
    follow(&editor, |world| {
        assert!(set_name(world, &first, "Theirs".into()));
    });
    assert!(notice(&editor).is_some());

    // The first undo takes back the step before the two that are gone.
    assert!(undo(&editor));
    assert_eq!(get(&editor, &other).name, "start-3");
    assert_eq!(get(&editor, &first).name, "Theirs");
    assert!(!undo(&editor));
}

#[test]
fn undo_brings_back_only_what_was_deleted_here() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let ids = ["start-0", "start-3", "start-1", "start-2"].map(|name| editor.id(name).unwrap());
    let [mine, theirs, parent, child] = &ids;
    editor.run(SceneCommand::RemoveObject { id: child.clone() });
    editor.run(SceneCommand::RemoveObject { id: mine.clone() });
    shift(&editor, theirs, 650.0);
    editor.save();
    follow(&editor, |world| {
        assert!(remove_object(world, theirs));
        assert!(remove_object(world, parent));
    });
    assert!(notice(&editor).is_some(), "the move is gone");

    assert!(undo(&editor));
    assert_eq!(editor.id("start-0").as_ref(), Some(mine));
    assert_eq!(editor.id("start-3"), None);
    // What it was under went, so it stands at the top.
    assert!(undo(&editor));
    assert_eq!(get(&editor, child).parent, None);
    assert_eq!(editor.id("start-1"), None);
    assert!(!undo(&editor));
    save_and_compare(&editor);
}

#[test]
fn undo_neither_removes_nor_moves_what_came_from_outside() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let moved = editor.id("start-0").unwrap();
    editor.run(SceneCommand::AddObject {
        data: object("Yard", 10.0),
        parent_id: None,
    });
    let yard = editor.id("Yard").unwrap();
    shift(&editor, &moved, 50.0);
    editor.save();
    follow(&editor, |world| {
        add_folder(world, "New", Some(yard.clone()));
        reparent_object(world, &moved, Some(yard.clone()));
    });
    let new = editor.id("New").unwrap();
    let place = get(&editor, &moved).transform.position;

    // The yard is needed by both, and the other step is about another place.
    assert!(!undo(&editor));
    assert_eq!(get(&editor, &new).parent.as_ref(), Some(&yard));
    let object = get(&editor, &moved);
    assert_eq!(object.parent.as_ref(), Some(&yard));
    assert_eq!(object.transform.position, place);
}

/// The step that added it would take the other program's change out with it.
#[test]
fn undo_of_adding_and_redo_of_deleting_leave_a_changed_object() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    editor.run(SceneCommand::AddObject {
        data: object("Yard", 10.0),
        parent_id: None,
    });
    let yard = editor.id("Yard").unwrap();
    editor.run(SceneCommand::AddObject {
        data: object("Shed", 10.0),
        parent_id: Some(yard.clone()),
    });
    let shed = editor.id("Shed").unwrap();
    editor.save();
    follow(&editor, |world| {
        assert!(set_name(world, &shed, "Barn".into()));
    });
    assert!(notice(&editor).is_some());
    assert!(!undo(&editor));
    assert_eq!(get(&editor, &shed).name, "Barn");
    assert_eq!(get(&editor, &shed).parent, Some(yard));

    let id = editor.id("start-0").unwrap();
    editor.run(SceneCommand::RemoveObject { id: id.clone() });
    assert!(undo(&editor));
    editor.save();
    follow(&editor, |world| {
        assert!(set_name(world, &id, "Mill".into()));
    });
    assert!(notice(&editor).is_some());
    assert!(!redo(&editor));
    assert_eq!(get(&editor, &id).name, "Mill");
    save_and_compare(&editor);
}

#[test]
fn redo_after_a_change_from_outside() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let id = editor.id("start-0").unwrap();
    shift(&editor, &id, 50.0);
    assert!(undo(&editor));
    editor.save();
    follow(&editor, |world| {
        assert!(set_name(world, &id, "Lamp".into()));
    });
    assert!(redo(&editor));
    let object = get(&editor, &id);
    assert_eq!(object.transform.position[0], 50.0);
    assert_eq!(object.name, "Lamp");

    // The same value: nothing is left to do again.
    assert!(undo(&editor));
    editor.save();
    follow(&editor, |world| shift_in(world, &id, 77.0));
    assert!(!redo(&editor));
    assert!(!undo(&editor));
    assert_eq!(get(&editor, &id).transform.position[0], 77.0);
}

/// The values of a closed object are read when undo opens its region.
#[test]
fn undo_in_a_closed_region_leaves_what_came_from_outside() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let id = editor.id("start-3").unwrap();
    shift(&editor, &id, 650.0);
    editor.save();
    let middle = BTreeSet::from([Region { x: 1, z: 0 }]);
    editor.state.write().scene.close_regions(&middle).unwrap();
    follow(&editor, |world| {
        assert!(set_name(world, &id, "Inn".into()));
    });
    let is_here = || {
        let state = editor.state.read();
        let entity = state.scene.world().entity_for(&id);
        entity.is_some()
    };
    assert!(!is_here());
    assert!(undo(&editor));
    assert!(is_here());
    let object = get(&editor, &id);
    assert_eq!(object.transform.position[0], 600.0);
    assert_eq!(object.name, "Inn");
    save_and_compare(&editor);
}

/// A merge left its marks in the file. Once it is repaired the step works.
#[test]
fn a_step_whose_region_cannot_be_read_is_kept() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let id = editor.id("start-3").unwrap();
    shift(&editor, &id, 650.0);
    let parts = std::fs::read_dir(level_files::objects_folder(&editor.level)).unwrap();
    let mut files = parts.map(|part| part.unwrap().path().join(format!("{id}.object")));
    let file = files.find(|file| file.exists()).unwrap();
    let middle = BTreeSet::from([Region { x: 1, z: 0 }]);
    let steps: [(fn(&Editor) -> bool, f64); 2] = [(undo, 600.0), (redo, 650.0)];
    for (step, x) in steps {
        editor.save();
        editor.state.write().scene.close_regions(&middle).unwrap();
        let text = std::fs::read(&file).unwrap();
        std::fs::write(&file, "<<<<<<< ours").unwrap();
        assert!(!step(&editor));
        assert!(notice(&editor).is_some());
        std::fs::write(&file, text).unwrap();
        assert!(step(&editor));
        assert_eq!(get(&editor, &id).transform.position[0], x);
    }
}

/// Undo opens the region before anybody looked at the files. A game, a copy and an
/// opening that is interrupted read them first, and a Save As goes on with what it
/// read: none may hide the change.
#[test]
fn undo_that_opens_a_region_leaves_what_nobody_followed() {
    let play = |editor: &Editor| {
        editor.state.write().scene.enter_play_mode();
        smol::block_on(bring_closed_regions(&editor.state, SLICE)).unwrap();
        editor.state.write().scene.exit_play_mode();
        editor.level.clone()
    };
    let copy = |editor: &Editor| {
        let copy = editor.level.with_file_name("copy.level");
        let level = snapshot(&editor.state, &copy, None, SaveKind::Copy).unwrap();
        write_level(level, &copy).unwrap();
        editor.level.clone()
    };
    let save_as = |editor: &Editor| {
        let other = editor.level.with_file_name("other.level");
        save_now(&editor.state, &other, None).unwrap();
        other
    };
    // Another level is to open when a part is in, and cannot be loaded.
    let interrupted = |editor: &Editor| {
        let files = files_of(&editor.state.read().scene.world()).unwrap();
        let closings = closings(&files);
        let middle = BTreeSet::from([Region { x: 1, z: 0 }]);
        let read = prepare_regions(&files, &middle, &project_registry()).unwrap();
        let state = Arc::clone(&editor.state);
        AFTER_SLICE.set(Some(Box::new(move || {
            state.write().scene.begin_opening(None);
        })));
        let opened = open_prepared(&editor.state, &files, read, closings, Duration::ZERO);
        smol::block_on(opened).unwrap();
        editor.state.write().scene.finish_opening(None);
        assert_eq!(editor.id("Inn"), None);
        editor.level.clone()
    };
    let nothing = |editor: &Editor| editor.level.clone();
    let befores: [&dyn Fn(&Editor) -> std::path::PathBuf; 5] =
        [&nothing, &play, &copy, &save_as, &interrupted];
    for (number, before) in befores.into_iter().enumerate() {
        let folder = tempfile::tempdir().unwrap();
        let editor = Editor::new(folder.path(), true);
        let id = editor.id("start-3").unwrap();
        shift(&editor, &id, 650.0);
        editor.save();
        let middle = BTreeSet::from([Region { x: 1, z: 0 }]);
        editor.state.write().scene.close_regions(&middle).unwrap();
        elsewhere(&editor.level, |world| {
            assert!(set_name(world, &id, "Inn".into()));
        });
        let level = before(&editor);

        assert!(undo(&editor), "{number}");
        let object = get(&editor, &id);
        assert_eq!(object.transform.position[0], 600.0, "{number}");
        assert_eq!(object.name, "Inn", "{number}");
        save_now(&editor.state, &level, None).unwrap();
        assert!(in_files(&level).contains(&"Inn".to_owned()), "{number}");
    }
}

/// Opening a region by hand is the same: undo comes later.
#[test]
fn a_change_that_came_with_a_region_is_not_taken_back() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let id = editor.id("start-3").unwrap();
    rename(&editor, &id, "Mine");
    editor.save();
    let middle = BTreeSet::from([Region { x: 1, z: 0 }]);
    editor.state.write().scene.close_regions(&middle).unwrap();
    elsewhere(&editor.level, |world| {
        assert!(set_name(world, &id, "Theirs".into()));
    });
    editor.open(&middle);
    assert!(notice(&editor).is_some(), "the rename is gone");
    assert!(!undo(&editor));
    assert_eq!(get(&editor, &id).name, "Theirs");
    save_and_compare(&editor);
}
