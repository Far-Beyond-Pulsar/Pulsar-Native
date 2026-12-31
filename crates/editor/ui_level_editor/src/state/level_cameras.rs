//! Where this user's camera was in each split level, kept in
//! `<project>/.pulsar/cache/level_cameras.json`.
//!
//! The files of a split level are shared by everybody who works on it, so they
//! hold no camera. A level in one file has it in that file.

use std::path::{Path, PathBuf};

use engine_fs::virtual_fs;

use super::regions::key;
use crate::scene_edit::LevelEditorCameraState;

/// The most levels whose camera is remembered, so that the file stays small. A
/// guess.
const MOST_LEVELS: usize = 64;

/// By level, project-relative. The one saved last is at the end.
type Remembered = Vec<(String, LevelEditorCameraState)>;

fn file(project: &Path) -> PathBuf {
    project
        .join(".pulsar")
        .join("cache")
        .join("level_cameras.json")
}

fn read(project: &Path) -> Remembered {
    let bytes = virtual_fs::read_file(&file(project)).ok();
    let remembered = bytes.and_then(|bytes| serde_json::from_slice(&bytes).ok());
    remembered.unwrap_or_default()
}

/// Where the camera was when `level` was saved last. It reads the disk.
pub(crate) fn remembered(project: &Path, level: &Path) -> Option<LevelEditorCameraState> {
    let key = key(project, level)?;
    let mut all = read(project).into_iter();
    all.find(|(level, _)| *level == key)
        .map(|(_, camera)| camera)
}

/// Held from reading the file to writing it, so that no other level's camera is
/// lost. Another window is not kept out: of two that write at once one level may
/// be forgotten, which then opens with the camera at its default place.
static WRITES: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// Remember, for this user, that the camera of `level` is at `camera`. A level
/// outside the project is not remembered. It writes to the disk.
fn remember_in(project: &Path, level: &Path, camera: LevelEditorCameraState) -> anyhow::Result<()> {
    let Some(key) = key(project, level) else {
        return Ok(());
    };
    let _writes = WRITES.lock();
    let mut all = read(project);
    all.retain(|(level, _)| *level != key);
    all.push((key, camera));
    let too_many = all.len().saturating_sub(MOST_LEVELS);
    all.drain(..too_many);
    let file = file(project);
    if let Some(folder) = file.parent() {
        virtual_fs::create_dir_all(folder)?;
    }
    virtual_fs::write_file_atomically(&file, &serde_json::to_vec(&all)?)
}

/// [`remember_in`] the open project. The level itself is saved by then, so what
/// goes wrong is only logged.
pub(crate) fn remember(level: &Path, camera: LevelEditorCameraState) {
    let Some(project) = engine_state::get_project_path() else {
        return;
    };
    if let Err(error) = remember_in(project.as_ref(), level, camera) {
        tracing::warn!("Where the camera was is not remembered: {error:#}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn camera(x: f64) -> LevelEditorCameraState {
        LevelEditorCameraState {
            position: [x, 2.0, -3.5],
            yaw: 0.5,
            pitch: -0.25,
        }
    }

    #[test]
    fn a_camera_is_remembered_by_level() {
        let project = tempfile::tempdir().unwrap();
        let project = project.path();
        let (town, sea) = (project.join("scene/town.level"), project.join("sea.level"));
        assert_eq!(remembered(project, &town), None);
        remember_in(project, &town, camera(1.0)).unwrap();
        remember_in(project, &sea, camera(2.0)).unwrap();
        remember_in(project, &town, camera(3.0)).unwrap();
        assert_eq!(remembered(project, &town), Some(camera(3.0)));
        assert_eq!(remembered(project, &sea), Some(camera(2.0)));
        let outside = Path::new("elsewhere/town.level");
        remember_in(project, outside, camera(4.0)).unwrap();
        assert_eq!(remembered(project, outside), None);
    }

    #[test]
    fn the_levels_saved_longest_ago_are_forgotten() {
        let project = tempfile::tempdir().unwrap();
        let project = project.path();
        let level = |number: usize| project.join(format!("{number}.level"));
        for number in 0..MOST_LEVELS {
            remember_in(project, &level(number), camera(number as f64)).unwrap();
        }
        remember_in(project, &level(0), camera(0.5)).unwrap();
        remember_in(project, &level(MOST_LEVELS), camera(9.0)).unwrap();
        assert_eq!(read(project).len(), MOST_LEVELS);
        assert_eq!(remembered(project, &level(0)), Some(camera(0.5)));
        assert_eq!(remembered(project, &level(1)), None);
    }

    #[test]
    fn a_file_that_is_damaged_is_replaced() {
        let project = tempfile::tempdir().unwrap();
        let project = project.path();
        let town = project.join("town.level");
        std::fs::create_dir_all(file(project).parent().unwrap()).unwrap();
        std::fs::write(file(project), "[[").unwrap();
        assert_eq!(remembered(project, &town), None);
        remember_in(project, &town, camera(1.0)).unwrap();
        assert_eq!(remembered(project, &town), Some(camera(1.0)));
    }
}
