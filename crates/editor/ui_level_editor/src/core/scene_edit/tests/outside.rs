//! Another program changes the files of the open level.

use std::collections::BTreeSet;
use std::path::Path;

use engine_backend::scene::level_streaming::layers::LAYER_PROP;
use engine_backend::scene::{new_scene, SceneWorldExt as _};
use engine_fs::watchers::Touched;
use level_files::Region;
use pulsar_scenedb::World;

use super::regions::Editor;
use crate::core::commands::SceneCommand;
use crate::scene_edit::classes::project_registry;
use crate::scene_edit::level_io::{
    load_from_file, load_from_file_with_editor_camera_and_settings, prepare_regions,
    snapshot_level, write_level,
};
use crate::scene_edit::objects::{
    add_folder, get_all_objects, get_object, move_object_up, remove_object, reparent_object,
    set_name, update_object,
};
use crate::scene_edit::outside::{self, Choice, Report};
use crate::scene_edit::split_files::{closed_objects, closings, files_of, layers_of};
use crate::state::outside::look;
use crate::state::regions::{open_prepared, SLICE};
use crate::ui::save::save_now;

/// Another editor opens the level, edits it and saves it.
pub(super) fn elsewhere(level: &Path, edit: impl FnOnce(&mut World)) {
    let mut scene = new_scene();
    let world = &mut scene.world;
    let read = load_from_file_with_editor_camera_and_settings(world, level);
    let (_, settings) = read.unwrap();
    edit(world);
    let mut snapshot = snapshot_level(world, &project_registry(), None, settings);
    snapshot.split = files_of(world);
    write_level(snapshot, level).unwrap();
}

/// The names in the order of the level, as the files have them.
pub(super) fn in_files(level: &Path) -> Vec<String> {
    let mut scene = new_scene();
    load_from_file(&mut scene.world, level).unwrap();
    names(&scene.world)
}

fn names(world: &World) -> Vec<String> {
    let all = get_all_objects(world).into_iter();
    all.map(|it| it.name).collect()
}

pub(super) fn here(editor: &Editor) -> Vec<String> {
    names(&editor.state.read().scene.world())
}

fn look_at(editor: &Editor, choices: &[Choice]) -> Option<Report> {
    look(&editor.state, &editor.level, &Touched::All, choices).unwrap()
}

/// Two looks when a file is gone: the first one follows no deletion.
pub(super) fn report(editor: &Editor, choices: &[Choice]) -> Report {
    let look = || look_at(editor, choices).expect("nothing else goes on with the level");
    let first = look();
    if first.look_again {
        return look();
    }
    first
}

pub(super) fn rename(editor: &Editor, id: &str, name: &str) {
    editor.run(SceneCommand::SetName {
        id: id.to_owned(),
        name: name.to_owned(),
    });
}

#[test]
fn the_open_level_follows_what_is_not_edited() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let ids = ["start-0", "start-4", "start-6"].map(|name| editor.id(name).unwrap());
    let [first, fourth, sixth] = &ids;
    let selected = [first.clone(), fourth.clone()];
    editor.state.write().scene.select_objects(&selected);
    let entity = editor.state.read().scene.world().entity_for(first);
    rename(&editor, sixth, "Mill");

    elsewhere(&editor.level, |world| {
        assert!(set_name(world, first, "Barn".into()));
        assert!(remove_object(world, fourth));
        let new = add_folder(world, "New", None);
        move_object_up(world, &new);
    });
    assert_eq!(report(&editor, &[]), Report::default());

    let mut expected = in_files(&editor.level);
    let edited = expected.iter().position(|name| name == "start-6").unwrap();
    expected[edited] = "Mill".into();
    assert_eq!(here(&editor), expected);
    assert_eq!(editor.id("Barn").as_ref(), Some(first));
    {
        let state = editor.state.read();
        assert_eq!(state.scene.world().entity_for(first), entity);
        assert_eq!(state.scene.selected_objects(), [first.clone()]);
        assert!(state.scene.has_unsaved_changes);
    }

    // A save writes the edit and nothing else.
    editor.save();
    assert_eq!(in_files(&editor.level), expected);
    assert!(editor.state.write().scene.undo());
    assert_eq!(editor.id("start-6").as_ref(), Some(sixth));
    assert_eq!(editor.id("Barn").as_ref(), Some(first));
}

#[test]
fn an_object_whose_parents_file_goes_is_kept_at_the_top() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let parent = editor.id("start-1").unwrap();
    let child = editor.id("start-2").unwrap();
    let parts = std::fs::read_dir(level_files::objects_folder(&editor.level)).unwrap();
    let mut files = parts.map(|part| part.unwrap().path().join(format!("{parent}.object")));
    let file = files.find(|file| file.exists()).unwrap();
    let text = std::fs::read(&file).unwrap();

    // A checkout replaces a file by deleting it first.
    std::fs::remove_file(&file).unwrap();
    assert!(look_at(&editor, &[]).unwrap().look_again);
    std::fs::write(&file, &text).unwrap();
    assert_eq!(look_at(&editor, &[]), Some(Report::default()));
    assert_eq!(editor.id("start-1").as_ref(), Some(&parent));

    std::fs::remove_file(&file).unwrap();
    assert_eq!(report(&editor, &[]), Report::default());
    let parent_of_child = || {
        let state = editor.state.read();
        let object = get_object(&state.scene.world(), &child);
        object.expect("the child stays").parent
    };
    assert_eq!(editor.id("start-1"), None);
    assert_eq!(parent_of_child(), None);

    std::fs::write(&file, text).unwrap();
    assert_eq!(report(&editor, &[]), Report::default());
    assert_eq!(parent_of_child(), Some(parent));
}

#[test]
fn what_changed_on_both_sides_waits_for_a_choice() {
    for keep in [true, false] {
        let folder = tempfile::tempdir().unwrap();
        let editor = Editor::new(folder.path(), true);
        let both = editor.id("start-0").unwrap();
        let theirs = editor.id("start-3").unwrap();
        rename(&editor, &both, "Mine");
        elsewhere(&editor.level, |world| {
            assert!(set_name(world, &both, "Theirs".into()));
            assert!(set_name(world, &theirs, "Followed".into()));
        });
        let said = report(&editor, &[]);
        assert_eq!(said.conflicts.len(), 1);
        assert_eq!(said.conflicts[0].id, both);
        assert_eq!(said.conflicts[0].name, "Mine");
        assert_eq!(editor.id("Mine").as_ref(), Some(&both));
        assert_eq!(editor.id("Followed").as_ref(), Some(&theirs));

        // Neither side is lost by a save.
        assert!(save_now(&editor.state, &editor.level, None).is_err());
        assert!(editor.state.read().scene.has_unsaved_changes);
        assert!(in_files(&editor.level).contains(&"Theirs".to_owned()));

        let ids = vec![both.clone()];
        let (choice, name) = if keep {
            (Choice::Keep(ids), "Mine")
        } else {
            (Choice::Take(ids), "Theirs")
        };
        assert_eq!(report(&editor, &[choice]), Report::default());
        assert_eq!(editor.id(name).as_ref(), Some(&both));
        editor.save();
        assert_eq!(in_files(&editor.level), here(&editor));
    }
}

/// Nothing else is unsaved here, so closing the level would ask nothing.
#[test]
fn keeping_the_editors_settings_leaves_them_to_be_saved() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let time_scale = || {
        let header = std::fs::read(&editor.level).unwrap();
        let header: serde_json::Value = serde_json::from_slice(&header).unwrap();
        (header["world_settings"]["time_scale"].clone(), header)
    };
    let (ours, mut header) = time_scale();
    header["world_settings"]["time_scale"] = 2.0.into();
    assert_ne!(ours, header["world_settings"]["time_scale"]);
    std::fs::write(&editor.level, header.to_string()).unwrap();
    assert!(report(&editor, &[]).header);
    assert!(!editor.state.read().scene.has_unsaved_changes);

    assert_eq!(report(&editor, &[Choice::KeepHeader]), Report::default());
    assert!(editor.state.read().scene.has_unsaved_changes);
    editor.save();
    assert_eq!(time_scale().0, ours);
}

#[test]
fn a_closed_region_changes_only_its_heads() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let id = editor.id("start-3").unwrap();
    let middle = BTreeSet::from([Region { x: 1, z: 0 }]);
    editor.state.write().scene.close_regions(&middle).unwrap();
    let closed_name = || {
        let state = editor.state.read();
        let closed = closed_objects(&state.scene.world());
        closed.get(&id).map(|object| object.name.clone())
    };
    elsewhere(&editor.level, |world| {
        assert!(set_name(world, &id, "Inn".into()));
    });
    assert_eq!(report(&editor, &[]), Report::default());
    assert_eq!(closed_name().as_deref(), Some("Inn"));
    assert_eq!(editor.id("Inn"), None);

    // Its layer can be chosen all the same.
    let layers = || layers_of(&editor.state.read().scene.world());
    assert!(layers().is_empty());
    elsewhere(&editor.level, |world| {
        let mut object = get_object(world, &id).unwrap();
        object.props.insert(LAYER_PROP.to_owned(), "Night".into());
        assert!(update_object(world, object));
    });
    assert_eq!(report(&editor, &[]), Report::default());
    assert_eq!(layers(), BTreeSet::from(["Night".to_owned()]));

    // It is moved into an open region, and comes in.
    elsewhere(&editor.level, |world| {
        let mut object = get_object(world, &id).unwrap();
        object.transform.position[0] = 10.0;
        assert!(update_object(world, object));
    });
    assert_eq!(report(&editor, &[]), Report::default());
    assert_eq!(closed_name(), None);
    assert_eq!(editor.id("Inn").as_ref(), Some(&id));
    assert_eq!(layers().len(), 1);

    // The editor closes its region itself.
    let start = BTreeSet::from([Region { x: 0, z: 0 }]);
    editor.state.write().scene.close_regions(&start).unwrap();
    assert_eq!(closed_name().as_deref(), Some("Inn"));
    assert_eq!(layers().len(), 1);
}

/// What was read is older than what is known of the files then. The next save
/// would write it over them, and bring back what is deleted.
#[test]
fn a_region_read_before_a_change_comes_in_as_the_files_are() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let [renamed, deleted] = ["start-3", "start-4"].map(|name| editor.id(name).unwrap());
    let middle = BTreeSet::from([Region { x: 1, z: 0 }]);
    editor.state.write().scene.close_regions(&middle).unwrap();
    let files = files_of(&editor.state.read().scene.world()).unwrap();
    let closings = closings(&files);
    let read = prepare_regions(&files, &middle, &project_registry()).unwrap();

    elsewhere(&editor.level, |world| {
        assert!(set_name(world, &renamed, "Barn".into()));
        assert!(remove_object(world, &deleted));
    });
    assert_eq!(report(&editor, &[]), Report::default());
    let expected = in_files(&editor.level);
    let opened = open_prepared(&editor.state, &files, read, closings, SLICE);
    assert_eq!(smol::block_on(opened), Ok(false), "it has to be read again");
    assert_eq!(editor.id("start-3"), None);
    editor.open(&middle);
    assert_eq!(here(&editor), expected);
    assert_eq!(editor.id("Barn"), Some(renamed));
    assert_eq!(editor.id("start-4"), None);
    editor.save();
    assert_eq!(in_files(&editor.level), expected);
}

#[test]
fn the_level_waits_while_a_game_plays() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let id = editor.id("start-0").unwrap();
    editor.state.write().scene.enter_play_mode();
    elsewhere(&editor.level, |world| {
        assert!(set_name(world, &id, "Barn".into()));
    });
    assert_eq!(look_at(&editor, &[]), None);
    editor.state.write().scene.exit_play_mode();
    assert_eq!(editor.id("Barn"), None);
    assert_eq!(report(&editor, &[]), Report::default());
    assert_eq!(editor.id("Barn"), Some(id));
}

#[test]
fn a_level_that_became_one_file_is_not_followed_or_written() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let before = here(&editor);
    let problems = level_files::convert_to_one_file(&editor.level).unwrap();
    assert!(problems.is_empty());
    let one = std::fs::read(&editor.level).unwrap();
    assert!(report(&editor, &[]).not_split.is_some());
    assert_eq!(here(&editor), before);
    rename(&editor, &editor.id("start-0").unwrap(), "Mine");
    assert!(save_now(&editor.state, &editor.level, None).is_err());
    assert_eq!(std::fs::read(&editor.level).unwrap(), one);
    assert!(!level_files::objects_folder(&editor.level).exists());
}

/// The object is in a file only, and must not look deleted here to the next save.
#[test]
fn a_file_taken_into_a_closed_region_is_not_deleted() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let id = editor.id("start-0").unwrap();
    let middle = BTreeSet::from([Region { x: 1, z: 0 }]);
    editor.state.write().scene.close_regions(&middle).unwrap();
    {
        let mut state = editor.state.write();
        assert!(remove_object(&mut state.scene.world_mut(), &id));
        state.scene.has_unsaved_changes = true;
    }
    elsewhere(&editor.level, |world| {
        let mut object = get_object(world, &id).unwrap();
        object.transform.position[0] = 620.0;
        assert!(update_object(world, object));
    });
    assert_eq!(report(&editor, &[]).conflicts.len(), 1);
    let take = Choice::Take(vec![id.clone()]);
    assert_eq!(report(&editor, &[take]), Report::default());
    assert_eq!(editor.id("start-0"), None);
    editor.save();
    assert!(in_files(&editor.level).contains(&"start-0".to_owned()));
}

#[test]
fn a_move_that_closes_a_ring_with_an_unsaved_one_waits() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let (a, b) = (editor.id("start-0").unwrap(), editor.id("start-3").unwrap());
    editor.run(SceneCommand::ReparentObject {
        id: a.clone(),
        new_parent_id: Some(b.clone()),
    });
    elsewhere(&editor.level, |world| {
        assert!(reparent_object(world, &b, Some(a.clone())).is_some());
    });
    let waits = Report {
        waiting: 1,
        ..Report::default()
    };
    assert_eq!(report(&editor, &[]), waits);
    let state = editor.state.read();
    let world = state.scene.world();
    assert_eq!(get_object(&world, &a).unwrap().parent, Some(b.clone()));
    assert_eq!(get_object(&world, &b).unwrap().parent, None);
}

/// What is known of the files is another thing then.
#[test]
fn nothing_is_followed_when_the_level_was_saved_during_the_look() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let id = editor.id("start-0").unwrap();
    elsewhere(&editor.level, |world| {
        assert!(set_name(world, &id, "Barn".into()));
    });
    let registry = project_registry();
    let plan = {
        let state = editor.state.read();
        let world = state.scene.world();
        let files = files_of(&world).unwrap();
        let scan = outside::scan(&files, &Touched::All, &[]).unwrap();
        let here = outside::look_here(&world, &scan, false, &registry).unwrap();
        let plan = outside::plan(&scan, here, &[], &registry).unwrap();
        plan.unwrap().1.unwrap()
    };
    rename(&editor, &editor.id("start-3").unwrap(), "Mine");
    editor.save();
    {
        let state = editor.state.read();
        assert!(!outside::apply(&mut state.scene.world_mut(), plan));
    }
    assert_eq!(editor.id("Barn"), None);
    assert_eq!(report(&editor, &[]), Report::default());
    assert_eq!(editor.id("Barn"), Some(id));
}
