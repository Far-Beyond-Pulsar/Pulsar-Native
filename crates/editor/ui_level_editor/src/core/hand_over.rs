//! The open levels as they are, handed to the editor that starts next.
//!
//! An editor that has to start again (`tools/live_edit`, after an edit the running
//! one cannot take) should come back with the same work open. The layout brings the
//! tabs back; this is what the level files do not have: unsaved changes, where the
//! viewport's camera is and what is selected. Undo histories are not kept.
//!
//! [`write`] leaves it in a folder the caller names. The next editor finds that
//! folder in [`CONTINUE_FROM`], and each level takes its part when it is opened.

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use engine_fs::virtual_fs;
use level_files::SplitLevel;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};

use crate::scene_edit::{level_io, one_file, split_files, LevelEditorCameraState, ObjectId};
use crate::ui::save::{snapshot, SaveKind};
use crate::LevelEditorState;

/// Names the folder an editor before this one wrote.
pub const CONTINUE_FROM: &str = "PULSAR_CONTINUE_FROM";
const LIST: &str = "levels.json";
/// A viewport nobody sees does not say where its camera is.
const CAMERA_WAIT: Duration = Duration::from_secs(2);

/// An open level.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Level {
    /// Its file; none for a level that was never saved.
    path: Option<PathBuf>,
    /// The file with its contents, when they are not what `path` has.
    contents: Option<PathBuf>,
    /// The file with what a save of `contents` compares with; `None` for a level
    /// in one file.
    #[serde(default)]
    known: Option<PathBuf>,
    /// The same of a level in one file: what its file held.
    #[serde(default)]
    pub file: Option<level_files::FileVersion>,
    pub camera: Option<LevelEditorCameraState>,
    pub selection: Vec<ObjectId>,
    /// Objects of a split level that were deleted, but whose files are there:
    /// the level was not saved since. The contents cannot say it, as they also
    /// lack an object whose file could not be read, which has to stay.
    #[serde(default)]
    pub deleted: Vec<ObjectId>,
    /// What plugins keep of the edits a save would write beside the level
    /// ([`crate::extend::KeptEdits`]): `(registration id, file)`.
    #[serde(default)]
    edits: Vec<(String, PathBuf)>,
}

impl Level {
    /// The level's file; none for one that was never saved.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// The contents and what they compare with are in `folder` now, under
    /// the names they had.
    pub(crate) fn moved_to(&mut self, folder: &Path) {
        for file in [&mut self.contents, &mut self.known] {
            if let Some(name) = file.as_deref().and_then(Path::file_name) {
                *file = Some(folder.join(name));
            }
        }
        for (_, file) in &mut self.edits {
            if let Some(name) = file.file_name() {
                *file = folder.join(name);
            }
        }
    }

    /// Hand the kept edits back to their plugins, once the level is loaded.
    pub(crate) fn restore_edits(&self, scene: &engine_backend::scene::SharedScene) {
        for (id, file) in &self.edits {
            match virtual_fs::read_file(file) {
                Ok(bytes) => crate::extend::restore_edits(scene, id, &bytes),
                Err(error) => tracing::warn!("Unsaved edits of '{id}' are not restored: {error}"),
            }
        }
    }

    pub fn is_unsaved(&self) -> bool {
        self.contents.is_some()
    }

    /// The contents that are not in its file.
    pub fn unsaved(&self) -> Result<Option<Vec<u8>>, String> {
        let read = |file| virtual_fs::read_file(file).map_err(|error| error.to_string());
        self.contents.as_deref().map(read).transpose()
    }

    /// What was known of the files of a split level when the contents were made.
    pub fn known(&self) -> Result<Option<SplitLevel>, String> {
        let Some(file) = &self.known else {
            return Ok(None);
        };
        let bytes = virtual_fs::read_file(file).map_err(|error| error.to_string())?;
        let known = serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
        Ok(Some(known))
    }
}

/// Write every open level's work into `folder`. Not on the UI thread: it waits for
/// the viewports.
pub fn write(folder: &Path) -> Result<(), String> {
    let mut levels = Vec::new();
    for (index, state) in crate::ai_sessions::open_editors().iter().enumerate() {
        let camera = crate::ai_tools::camera_of(state, CAMERA_WAIT);
        levels.extend(write_level(
            state,
            camera,
            &folder.join(format!("{index}.level")),
            SaveKind::Copy,
        )?);
    }
    levels.extend(pass_on(&LEFT.lock(), folder)?);
    let list = serde_json::to_vec_pretty(&levels).map_err(|error| error.to_string())?;
    virtual_fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    virtual_fs::save_file(&folder.join(LIST), &list).map_err(|error| error.to_string())
}

/// `None` for an empty level nobody touched. `file` is for its unsaved changes.
pub(crate) fn write_level(
    state: &Arc<RwLock<LevelEditorState>>,
    camera: Option<LevelEditorCameraState>,
    file: &Path,
    kind: SaveKind,
) -> Result<Option<Level>, String> {
    let (path, unsaved, selection) = {
        let state = state.read();
        (
            state.scene.tab_file().map(Path::to_owned),
            state.scene.is_unsaved(),
            state.scene.selected_objects(),
        )
    };
    if path.is_none() && !unsaved {
        return Ok(None);
    }
    let mut known = None;
    let mut known_file = None;
    let mut deleted = Vec::new();
    let mut edits = Vec::new();
    if unsaved {
        let scene = state.read().scene.shared_scene();
        for (id, bytes) in crate::extend::keep_edits(&scene) {
            if let Some(folder) = file.parent() {
                virtual_fs::create_dir_all(folder).map_err(|error| error.to_string())?;
            }
            let beside = file.with_extension(format!("{id}.edits"));
            virtual_fs::save_file(&beside, &bytes).map_err(|error| error.to_string())?;
            edits.push((id.to_string(), beside));
        }
        // A save keeps what it does not know of the file it replaces.
        let saved = path
            .as_deref()
            .and_then(|path| level_files::read_text(path).ok());
        if let Some(saved) = saved {
            if let Some(folder) = file.parent() {
                virtual_fs::create_dir_all(folder).map_err(|error| error.to_string())?;
            }
            virtual_fs::save_file(file, saved.as_bytes()).map_err(|error| error.to_string())?;
        }
        let snapshot = snapshot(state, file, camera.clone(), kind)?;
        let files = snapshot.copy_of.clone();
        let files = files.as_ref().map(split_files::comparison).transpose()?;
        level_io::write_level(snapshot, file)?;
        if let Some(files) = files {
            let text = serde_json::to_vec(&files);
            let text = text.map_err(|error| error.to_string())?;
            let beside = file.with_extension("known.json");
            virtual_fs::save_file(&beside, &text).map_err(|error| error.to_string())?;
            known = Some(beside);
        }
        // After the snapshot: what is deleted in between is then in both, and
        // an object that is in the contents is not deleted.
        let state = state.read();
        let world = state.scene.world();
        deleted = split_files::deleted(&world);
        known_file = path
            .as_deref()
            .and_then(|path| one_file::known(&one_file::of(&world), path));
    }
    Ok(Some(Level {
        path,
        contents: unsaved.then(|| file.to_owned()),
        known,
        file: known_file,
        camera,
        selection,
        deleted,
        edits,
    }))
}

/// Levels nobody opened again go to the editor after this one, with their contents:
/// the folder they came in may be written over.
fn pass_on(levels: &[Level], folder: &Path) -> Result<Vec<Level>, String> {
    let mut passed = levels.to_vec();
    for (index, level) in passed.iter_mut().enumerate() {
        if let Some(contents) = level.unsaved()? {
            let file = folder.join(format!("left-{index}.level"));
            virtual_fs::create_dir_all(folder).map_err(|error| error.to_string())?;
            virtual_fs::save_file(&file, &contents).map_err(|error| error.to_string())?;
            if let Some(known) = &level.known {
                let beside = file.with_extension("known.json");
                let known = virtual_fs::read_file(known).map_err(|error| error.to_string())?;
                virtual_fs::save_file(&beside, &known).map_err(|error| error.to_string())?;
                level.known = Some(beside);
            }
            for (id, kept) in &mut level.edits {
                let bytes = virtual_fs::read_file(kept).map_err(|error| error.to_string())?;
                let beside = file.with_extension(format!("{id}.edits"));
                virtual_fs::save_file(&beside, &bytes).map_err(|error| error.to_string())?;
                *kept = beside;
            }
            level.contents = Some(file);
        }
    }
    Ok(passed)
}

/// The levels of the editor before this one that are not open again yet.
static LEFT: LazyLock<Mutex<Vec<Level>>> = LazyLock::new(|| {
    let folder = std::env::var_os(CONTINUE_FROM).map(PathBuf::from);
    Mutex::new(folder.map(|folder| read(&folder)).unwrap_or_default())
});

fn read(folder: &Path) -> Vec<Level> {
    let list = virtual_fs::read_file(&folder.join(LIST)).map_err(|error| error.to_string());
    let levels = list.and_then(|list| serde_json::from_slice(&list).map_err(|e| e.to_string()));
    levels.unwrap_or_else(|error| {
        tracing::error!(folder = %folder.display(), "The last editor's work was not read: {error}");
        Vec::new()
    })
}

/// Leave `level` for the next load of its file to take, as if the editor
/// before this one had handed it over.
pub(crate) fn give(level: Level) {
    let mut left = LEFT.lock();
    left.retain(|other| other.path != level.path);
    left.push(level);
}

/// Whether the editor before this one had a level open that was never saved.
pub(crate) fn has_new_level() -> bool {
    LEFT.lock().iter().any(|level| level.path.is_none())
}

/// What the editor before this one had of the level at `path`, once.
pub(crate) fn take(path: Option<&Path>) -> Option<Level> {
    take_from(&mut LEFT.lock(), path)
}

fn take_from(levels: &mut Vec<Level>, path: Option<&Path>) -> Option<Level> {
    let index = levels
        .iter()
        .position(|level| level.path.as_deref() == path)?;
    Some(levels.remove(index))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::{execute_command, SceneCommand};
    use crate::scene_edit::{ObjectType, SceneObjectData, Transform};

    fn add(state: &Arc<RwLock<LevelEditorState>>, name: &str) {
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
        let parent_id = None;
        execute_command(
            &mut state.write(),
            SceneCommand::AddObject { data, parent_id },
        );
    }

    #[test]
    fn unsaved_changes_the_camera_and_the_selection_go_over_and_the_file_stays() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("town.level");
        let state = Arc::new(RwLock::new(LevelEditorState::new()));
        add(&state, "House");
        crate::ui::save::save_now(&state, &path, None).unwrap();
        state
            .write()
            .scene
            .set_current_scene(Some(path.clone()), true);
        let saved = std::fs::read(&path).unwrap();
        let camera = Some(LevelEditorCameraState {
            position: [1.0, 2.0, 3.0],
            yaw: 0.5,
            pitch: -0.25,
        });

        let file = folder.path().join("next/0.level");
        let clean = write_level(&state, camera.clone(), &file, SaveKind::Copy)
            .unwrap()
            .unwrap();
        assert!(!clean.is_unsaved(), "the file has all of it");
        assert_eq!(clean.unsaved(), Ok(None));

        add(&state, "Tower");
        let selected = state.read().scene.selected_objects();
        let level = write_level(&state, camera, &file, SaveKind::Copy)
            .unwrap()
            .unwrap();
        assert_eq!(level.selection, selected);
        assert!(state.read().scene.has_unsaved_changes, "nothing was saved");
        assert_eq!(std::fs::read(&path).unwrap(), saved);

        let mut left: Vec<Level> =
            serde_json::from_slice(&serde_json::to_vec(&[&level]).unwrap()).unwrap();
        assert_eq!(take_from(&mut left, None), None);
        let taken = take_from(&mut left, Some(&path)).unwrap();
        assert_eq!(taken, level);
        assert_eq!(take_from(&mut left, Some(&path)), None, "only once");

        let contents = taken.unsaved().unwrap().unwrap();
        let level = level_io::prepare_level_contents_for_hydration(contents, &path).unwrap();
        let mut names: Vec<_> = level.objects.iter().map(|object| &object.name).collect();
        names.sort();
        assert_eq!(names, ["House", "Tower"]);
    }

    /// The files changed before the hand-over. The next editor reads them so, and
    /// must still not take them for what these contents were made from.
    #[test]
    fn a_save_after_it_leaves_what_another_program_changed_before() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("town.level");
        let state = Arc::new(RwLock::new(LevelEditorState::new()));
        add(&state, "House");
        crate::ui::save::save_now(&state, &path, None).unwrap();
        level_files::split_into_regions(&path, "town.level", |_| Default::default()).unwrap();
        let (id, theirs) = {
            let mut state = state.write();
            level_io::load_from_file(&mut state.scene.world_mut(), &path).unwrap();
            state.scene.set_current_scene(Some(path.clone()), false);
            let world = state.scene.world();
            let house = crate::scene_edit::objects::get_all_objects(&world).remove(0);
            let parts = std::fs::read_dir(level_files::objects_folder(&path)).unwrap();
            let name = format!("{}.object", house.id);
            let mut files = parts.map(|it| it.unwrap().path().join(&name));
            let theirs = files.find(|file| file.exists()).unwrap();
            (house.id, theirs)
        };
        let text = std::fs::read_to_string(&theirs).unwrap();
        let text = text.replace("\"House\"", "\"Theirs\"");
        std::fs::write(&theirs, &text).unwrap();
        let name = "Mine".into();
        execute_command(&mut state.write(), SceneCommand::SetName { id, name });
        state.write().scene.has_unsaved_changes = true;

        let first = folder.path().join("first");
        let level = write_level(&state, None, &first.join("0.level"), SaveKind::Copy).unwrap();
        // Another editor in between opens nothing.
        let level = pass_on(&[level.unwrap()], &folder.path().join("second")).unwrap();
        std::fs::remove_dir_all(&first).unwrap();
        let contents = level[0].unsaved().unwrap().unwrap();
        let mut prepared = level_io::prepare_level_contents_for_hydration(contents, &path).unwrap();
        prepared.compare_with(level[0].known().unwrap().unwrap());
        let next = Arc::new(RwLock::new(LevelEditorState::new()));
        {
            let mut state = next.write();
            let registry = Default::default();
            let mut world = state.scene.world_mut();
            level_io::hydrate(&mut world, &mut prepared, &registry, &mut |_| {});
            drop(world);
            state.scene.set_current_scene(Some(path.clone()), false);
        }
        assert!(crate::ui::save::save_now(&next, &path, None).is_err());
        assert_eq!(std::fs::read_to_string(&theirs).unwrap(), text);
    }

    /// The next editor's save deletes the file of an object this one deleted.
    #[test]
    fn a_deletion_in_a_split_level_goes_over() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("town.level");
        let state = Arc::new(RwLock::new(LevelEditorState::new()));
        add(&state, "House");
        add(&state, "Tower");
        crate::ui::save::save_now(&state, &path, None).unwrap();
        level_files::split_into_regions(&path, "town.level", |_| Default::default()).unwrap();
        {
            let mut state = state.write();
            level_io::load_from_file(&mut state.scene.world_mut(), &path).unwrap();
            state.scene.set_current_scene(Some(path.clone()), false);
        }
        let tower = {
            let state = state.read();
            let all = crate::scene_edit::objects::get_all_objects(&state.scene.world());
            all.into_iter().find(|it| it.name == "Tower").unwrap().id
        };
        execute_command(&mut state.write(), SceneCommand::RemoveObject { id: tower });
        let file = folder.path().join("next/0.level");
        let level = write_level(&state, None, &file, SaveKind::Copy)
            .unwrap()
            .unwrap();

        let contents = level.unsaved().unwrap().unwrap();
        let mut prepared = level_io::prepare_level_contents_for_hydration(contents, &path).unwrap();
        assert_eq!(level.deleted.len(), 1);
        prepared.deleted.clone_from(&level.deleted);
        let next = Arc::new(RwLock::new(LevelEditorState::new()));
        {
            let mut state = next.write();
            let registry = Default::default();
            let mut world = state.scene.world_mut();
            level_io::hydrate(&mut world, &mut prepared, &registry, &mut |_| {});
            drop(world);
            state.scene.set_current_scene(Some(path.clone()), false);
        }
        crate::ui::save::save_now(&next, &path, None).unwrap();
        let saved = level_files::read(&path).unwrap().level;
        let objects = saved["objects"].as_array().unwrap();
        assert_eq!(objects.len(), 1);
        assert_eq!(objects[0]["name"], "House");
    }

    #[test]
    fn a_level_nobody_opened_again_goes_on_to_the_next_editor() {
        let folder = tempfile::tempdir().unwrap();
        let (first, second) = (folder.path().join("0"), folder.path().join("1"));
        std::fs::create_dir(&first).unwrap();
        std::fs::write(first.join("0.level"), "unsaved").unwrap();
        let level = |contents| Level {
            path: Some("town.level".into()),
            contents,
            known: None,
            file: None,
            camera: None,
            selection: vec![],
            deleted: vec![],
            edits: vec![],
        };
        let left = [level(Some(first.join("0.level"))), level(None)];

        let passed = pass_on(&left, &second).unwrap();
        std::fs::remove_dir_all(&first).unwrap();
        assert_eq!(passed[0].unsaved(), Ok(Some(b"unsaved".to_vec())));
        assert_eq!(passed[1], left[1]);
    }

    #[test]
    fn an_empty_level_nobody_touched_is_not_handed_over() {
        let state = Arc::new(RwLock::new(LevelEditorState::new()));
        state.write().scene.has_unsaved_changes = false;
        let written = write_level(&state, None, Path::new("unused.level"), SaveKind::Copy);
        assert_eq!(written, Ok(None));
    }
}
