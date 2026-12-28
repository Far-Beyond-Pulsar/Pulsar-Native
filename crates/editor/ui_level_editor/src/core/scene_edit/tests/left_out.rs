//! Saves that find the files of the level changed by another program.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use parking_lot::RwLock;
use serde_json::Value;

use super::regions::{object, sea, Editor};
use crate::core::commands::SceneCommand;
use crate::scene_edit::objects::add_object;
use crate::scene_edit::split_files::BEFORE_SAVE_AS;
use crate::state::LevelEditorState;
use crate::ui::save::save_now;

/// Another program gives the object `old` of the split level another name.
fn rename_in_files(level: &Path, old: &str, new: &str) {
    let mut renamed = 0;
    for part in std::fs::read_dir(level_files::objects_folder(level)).unwrap() {
        let part = part.unwrap().path();
        // Not the journal of a save.
        if !part.is_dir() {
            continue;
        }
        for file in std::fs::read_dir(part).unwrap() {
            let file = file.unwrap().path();
            let text = std::fs::read_to_string(&file).unwrap();
            let old = format!("\"{old}\"");
            if text.contains(&old) {
                std::fs::write(&file, text.replace(&old, &format!("\"{new}\""))).unwrap();
                renamed += 1;
            }
        }
    }
    assert_eq!(renamed, 1);
}

fn in_files(level: &Path) -> Vec<String> {
    let level = level_files::read(level).unwrap().level;
    let objects = level["objects"].as_array().unwrap().iter();
    let names = objects.map(|it| it["name"].as_str().unwrap().to_owned());
    names.collect()
}

fn rename(editor: &Editor, old: &str, new: &str) {
    editor.run(SceneCommand::SetName {
        id: editor.id(old).unwrap(),
        name: new.into(),
    });
}

#[test]
fn a_level_stays_unsaved_while_something_of_it_is_left_out() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), false);
    rename_in_files(&editor.level, "start-0", "Theirs");
    rename(&editor, "start-0", "Mine");
    rename(&editor, "start-3", "Mill");
    for _ in 0..2 {
        assert!(save_now(&editor.state, &editor.level, None).is_err());
        assert!(editor.state.read().scene.has_unsaved_changes);
    }
    let names = in_files(&editor.level);
    assert!(names.contains(&"Theirs".to_owned()));
    assert!(names.contains(&"Mill".to_owned()), "the rest is saved");
}

#[test]
fn settings_that_changed_on_both_sides_are_left_out() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), false);
    let mut header: Value = serde_json::from_slice(&std::fs::read(&editor.level).unwrap()).unwrap();
    header["world_settings"]["time_scale"] = 2.0.into();
    let theirs = header.to_string();
    std::fs::write(&editor.level, &theirs).unwrap();
    {
        let mut state = editor.state.write();
        state.scene.world_settings.fixed_timestep = 0.5;
        state.scene.has_unsaved_changes = true;
    }
    let error = save_now(&editor.state, &editor.level, None).err().unwrap();
    assert!(error.contains("the level's own settings"), "{error}");
    assert!(editor.state.read().scene.has_unsaved_changes);
    assert_eq!(std::fs::read_to_string(&editor.level).unwrap(), theirs);
}

/// The editor stays at the first level then, and its next save compares with the
/// files of that one.
#[test]
fn a_save_as_that_left_something_out_does_not_change_the_open_level() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), false);
    let other = sea(folder.path(), 1.0, true);
    let there = other.clone();
    BEFORE_SAVE_AS.set(Some(Box::new(move || {
        rename_in_files(&there, "Sea", "Lake");
    })));
    assert!(save_now(&editor.state, &other, None).is_err());
    assert!(in_files(&other).contains(&"Lake".to_owned()));

    rename_in_files(&editor.level, "start-0", "Theirs");
    rename(&editor, "start-0", "Mine");
    assert!(save_now(&editor.state, &editor.level, None).is_err());
    assert!(in_files(&editor.level).contains(&"Theirs".to_owned()));
}

/// A merge that is not finished leaves such a header.
#[test]
fn a_save_as_does_not_replace_a_split_level_that_cannot_be_read() {
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), false);
    let other = sea(folder.path(), 1.0, true);
    let header = std::fs::read_to_string(&other).unwrap();
    let broken = format!("<<<<<<< ours\n{header}");
    std::fs::write(&other, &broken).unwrap();
    assert!(save_now(&editor.state, &other, None).is_err());
    assert_eq!(std::fs::read_to_string(&other).unwrap(), broken);
    std::fs::write(&other, header).unwrap();
    assert_eq!(in_files(&other), ["Sea"]);
}

#[test]
fn a_level_in_one_file_is_not_saved_over_one_that_was_split() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("town.level");
    let mut state = LevelEditorState::new();
    let mut data = object("House", 1.0);
    data.id = "house".into();
    add_object(&mut state.scene.world_mut(), data, None);
    let state = Arc::new(RwLock::new(state));
    save_now(&state, &path, None).unwrap();
    let open = Some(path.clone());
    state.write().scene.set_current_scene(open, true);
    level_files::split_into_regions(&path, "town.level", |_| HashSet::new()).unwrap();
    let theirs = std::fs::read(&path).unwrap();

    assert!(save_now(&state, &path, None).is_err());
    assert!(state.read().scene.has_unsaved_changes);
    assert_eq!(std::fs::read(&path).unwrap(), theirs);
}

/// Closing the level asks then: the save may still leave something out.
#[test]
fn a_level_is_unsaved_until_its_save_ends() {
    let state = LevelEditorState::new();
    let mut scene = state.scene;
    scene.has_unsaved_changes = false;
    assert!(!scene.is_unsaved());
    let save = Arc::clone(&scene.saving);
    assert!(scene.is_unsaved());
    drop(save);
    assert!(!scene.is_unsaved());
}
