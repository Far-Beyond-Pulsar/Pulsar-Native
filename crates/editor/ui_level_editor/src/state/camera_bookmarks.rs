//! Camera bookmarks: nine views of each level, kept for this user in
//! `<project>/.pulsar/camera_bookmarks.json`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use engine_fs::virtual_fs;

use crate::scene_edit::LevelEditorCameraState;

/// The most levels whose bookmarks are remembered, so that the file stays
/// small.
const MOST_LEVELS: usize = 64;

/// By level (project-relative), then by slot, 1 to 9.
type Bookmarks = BTreeMap<String, BTreeMap<u8, LevelEditorCameraState>>;

fn file(project: &Path) -> PathBuf {
    project.join(".pulsar").join("camera_bookmarks.json")
}

fn key(project: &Path, level: &Path) -> Option<String> {
    let level = level.strip_prefix(project).ok()?;
    Some(level.to_string_lossy().replace('\\', "/"))
}

/// Empty where there is no file yet. A file that cannot be read is an error,
/// so that [`set`] does not write over it and lose the other bookmarks.
fn read(project: &Path) -> anyhow::Result<Bookmarks> {
    let file = file(project);
    if !virtual_fs::exists(&file)? {
        return Ok(Bookmarks::new());
    }
    Ok(serde_json::from_slice(&virtual_fs::read_file(&file)?)?)
}

/// The view bookmarked in `slot` of `level`. It reads the disk.
pub(crate) fn get(project: &Path, level: &Path, slot: u8) -> Option<LevelEditorCameraState> {
    let mut all = read(project)
        .inspect_err(|error| tracing::warn!("Camera bookmarks: {error}"))
        .ok()?;
    all.remove(&key(project, level)?)?.remove(&slot)
}

/// Bookmarks `camera` in `slot` of `level`. It writes to the disk.
pub(crate) fn set(
    project: &Path,
    level: &Path,
    slot: u8,
    camera: LevelEditorCameraState,
) -> anyhow::Result<()> {
    let key =
        key(project, level).ok_or_else(|| anyhow::anyhow!("The level is outside the project"))?;
    let mut all = read(project)?;
    let mut slots = all.remove(&key).unwrap_or_default();
    slots.insert(slot, camera);
    while all.len() >= MOST_LEVELS {
        all.pop_first();
    }
    all.insert(key, slots);
    let file = file(project);
    if let Some(folder) = file.parent() {
        virtual_fs::create_dir_all(folder)?;
    }
    virtual_fs::write_file_atomically(&file, &serde_json::to_vec(&all)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bookmark_is_read_back_for_its_level_and_slot_only() {
        let folder = tempfile::tempdir().unwrap();
        let project = folder.path();
        let town = project.join("content/town.level");
        let camera = LevelEditorCameraState {
            position: [1.0, 2.0, 3.0],
            yaw: 0.5,
            pitch: -0.25,
        };
        set(project, &town, 3, camera).unwrap();
        assert_eq!(get(project, &town, 3).unwrap().position, [1.0, 2.0, 3.0]);
        assert!(get(project, &town, 4).is_none());
        assert!(get(project, &project.join("content/other.level"), 3).is_none());
    }

    #[test]
    fn a_file_that_cannot_be_read_is_not_written_over() {
        let folder = tempfile::tempdir().unwrap();
        let project = folder.path();
        let file = file(project);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, b"not json").unwrap();
        let camera = LevelEditorCameraState {
            position: [0.0; 3],
            yaw: 0.0,
            pitch: 0.0,
        };
        assert!(set(project, &project.join("content/town.level"), 1, camera).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"not json");
    }
}
