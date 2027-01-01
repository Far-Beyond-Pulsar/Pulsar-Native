//! Autosave: recovery copies of levels with unsaved changes.
//!
//! The level editor writes a copy of each changed level to
//! `<project>/.pulsar/recovery/` every few minutes (the `editor/autosave`
//! settings). The level's own file is never written: only Save does that. The
//! copy is also written when Play starts: a game that crashes takes the editor
//! with it, and none can be written while the world is the game's. The copy is
//! deleted by a save, and by discarding the changes. One that is still
//! there when the level is opened in a later run is offered: the editor ended
//! without either.
//!
//! A copy is what [`crate::hand_over`] hands to the editor that starts next, so
//! restoring it is loading a level with that. What a plugin's save hook writes
//! beside a level is in it only where the plugin keeps it
//! ([`crate::extend::KeptEdits`]: painted plants). Voxel edits need no such
//! thing: the level lists the ones its edit files do not have yet, so the copy
//! has them.
//!
//! Each level has a folder of two generations, `a` and `b`: one is written
//! while the manifest names the other, so a crash leaves a whole copy.

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use engine_fs::virtual_fs;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};

use crate::hand_over;
use crate::scene_edit::LevelEditorCameraState;
use crate::ui::save::SaveKind;
use crate::LevelEditorState;

const MANIFEST: &str = "level.json";

#[derive(Serialize, Deserialize)]
struct Manifest {
    /// Milliseconds since the Unix epoch.
    saved_at: u64,
    generation: String,
    level: hand_over::Level,
}

/// A copy from an earlier run.
pub(crate) struct Offer {
    pub level: hand_over::Level,
    /// How long ago it was written.
    pub age: Duration,
}

/// Copies are written and deleted one at a time: one that was being written
/// while its level was saved would be offered later.
static WRITING: Mutex<()> = Mutex::new(());

/// How often copies were deleted, and held while one is deleted or named in its
/// manifest. A save is not kept waiting by a copy that is being written: that
/// copy sees the count changed and is not kept.
static DISCARDS: Mutex<u64> = Mutex::new(0);

/// When this run began to edit: what it wrote itself is never offered to it.
pub(crate) fn session_start() -> u64 {
    static START: LazyLock<u64> = LazyLock::new(now);
    *START
}

fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |time| time.as_millis() as u64)
}

/// `<project>/.pulsar/recovery`; `None` when no project is open.
pub(crate) fn folder() -> Option<PathBuf> {
    let project = engine_state::get_project_path()?;
    Some(PathBuf::from(project).join(".pulsar").join("recovery"))
}

/// The folder of the level at `path` (`None`: the level that was never saved).
fn slot(root: &Path, path: Option<&Path>) -> PathBuf {
    let Some(path) = path else {
        return root.join("untitled");
    };
    // FNV-1a: the same in every build, and two levels of one name apart.
    let hash = path
        .to_string_lossy()
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    root.join(format!("{name}-{hash:016x}"))
}

fn read_manifest(slot: &Path) -> Option<Manifest> {
    let bytes = virtual_fs::read_file(&slot.join(MANIFEST)).ok()?;
    serde_json::from_slice(&bytes)
        .map_err(|error| tracing::warn!(?slot, "A recovery copy cannot be read: {error}"))
        .ok()
}

/// Write the copy of the level in `state`, when it has unsaved changes. Not on
/// the UI thread. Whether one was written.
pub(crate) fn write(
    root: &Path,
    state: &Arc<RwLock<LevelEditorState>>,
    camera: Option<LevelEditorCameraState>,
) -> Result<bool, String> {
    write_as(root, state, camera, SaveKind::Copy)
}

/// [`write`] for a Play that has just started, before anything changes the world
/// for the game.
pub(crate) fn write_before_play(
    root: &Path,
    state: &Arc<RwLock<LevelEditorState>>,
    camera: Option<LevelEditorCameraState>,
) -> Result<bool, String> {
    write_as(root, state, camera, SaveKind::CopyBeforePlay)
}

fn write_as(
    root: &Path,
    state: &Arc<RwLock<LevelEditorState>>,
    camera: Option<LevelEditorCameraState>,
    kind: SaveKind,
) -> Result<bool, String> {
    let _writing = WRITING.lock();
    let discards = *DISCARDS.lock();
    // Taken before the level is read: a save made from here on is newer.
    let saved_at = now();
    let (path, epoch, saving) = {
        let state = state.read();
        if !state.scene.is_unsaved() {
            return Ok(false);
        }
        let path = state.scene.tab_file().map(Path::to_owned);
        // Held so that a load or a Play waits for the world to be read.
        let saving = Arc::clone(&state.scene.saving);
        (path, state.scene.level_epoch, saving)
    };
    let _saving = saving;
    let slot = slot(root, path.as_deref());
    let generation = match read_manifest(&slot) {
        Some(last) if last.generation == "a" => "b",
        _ => "a",
    };
    let into = slot.join(generation);
    // What an earlier generation left would be taken for part of this one.
    let _ = virtual_fs::delete_path(&into);
    virtual_fs::create_dir_all(&into).map_err(|error| error.to_string())?;
    // It is not the project's: never committed.
    let ignore = root.join(".gitignore");
    if !virtual_fs::is_file(&ignore) {
        virtual_fs::write_file(&ignore, b"*\n").map_err(|error| error.to_string())?;
    }
    let written = hand_over::write_level(state, camera, &into.join("contents.level"), kind);
    let Some(level) = written.map_err(|error| format!("{error:#}"))? else {
        return Ok(false);
    };
    // Another level may have been opened meanwhile, or this one saved.
    let still = {
        let state = state.read();
        state.scene.level_epoch == epoch && state.scene.is_unsaved()
    };
    if !still || !level.is_unsaved() {
        return Ok(false);
    }
    let manifest = Manifest {
        saved_at,
        generation: generation.into(),
        level,
    };
    let bytes = serde_json::to_vec_pretty(&manifest).map_err(|error| error.to_string())?;
    let discarded = DISCARDS.lock();
    if *discarded != discards {
        return Ok(false);
    }
    virtual_fs::write_file_atomically(&slot.join(MANIFEST), &bytes)
        .map_err(|error| error.to_string())?;
    Ok(true)
}

/// Delete the copy of the level at `path`: its changes are saved, or thrown
/// away.
pub(crate) fn discard(root: &Path, path: Option<&Path>) {
    let mut discarded = DISCARDS.lock();
    *discarded += 1;
    let slot = slot(root, path);
    if virtual_fs::is_dir(&slot) {
        if let Err(error) = virtual_fs::delete_path(&slot) {
            tracing::warn!(?slot, "Could not delete a recovery copy: {error}");
        }
    }
}

/// The copy of the level at `path` that a run before `before`
/// ([`session_start`]) left, unless the level's file changed since.
///
/// It is moved to `<folder>.kept`, where this run's autosave does not write
/// over it, and where it stays until the next one that is offered for the
/// level.
pub(crate) fn offer(root: &Path, path: Option<&Path>, before: u64) -> Option<Offer> {
    let slot = slot(root, path);
    let manifest = read_manifest(&slot)?;
    if manifest.saved_at >= before {
        return None;
    }
    let saved_since = path
        .and_then(|path| virtual_fs::metadata(path).ok())
        .and_then(|file| file.modified_ns)
        .is_some_and(|modified| modified / 1_000_000 > u128::from(manifest.saved_at));
    if saved_since {
        return None;
    }
    let mut kept = slot.clone().into_os_string();
    kept.push(".kept");
    let kept = PathBuf::from(kept);
    let _ = virtual_fs::delete_path(&kept);
    if let Err(error) = virtual_fs::rename(&slot, &kept) {
        tracing::warn!(?slot, "Could not set a recovery copy aside: {error}");
        return None;
    }
    let mut level = manifest.level;
    level.moved_to(&kept.join(&manifest.generation));
    Some(Offer {
        level,
        age: Duration::from_millis(now().saturating_sub(manifest.saved_at)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::{execute_command, SceneCommand};
    use crate::scene_edit::{level_io, ObjectType, SceneObjectData, Transform};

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

    fn level_with_unsaved_changes(path: &Path) -> Arc<RwLock<LevelEditorState>> {
        let state = Arc::new(RwLock::new(LevelEditorState::new()));
        add(&state, "House");
        crate::ui::save::save_now(&state, path, None).unwrap();
        let opened = Some(path.to_owned());
        state.write().scene.set_current_scene(opened, true);
        state.write().scene.has_unsaved_changes = false;
        add(&state, "Tower");
        state
    }

    #[test]
    fn a_later_run_is_offered_the_unsaved_level_and_the_file_stays() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path().join("recovery");
        let path = project.path().join("town.level");
        let state = level_with_unsaved_changes(&path);
        let saved = std::fs::read(&path).unwrap();

        assert_eq!(write(&root, &state, None), Ok(true));
        assert_eq!(write(&root, &state, None), Ok(true), "the next generation");
        assert_eq!(std::fs::read(&path).unwrap(), saved);
        let this_run = now() - 60_000;
        assert!(offer(&root, Some(&path), this_run).is_none());

        let offered = offer(&root, Some(&path), now() + 1).unwrap();
        assert_eq!(offered.level.path(), Some(path.as_path()));
        let contents = offered.level.unsaved().unwrap().unwrap();
        let level = level_io::prepare_level_contents_for_hydration(contents, &path).unwrap();
        let mut names: Vec<_> = level.objects.iter().map(|object| &object.name).collect();
        names.sort();
        assert_eq!(names, ["House", "Tower"]);
        assert!(offer(&root, Some(&path), now() + 1).is_none(), "only once");
    }

    #[test]
    fn a_saved_or_discarded_level_leaves_nothing() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path().join("recovery");
        let path = project.path().join("town.level");
        let state = level_with_unsaved_changes(&path);

        assert_eq!(write(&root, &state, None), Ok(true));
        discard(&root, Some(&path));
        assert!(offer(&root, Some(&path), now() + 1).is_none());

        state.write().scene.has_unsaved_changes = false;
        assert_eq!(write(&root, &state, None), Ok(false));
    }

    /// The game may crash the editor, and from then on the world is the game's.
    #[test]
    fn a_play_keeps_the_edits_made_before_it() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path().join("recovery");
        let path = project.path().join("town.level");
        let state = level_with_unsaved_changes(&path);

        state.write().scene.enter_play_mode();
        assert!(write(&root, &state, None).is_err(), "an autosave waits");
        assert_eq!(write_before_play(&root, &state, None), Ok(true));
        smol::block_on(crate::ui::save::world_for_play(&state)).unwrap();
        add(&state, "Spawned");
        assert!(write_before_play(&root, &state, None).is_err());

        let offered = offer(&root, Some(&path), now() + 1).unwrap();
        let contents = offered.level.unsaved().unwrap().unwrap();
        let level = level_io::prepare_level_contents_for_hydration(contents, &path).unwrap();
        let mut names: Vec<_> = level.objects.iter().map(|object| &object.name).collect();
        names.sort();
        assert_eq!(names, ["House", "Tower"]);
    }

    /// A stroke of a plugin's tool (voxel sculpting) changes no object the
    /// editor's own commands touch.
    #[test]
    fn a_plugins_edit_alone_is_kept() {
        #[derive(Debug)]
        struct Stroke;
        impl crate::extend::ExtensionUndo for Stroke {
            fn label(&self) -> String {
                "Stroke".into()
            }
            fn undo(&mut self, _: &mut crate::state::SceneDomain) -> bool {
                true
            }
            fn redo(&mut self, _: &mut crate::state::SceneDomain) -> bool {
                true
            }
        }
        let project = tempfile::tempdir().unwrap();
        let root = project.path().join("recovery");
        let path = project.path().join("town.level");
        let state = level_with_unsaved_changes(&path);
        state.write().scene.has_unsaved_changes = false;

        state.write().scene.commit_extension_edit(Box::new(Stroke));
        assert!(state.read().scene.is_unsaved());
        assert_eq!(write(&root, &state, None), Ok(true));
    }

    /// What one recovery copy of a large level takes, off the UI thread. The
    /// objects are empty ones: a level with components takes longer.
    ///
    /// cargo test --release -p ui_level_editor what_a_recovery_copy_costs -- --ignored --nocapture
    #[test]
    #[ignore = "benchmark"]
    fn what_a_recovery_copy_costs() {
        for count in [100, 1_000, 10_000] {
            let project = tempfile::tempdir().unwrap();
            let root = project.path().join("recovery");
            let path = project.path().join("town.level");
            let state = level_with_unsaved_changes(&path);
            for i in 0..count {
                add(&state, &format!("House {i}"));
            }
            let mut times: Vec<f64> = (0..9)
                .map(|_| {
                    let start = std::time::Instant::now();
                    assert_eq!(write(&root, &state, None), Ok(true));
                    start.elapsed().as_secs_f64() * 1e3
                })
                .collect();
            times.sort_by(f64::total_cmp);
            println!("RECOVERY {count} objects: {:.1} ms a copy", times[4]);
        }
    }
}
