//! The files of a split level (`level_files`) that is open in the editor.
//!
//! What a save compares with is kept beside the world the level is open in.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use engine_backend::scene::SceneWorldExt as _;
use level_files::{Problem, SplitLevel};
use pulsar_scene_model::world_ext::set_unique_ids;
use pulsar_scenedb::World;
use serde_json::Value;

use super::{LevelFile, ObjectId};

/// The split level that is open in a world.
#[derive(Default)]
pub struct Open(Mutex<Option<Files>>);

pub type Handle = Arc<Open>;

struct Files {
    path: PathBuf,
    level: SplitLevel,
    /// Objects the world was given when the level opened. One of these that is
    /// not there any more was deleted.
    came_in: HashSet<ObjectId>,
}

/// The level in `path` and its files; `None` for a level in one file.
pub(super) fn open(path: &Path) -> Result<Option<(Value, SplitLevel)>, String> {
    let read = level_files::read(path).map_err(|e| format!("Failed to read the level: {e:#}"))?;
    let Some(split) = read.split else {
        return Ok(None);
    };
    for problem in &read.problems {
        tracing::error!(level = %path.display(), "{}", describe(problem));
    }
    Ok(Some((read.level, split)))
}

/// What is wrong, for the log.
fn describe(problem: &Problem) -> String {
    match problem {
        Problem::Unreadable { file, error } => {
            format!(
                "Not in the level: {} cannot be read: {error}",
                file.display()
            )
        }
        Problem::Duplicate { file, id } => {
            format!(
                "Not used: {} is a second file of the object {id}",
                file.display()
            )
        }
        Problem::NoParent { id, parent } => {
            format!("The parent {parent} of the object {id} is not in the level")
        }
        Problem::UnderItself { id, parent } => {
            format!("The object {id} is under itself, through {parent}")
        }
    }
}

/// `world` has the level `path` now, and should have `objects`.
pub(super) fn opened(world: &World, path: &Path, level: Option<SplitLevel>, objects: &[ObjectId]) {
    set_unique_ids(world, level.is_some());
    let files = level.map(|level| Files {
        path: path.to_owned(),
        level,
        came_in: objects
            .iter()
            .filter(|id| world.entity_for(id).is_some())
            .cloned()
            .collect(),
    });
    let open = world.extension::<Open>();
    *open.0.lock().unwrap_or_else(PoisonError::into_inner) = files;
}

/// The files of the level open in `world`; `None` when it is in one file.
pub fn files_of(world: &World) -> Option<Handle> {
    let open = world.extension::<Open>();
    let is_split = open
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_some();
    is_split.then_some(open)
}

/// Write `level` to `path`: the files that changed, or all of them when it is
/// saved somewhere else.
pub(super) fn save(open: &Handle, path: &Path, level: &LevelFile) -> Result<(), String> {
    let failed = |error: &dyn std::fmt::Display| format!("Failed to write the level: {error:#}");
    // Through its text: numbers read as they do from a file.
    let text = serde_json::to_vec(level).map_err(|e| failed(&e))?;
    let level: Value = serde_json::from_slice(&text).map_err(|e| failed(&e))?;
    let objects = level["objects"].as_array().into_iter().flatten();
    let here: HashSet<ObjectId> = objects
        .filter_map(|it| it["id"].as_str().map(str::to_owned))
        .collect();

    let mut open = open.0.lock().unwrap_or_else(PoisonError::into_inner);
    let files = open
        .as_mut()
        .ok_or("The level was closed before it was saved")?;
    let mut elsewhere = None;
    if files.path != path {
        let there = level_files::read(path).ok().and_then(|read| read.split);
        elsewhere = Some(there.unwrap_or_default());
    }
    let mut deleted: HashSet<ObjectId> = match &elsewhere {
        // It replaces what is there.
        Some(there) => there.ids().map(str::to_owned).collect(),
        None => files.came_in.clone(),
    };
    deleted.retain(|id| !here.contains(id));
    let split = elsewhere.as_mut().unwrap_or(&mut files.level);
    let saved = split
        .save(path, &level, &deleted, &|_, _| {})
        .map_err(|e| failed(&e))?;
    for id in &saved.missing {
        tracing::warn!("The object {id} did not come into the editor; its file is as it was");
    }
    if let Some(split) = elsewhere {
        files.level = split;
        files.path = path.to_owned();
    }
    files.came_in = here;
    Ok(())
}

/// The header of a split level as a level without objects, so that what a save
/// keeps of the old file is found in it. Any other text as it is.
pub(super) fn header_as_level(text: String) -> String {
    // A header is small: no need to look into a large level.
    if text.len() > 1 << 20 {
        return text;
    }
    let Ok(mut header) = serde_json::from_str::<Value>(&text) else {
        return text;
    };
    if level_files::is_split(&header) {
        header["objects"] = Value::Array(Vec::new());
        return header.to_string();
    }
    text
}
