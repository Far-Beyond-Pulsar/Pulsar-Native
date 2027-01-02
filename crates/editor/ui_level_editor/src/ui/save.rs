//! Saving the level without blocking the editor.
//!
//! A save used to run entirely on the UI thread with the scene locked: scan
//! the project's class directories, serialize every component, read and parse
//! the existing level file, pretty-print and write it. The editor froze for
//! all of it, and the render thread waited on the scene lock.
//!
//! Now every step runs on a background thread:
//!
//! 1. scan the class registry (disk, no lock);
//! 2. snapshot the world ([`level_io::snapshot_level`]) under a *read* lock on
//!    the shared scene only -- the renderer keeps reading, and edits wait just
//!    for the snapshot, never for disk;
//! 3. write the snapshot ([`level_io::write_level`]), no lock at all.
//!
//! A level save first runs the plugins' save hooks
//! ([`crate::extend::SaveHook`]: the voxel worlds write their new edits into
//! the files beside the level), off the scene lock but for the moment each is
//! recorded, and writes the plugins'
//! editor data ([`crate::extend::EditorData`]).
//!
//! The unsaved-changes flag is cleared when the snapshot is taken, so an edit
//! made while the file is being written marks the level dirty again, and it is
//! set back if the write fails or leaves out something that another program changed
//! too. Saves are numbered: a write whose snapshot is
//! older than one already written is dropped, so a slow save can never land on
//! top of a newer one.
//!
//! The work runs as a tracked editor task ("Save level", category `Save`), so
//! the Tasks window shows it and its log. The write itself is staged beside the
//! level and renamed over it (`virtual_fs::write_file_atomically`): nothing
//! reads a half-written level and a crash keeps the old file. Writes to one
//! path never overlap and are coalesced ([`write_coalesced`]): while one is on
//! disk, the newest waiting snapshot replaces any older waiting one. The
//! editor's own writes are recognisable ([`is_own_write`]), so a reload path
//! can ignore them.

use engine_backend::scene::lock::SceneLockExt as _;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use gpui::{App, Window};
use rust_i18n::t;
use ui::ContextModal as _;

use crate::scene_edit::{classes, level_io, one_file, split_files, LevelEditorCameraState};
use crate::state::outside::Ask;
use crate::state::regions;
use crate::{request_thumbnail_capture, LevelEditorState};

type StateArc = Arc<parking_lot::RwLock<LevelEditorState>>;

/// Numbers handed to saves, in the order they were started.
static NEXT_SAVE: AtomicU64 = AtomicU64::new(1);

/// Per file, the number of the newest snapshot written.
static LAST_WRITTEN: std::sync::LazyLock<parking_lot::Mutex<HashMap<PathBuf, u64>>> =
    std::sync::LazyLock::new(Default::default);

/// What happened to one save.
pub(crate) enum SaveOutcome {
    Saved,
    /// A newer save was already written; this one's older snapshot was dropped.
    Superseded,
}

/// Whether a save is the level itself or a copy elsewhere.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SaveKind {
    /// Save / Save As: the level now lives at the path, and its unsaved
    /// changes are saved.
    Level,
    /// A copy (e.g. Save as Default): the level's own path and unsaved state
    /// are left alone.
    Copy,
    /// A copy for a Play that has just started, while the world is still the
    /// editor's. Whoever makes it brings the world to the game only afterwards
    /// ([`world_for_play`]).
    CopyBeforePlay,
}

/// Save the level to `path` in the background. On success the level's path
/// becomes `path` (so this is also Save As) and a thumbnail is requested;
/// failures are shown as a notification in `window`.
pub(crate) fn save_level(
    state: StateArc,
    path: PathBuf,
    editor_camera: Option<LevelEditorCameraState>,
    window: &mut Window,
    cx: &mut App,
) {
    save_in_background(
        state,
        path,
        editor_camera,
        SaveKind::Level,
        window,
        cx,
        |_, _, _| {},
    );
}

/// The editor's Save: write the level to its own file, or ask where to when it
/// has none. A level with no file is never written to a path the user did not
/// choose.
pub(crate) fn save_or_ask(
    state: StateArc,
    editor_camera: Option<LevelEditorCameraState>,
    window: &mut Window,
    cx: &mut App,
) {
    let current = state.read().scene.current_scene.clone();
    match current {
        Some(path) => save_level(state, path, editor_camera, window, cx),
        None => save_as(state, editor_camera, window, cx),
    }
}

/// Ask where to save the level (Save As), then save it there.
pub(crate) fn save_as(
    state: StateArc,
    editor_camera: Option<LevelEditorCameraState>,
    window: &mut Window,
    cx: &mut App,
) {
    let dialog = save_as_dialog(&state);
    window
        .spawn(cx, async move |cx| {
            if let Some(handle) = dialog.save_file().await {
                let path = handle.path().to_path_buf();
                // Background save; on success the level's path becomes `path`.
                cx.update(|window, cx| save_level(state, path, editor_camera, window, cx))
                    .ok();
            }
        })
        .detach();
}

/// The Save As dialog of the level in `state`.
fn save_as_dialog(state: &StateArc) -> rfd::AsyncFileDialog {
    // The kind of the current file gives the default's extension: a 2D
    // level saves as `untitled.level2d`, not `untitled.level`.
    let current = state.read().scene.current_scene.clone();
    let default_name = crate::extend::save_as_default_name(current.as_deref());
    // Start beside the current level, else in the project's scene folder.
    let folder = current
        .as_deref()
        .and_then(|path| path.parent().map(PathBuf::from))
        .or_else(|| Some(PathBuf::from(engine_state::get_project_path()?).join("scene")));
    let mut dialog = rfd::AsyncFileDialog::new()
        .set_title("Save Scene As")
        .add_filter("Level file", &crate::extend::level_file_extensions())
        .set_file_name(default_name);
    if let Some(folder) = folder {
        dialog = dialog.set_directory(folder);
    }
    dialog
}

/// [`save_or_ask`], for closing the editor, which waits to hear whether the
/// level was written. Choosing no file is a save that did not happen.
pub(crate) fn save_for_close(
    state: StateArc,
    editor_camera: Option<LevelEditorCameraState>,
    window: &mut Window,
    cx: &mut App,
) -> gpui::Task<Result<(), String>> {
    let current = state.read().scene.current_scene.clone();
    let dialog = current.is_none().then(|| save_as_dialog(&state));
    window.spawn(cx, async move |cx| {
        let path = match current {
            Some(path) => path,
            None => {
                let picked = match dialog {
                    Some(dialog) => dialog.save_file().await,
                    None => None,
                };
                let picked = picked.ok_or("no file was chosen for the level")?;
                picked.path().to_path_buf()
            }
        };
        let (answer, answered) = smol::channel::bounded(1);
        cx.update(|window, cx| {
            save_in_background(
                state,
                path,
                editor_camera,
                SaveKind::Level,
                window,
                cx,
                move |result, _, _| {
                    let result = result.as_ref().map(|_| ()).map_err(Clone::clone);
                    let _ = answer.try_send(result);
                },
            )
        })
        .map_err(|error| error.to_string())?;
        answered
            .recv()
            .await
            .unwrap_or_else(|_| Err("the save did not finish".to_owned()))
    })
}

/// Save in the background, then call `then(result)` on the UI thread (e.g.
/// for a success notification; failures are already notified). While the level is
/// held (`SceneDomain::is_held`) it calls that at once, with an error.
pub(crate) fn save_in_background(
    state: StateArc,
    path: PathBuf,
    editor_camera: Option<LevelEditorCameraState>,
    kind: SaveKind,
    window: &mut Window,
    cx: &mut App,
    then: impl FnOnce(&Result<SaveOutcome, String>, &mut Window, &mut App) + 'static,
) {
    if let Err(refused) = ensure_free(&state) {
        tell_failed(&refused, window, cx);
        then(&Err(refused), window, cx);
        return;
    }
    let number = NEXT_SAVE.fetch_add(1, Ordering::Relaxed);
    let epoch = state.read().scene.level_epoch;
    window
        .spawn(cx, async move |cx| {
            let work_state = state.clone();
            let work_path = path.clone();
            let (done, finished) = smol::channel::bounded(1);
            editor_task_queue::global().submit(
                editor_task_queue::TaskDescription::new(
                    "Save level",
                    "Save",
                    editor_task_queue::TaskDuration::Short,
                ),
                move |task| {
                    task.set_phase("Saving level");
                    // The path is of the level the save was asked for.
                    let is_open = work_state.read().scene.level_epoch == epoch;
                    let result = if is_open {
                        save_blocking(&work_state, &work_path, editor_camera, kind, number)
                    } else {
                        Err("Another level was opened before this one was saved".into())
                    };
                    let status = result.as_ref().map(|_| ()).map_err(Clone::clone);
                    let _ = done.try_send(result);
                    status
                },
            );
            let result = finished
                .recv()
                .await
                .unwrap_or_else(|_| Err("The save task ended without a result".into()));

            let asks = after_save(&state, &path, kind, epoch, &result);
            cx.update(|window, cx| {
                if let Err(error) = &result {
                    if !asks {
                        tell_failed(error, window, cx);
                    }
                }
                then(&result, window, cx);
                window.refresh();
            })
            .ok();
        })
        .detach();
}

fn tell_failed(error: &str, window: &mut Window, cx: &mut App) {
    let title = t!("Notification.Title.SaveScene").to_string();
    let message = t!("Notification.Message.SaveFailed", error => error).to_string();
    let notification = ui::notification::Notification::error(title).message(message);
    window.push_notification(notification, cx);
}

/// An error while the level is held. Asked before a save begins: one that fails
/// leaves the level unsaved, and here nothing was tried.
fn ensure_free(state: &StateArc) -> Result<(), String> {
    let why = state.read().scene.why_held();
    why.map_or(Ok(()), |why| Err(why.text()))
}

/// What the end of a save changes in the editor. `epoch` is the
/// `SceneDomain::level_epoch` of the level that was saved: when another one was
/// opened meanwhile, that keeps its own path, which its next save writes to.
/// `true` when the panel now asks what to do about a save that failed.
fn after_save(
    state: &StateArc,
    path: &std::path::Path,
    kind: SaveKind,
    epoch: u64,
    result: &Result<SaveOutcome, String>,
) -> bool {
    if let Err(error) = result {
        tracing::error!("Save of {} failed: {error}", path.display());
    }
    let mut open = state.write();
    if kind != SaveKind::Level || open.scene.level_epoch != epoch {
        return false;
    }
    match result {
        Ok(SaveOutcome::Saved) => {
            let before = open.scene.tab_file().map(std::path::Path::to_owned);
            open.scene.set_current_scene(Some(path.to_owned()), true);
            let all_saved = !open.scene.has_unsaved_changes;
            drop(open);
            if let Some(recovery) = crate::recovery::folder().filter(|_| all_saved) {
                // Under the name it had too: Save As from there is a save.
                crate::recovery::discard(&recovery, before.as_deref());
                crate::recovery::discard(&recovery, Some(path));
            }
            request_thumbnail_capture(state);
        }
        Ok(SaveOutcome::Superseded) => {}
        Err(error) => {
            open.scene.has_unsaved_changes = true;
            if error == one_file::CHANGED_BY_OTHERS {
                open.scene.pending_ask = Some(Ask::SaveOver);
                return true;
            }
        }
    }
    false
}

/// Ends when no save has to read the world or write any more, and no conversion
/// writes a level's files: a load would find files of both forms. A load that was
/// begun (`SceneDomain::begin_opening`) waits for this before it clears the
/// world: from there on [`snapshot`] refuses, so no other save starts.
///
/// It looks again and again and keeps no thread waiting.
pub(super) async fn saves_done(state: &StateArc) {
    let is_busy = || {
        let state = state.read();
        state.scene.is_saving() || state.scene.is_converting()
    };
    while is_busy() {
        smol::Timer::after(std::time::Duration::from_millis(16)).await;
    }
}

/// The whole level into the world, for the game of a Play that has started. It
/// waits for [`saves_done`]: a save may have begun before that Play and still has
/// to read the world, which is the editor's until this changes it.
pub(crate) async fn world_for_play(state: &StateArc) -> Result<(), String> {
    saves_done(state).await;
    regions::bring_closed_regions(state, regions::SLICE).await
}

/// Save now on the calling thread, in order with every other save. For
/// callers already off the UI thread (the AI tools); the editor uses
/// [`save_level`].
pub(crate) fn save_now(
    state: &StateArc,
    path: &std::path::Path,
    editor_camera: Option<LevelEditorCameraState>,
) -> Result<SaveOutcome, String> {
    ensure_free(state)?;
    let number = NEXT_SAVE.fetch_add(1, Ordering::Relaxed);
    let result = save_blocking(state, path, editor_camera, SaveKind::Level, number);
    if result.is_err() {
        state.write().scene.has_unsaved_changes = true;
    }
    result
}

/// Save As on the calling thread, for callers already off the UI thread: the
/// level is written to `path` and, as after the menu's Save As, lives there.
/// `epoch` is the `SceneDomain::level_epoch` of the level that was asked for.
/// It replaces a file like [`save_level`] does: who calls it refuses first.
pub(crate) fn save_as_now(
    state: &StateArc,
    path: &std::path::Path,
    editor_camera: Option<LevelEditorCameraState>,
    epoch: u64,
) -> Result<SaveOutcome, String> {
    if state.read().scene.level_epoch != epoch {
        return Err("Another level was opened before this one was saved".into());
    }
    // Refused before `after_save`, which marks a level unsaved: nothing was tried.
    ensure_free(state)?;
    let result = save_now(state, path, editor_camera);
    after_save(state, path, SaveKind::Level, epoch, &result);
    result
}

/// The whole save, on the calling thread (a background one in the editor).
fn save_blocking(
    state: &StateArc,
    path: &std::path::Path,
    editor_camera: Option<LevelEditorCameraState>,
    kind: SaveKind,
    number: u64,
) -> Result<SaveOutcome, String> {
    profiling::profile_scope!("level_editor::save");
    // Held over the write and what a failed one leaves unsaved.
    let _saving = Arc::clone(&state.read().scene.saving);
    let written = snapshot(state, path, editor_camera, kind)
        .and_then(|snapshot| write_coalesced(path, snapshot, number));
    if written.is_err() && kind == SaveKind::Level {
        state.write().scene.has_unsaved_changes = true;
        crate::ui::outside_changes::save_failed();
    }
    let outcome = written?;
    if kind == SaveKind::Level {
        // A plugin's file that could not be written is only logged: the level stays unsaved,
        // so its recovery copy is kept and closing asks.
        let scene = state.read().scene.shared_scene();
        if !crate::extend::unsaved_edits(&scene).is_empty() {
            state.write().scene.has_unsaved_changes = true;
        }
        crate::ui::streaming_findings::level_saved();
    }
    Ok(outcome)
}

/// What a save writes: the level as it is now.
pub(crate) fn snapshot(
    state: &StateArc,
    path: &std::path::Path,
    editor_camera: Option<LevelEditorCameraState>,
    kind: SaveKind,
) -> Result<level_io::LevelSnapshot, String> {
    // Disk scan: no lock held.
    let registry = classes::project_registry();

    // Snapshot under a read lock on the shared scene only (the editor-state
    // lock is released straight away), so the renderer keeps going. A level
    // save counts as saved from this point: later edits dirty it again.
    let (scene, settings, editor_data, saving, is_own_file, in_one_file) = {
        let mut state = state.write();
        // While Play runs the world is the game's: spawned objects, or
        // another level a script loaded. Saving it would write that over the
        // open level.
        let is_editors = kind == SaveKind::CopyBeforePlay && state.scene.play_has_not_the_world();
        if state.scene.is_play_mode() && !is_editors {
            return Err("Stop Play before saving: the world is the running game's".into());
        }
        if state.scene.is_loading() {
            return Err("The level is still loading: save when it has finished".into());
        }
        // Its files are being written in another form, or parts of it have come
        // into the world without their components.
        if let Some(why) = state.scene.why_held() {
            return Err(why.text());
        }
        if kind == SaveKind::Level {
            state.scene.has_unsaved_changes = false;
        }
        let editor_data: std::collections::BTreeMap<_, _> = crate::extend::editor_data()
            .filter_map(|data| Some((data.key.to_string(), (data.save)(&state)?)))
            .collect();
        let is_own_file = state.scene.current_scene.as_deref() == Some(path);
        let in_one_file = is_own_file && split_files::files_of(&state.scene.world()).is_none();
        (
            state.scene.shared_scene(),
            state.scene.world_settings.clone(),
            editor_data,
            Arc::clone(&state.scene.saving),
            is_own_file,
            in_one_file,
        )
    };
    // The whole old level would take the place of the header. `write_level` asks
    // again, when nobody else can write it.
    if in_one_file && level_files::objects_beside(path).is_some() {
        return Err(level_io::SPLIT_BY_OTHERS.into());
    }
    if kind == SaveKind::Level {
        crate::extend::run_save_hooks(&scene, path);
    }
    let scene = scene.read_traced();
    let mut snapshot = level_io::snapshot_level(&scene.world, &registry, editor_camera, settings);
    snapshot.editor_data = Some(editor_data);
    snapshot.saving = Some(saving);
    snapshot.in_one_file = in_one_file;
    // A copy over the level itself (Save as Default when that is the open one)
    // stays split: one file there would not be what the next save goes on from.
    if kind == SaveKind::Level || is_own_file {
        snapshot.split = split_files::files_of(&scene.world);
        if snapshot.split.is_none() {
            snapshot.file = Some(one_file::of(&scene.world));
        }
    } else {
        snapshot.copy_of = split_files::files_of(&scene.world);
    }
    Ok(snapshot)
}

type Waiter = std::sync::mpsc::Sender<Result<(), String>>;

/// The entry in [`WRITERS`] of a thread that writes the path. When the thread
/// panics the entry goes, or everybody who saves there later, and a load
/// ([`saves_done`]), would wait for it without end.
struct Writing<'a>(&'a std::path::Path);

impl Drop for Writing<'_> {
    fn drop(&mut self) {
        // Else it is gone already, and there may be the entry of another one.
        if std::thread::panicking() {
            let left = WRITERS.lock().remove(self.0);
            drop(left);
        }
    }
}

/// A snapshot waiting for the write in flight on its path to finish.
struct Pending {
    snapshot: level_io::LevelSnapshot,
    number: u64,
    /// Saves covered by this snapshot, waiting for its outcome.
    waiters: Vec<Waiter>,
}

#[derive(Default)]
struct PathWriter {
    pending: Option<Pending>,
}

/// Paths with a write in flight. A path is present exactly while one thread
/// is writing it; that thread also writes whatever waits in `pending`.
static WRITERS: std::sync::LazyLock<parking_lot::Mutex<HashMap<PathBuf, PathWriter>>> =
    std::sync::LazyLock::new(Default::default);

/// Size and modification time of the level as the editor last wrote it.
static OWN_STAMPS: std::sync::LazyLock<parking_lot::Mutex<HashMap<PathBuf, FileStamp>>> =
    std::sync::LazyLock::new(Default::default);

#[derive(Clone, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    /// Nanoseconds since the Unix epoch.
    modified: Option<u128>,
}

fn stamp_of(path: &std::path::Path) -> Option<FileStamp> {
    let meta = engine_fs::virtual_fs::metadata(path).ok()?;
    Some(FileStamp {
        len: meta.size,
        modified: meta.modified_ns,
    })
}

/// Whether the level at `path` is, as far as can be told, what the editor
/// itself last wrote (or is writing right now), so a reload on a file change
/// should be skipped: the scene already holds those contents.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "no reload on a file change asks yet")
)]
pub(crate) fn is_own_write(path: &std::path::Path) -> bool {
    if WRITERS.lock().contains_key(path) {
        return true;
    }
    match (OWN_STAMPS.lock().get(path), stamp_of(path)) {
        (Some(own), Some(now)) => *own == now,
        _ => false,
    }
}

/// Write `snapshot` to `path`, never concurrently with another write to it.
///
/// If a write to `path` is in flight, the snapshot waits: a newer one replaces
/// an older waiting one (latest wins) and this call returns the outcome of the
/// write that ends up covering it. A snapshot older than one already written
/// is stale and dropped ([`SaveOutcome::Superseded`]).
fn write_coalesced(
    path: &std::path::Path,
    snapshot: level_io::LevelSnapshot,
    number: u64,
) -> Result<SaveOutcome, String> {
    let mut waiters: Vec<Waiter> = Vec::new();
    {
        let mut writers = WRITERS.lock();
        match writers.get_mut(path) {
            Some(writer) => {
                if writer.pending.as_ref().is_some_and(|p| p.number > number) {
                    return Ok(SaveOutcome::Superseded);
                }
                let (tx, rx) = std::sync::mpsc::channel();
                let mut covered = writer
                    .pending
                    .take()
                    .map(|older| older.waiters)
                    .unwrap_or_default();
                covered.push(tx);
                writer.pending = Some(Pending {
                    snapshot,
                    number,
                    waiters: covered,
                });
                drop(writers);
                // The writing thread finishes the work; this one only waits
                // (it is a task worker, never the UI thread).
                return match rx.recv() {
                    Ok(Ok(())) => Ok(SaveOutcome::Saved),
                    Ok(Err(error)) => Err(error),
                    Err(_) => Err("The level writer ended without a result".into()),
                };
            }
            None => {
                writers.insert(path.to_path_buf(), PathWriter::default());
            }
        }
    }

    let _writing = Writing(path);
    let mut current = Some((snapshot, number));
    let mut own_result = None;
    while let Some((snapshot, number)) = current.take() {
        let result = write_one(path, snapshot, number);
        for waiter in waiters.drain(..) {
            let _ = waiter.send(result.as_ref().map(|_| ()).map_err(Clone::clone));
        }
        own_result.get_or_insert(result);
        let mut writers = WRITERS.lock();
        match writers.get_mut(path).and_then(|w| w.pending.take()) {
            Some(next) => {
                waiters = next.waiters;
                current = Some((next.snapshot, next.number));
            }
            None => {
                writers.remove(path);
            }
        }
    }
    own_result.expect("the first snapshot is always written")
}

/// Write one snapshot, unless a newer one already reached the file.
fn write_one(
    path: &std::path::Path,
    snapshot: level_io::LevelSnapshot,
    number: u64,
) -> Result<SaveOutcome, String> {
    if LAST_WRITTEN
        .lock()
        .get(path)
        .is_some_and(|&newest| number < newest)
    {
        return Ok(SaveOutcome::Superseded);
    }
    level_io::write_level(snapshot, path)?;
    LAST_WRITTEN.lock().insert(path.to_path_buf(), number);
    if let Some(stamp) = stamp_of(path) {
        OWN_STAMPS.lock().insert(path.to_path_buf(), stamp);
    }
    Ok(SaveOutcome::Saved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::{execute_command, SceneCommand};
    use crate::scene_edit::{ObjectType, SceneObjectData, Transform};
    use pulsar_scenedb::World;

    fn add_object(state: &mut LevelEditorState, name: &str) {
        execute_command(
            state,
            SceneCommand::AddObject {
                data: SceneObjectData {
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
                },
                parent_id: None,
            },
        );
    }

    fn state_with_object(name: &str) -> StateArc {
        let state = Arc::new(parking_lot::RwLock::new(LevelEditorState::new()));
        add_object(&mut state.write(), name);
        state
    }

    #[test]
    fn save_writes_the_level_and_clears_the_dirty_flag() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.level");
        let state = state_with_object("Crate");
        assert!(state.read().scene.has_unsaved_changes);

        let n = NEXT_SAVE.fetch_add(1, Ordering::Relaxed);
        assert!(matches!(
            save_blocking(&state, &path, None, SaveKind::Level, n),
            Ok(SaveOutcome::Saved)
        ));
        assert!(!state.read().scene.has_unsaved_changes);
        assert!(std::fs::read_to_string(&path).unwrap().contains("Crate"));
    }

    /// Its next save would write the open level over the one that was saved.
    #[test]
    fn a_save_that_ends_late_leaves_the_path_of_the_level_that_is_open() {
        let state = state_with_object("Crate");
        let open = std::path::Path::new("open.level");
        let epoch = state.read().scene.level_epoch;
        let opened = Some(open.to_path_buf());
        state.write().scene.set_current_scene(opened, false);
        let saved = std::path::Path::new("saved.level");
        let ended = Ok(SaveOutcome::Saved);
        after_save(&state, saved, SaveKind::Level, epoch, &ended);
        assert_eq!(state.read().scene.current_scene.as_deref(), Some(open));
    }

    /// Where a save of `held.level` stops: the hook says that it is there, and
    /// goes on when it is told to, with a panic if that is `true`.
    type Stop = (std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<bool>);
    static STOP: parking_lot::Mutex<Option<Stop>> = parking_lot::Mutex::new(None);
    /// Held by a test that uses [`STOP`].
    static STOPPED: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

    inventory::submit! {
        crate::extend::SaveHook {
            origin: pulsar_plugins::engine_origin!(),
            id: "test.stop",
            before_save: |_, path| {
                if !path.ends_with("held.level") {
                    return;
                }
                let stop = STOP.lock().take();
                if let Some((there, go_on)) = stop {
                    there.send(()).unwrap();
                    assert!(!go_on.recv().unwrap_or(false), "told to fail");
                }
            },
        }
    }

    /// The save would take the emptied world for the level, and delete its files.
    #[test]
    fn a_load_waits_for_a_save_that_did_not_read_the_world_yet() {
        use futures::FutureExt as _;
        let _one_at_a_time = STOPPED.lock();
        for fails in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("held.level");
            let state = state_with_object("Crate");
            let (there, is_there) = std::sync::mpsc::channel();
            let (go_on, told) = std::sync::mpsc::channel();
            *STOP.lock() = Some((there, told));
            let save = {
                let (state, path) = (state.clone(), path.clone());
                std::thread::spawn(move || save_now(&state, &path, None).is_ok())
            };
            is_there.recv().unwrap();

            state.write().scene.begin_opening(None);
            let waits = saves_done(&state).now_or_never().is_none();
            assert!(waits, "the load clears the world under the save");
            go_on.send(fails).unwrap();
            smol::block_on(saves_done(&state));
            let scene = state.read().scene.shared_scene();
            level_io::clear_for_hydration(&mut scene.write().world);

            assert_eq!(save.join().ok(), (!fails).then_some(true));
            if !fails {
                assert!(std::fs::read_to_string(&path).unwrap().contains("Crate"));
            }
        }
    }

    /// The level was one file when the save began.
    #[test]
    fn a_save_does_not_replace_a_level_that_is_split_meanwhile() {
        let _one_at_a_time = STOPPED.lock();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("held.level");
        let state = state_with_object("Crate");
        save_now(&state, &path, None).unwrap();
        {
            let mut state = state.write();
            state.scene.set_current_scene(Some(path.clone()), false);
            state.scene.has_unsaved_changes = true;
        }
        let (there, is_there) = std::sync::mpsc::channel();
        let (go_on, told) = std::sync::mpsc::channel();
        *STOP.lock() = Some((there, told));
        let save = {
            let (state, path) = (state.clone(), path.clone());
            std::thread::spawn(move || save_now(&state, &path, None).map(|_| ()))
        };
        is_there.recv().unwrap();

        level_files::split_into_regions(&path, "held.level", |_| Default::default()).unwrap();
        let object = || {
            let mut parts = std::fs::read_dir(level_files::objects_folder(&path)).unwrap();
            let part = parts.find_map(|it| Some(it.unwrap().path()).filter(|it| it.is_dir()));
            let file = std::fs::read_dir(part.unwrap()).unwrap().next();
            std::fs::read(file.unwrap().unwrap().path()).unwrap()
        };
        let theirs = (std::fs::read(&path).unwrap(), object());
        go_on.send(false).unwrap();
        assert_eq!(save.join().unwrap(), Err(level_io::SPLIT_BY_OTHERS.into()));
        assert_eq!((std::fs::read(&path).unwrap(), object()), theirs);
        assert!(state.read().scene.has_unsaved_changes);
    }

    /// It would read the header of one form and the objects of the other.
    #[test]
    fn a_load_waits_until_the_files_of_a_level_are_converted() {
        use futures::FutureExt as _;
        let state = state_with_object("Crate");
        let path = PathBuf::from("town.level");
        {
            let mut state = state.write();
            state.scene.set_current_scene(Some(path.clone()), false);
            state.scene.has_unsaved_changes = false;
        }
        let converting = state.read().scene.begin_converting(&path).unwrap();
        state.write().scene.begin_opening(Some(path));
        assert!(saves_done(&state).now_or_never().is_none());
        let held = converting.held;
        drop(converting.files);
        smol::block_on(saves_done(&state));
        drop(held);
    }

    /// The save would take what the game puts in the world for the level's.
    #[test]
    fn a_play_waits_for_a_save_that_did_not_read_the_world_yet() {
        use futures::FutureExt as _;
        let _one_at_a_time = STOPPED.lock();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("held.level");
        let state = state_with_object("Crate");
        let (there, is_there) = std::sync::mpsc::channel();
        let (go_on, told) = std::sync::mpsc::channel();
        *STOP.lock() = Some((there, told));
        let save = {
            let (state, path) = (state.clone(), path.clone());
            std::thread::spawn(move || save_now(&state, &path, None).is_ok())
        };
        is_there.recv().unwrap();

        state.write().scene.enter_play_mode();
        let mut world = Box::pin(world_for_play(&state));
        assert!(world.as_mut().now_or_never().is_none(), "it does not wait");
        go_on.send(false).unwrap();
        smol::block_on(world).unwrap();
        let scene = state.read().scene.shared_scene();
        level_io::clear_for_hydration(&mut scene.write().world);

        assert!(save.join().unwrap());
        assert!(std::fs::read_to_string(&path).unwrap().contains("Crate"));
    }

    #[test]
    fn a_writer_that_panics_lets_the_saves_behind_it_go() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.level");
        let state = state_with_object("Crate");
        WRITERS.lock().insert(path.clone(), PathWriter::default());
        let behind = {
            let (state, path) = (state.clone(), path.clone());
            std::thread::spawn(move || save_now(&state, &path, None).is_err())
        };
        while WRITERS.lock()[&path].pending.is_none() {
            std::thread::yield_now();
        }
        let failed = std::panic::catch_unwind(|| {
            let _writing = Writing(&path);
            panic!("told to fail");
        });
        assert!(failed.is_err());
        assert!(behind.join().unwrap(), "it was not written");
        assert!(!state.read().scene.is_saving());
        assert!(save_now(&state, &path, None).is_ok());
    }

    fn snapshot_of(state: &StateArc) -> level_io::LevelSnapshot {
        let scene = state.read().scene.shared_scene();
        let scene = scene.read();
        level_io::snapshot_level(
            &scene.world,
            &classes::project_registry(),
            None,
            Default::default(),
        )
    }

    fn only_level_files(dir: &std::path::Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn concurrent_saves_to_one_path_never_overlap_and_leave_a_whole_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.level");
        #[expect(clippy::needless_collect, reason = "built before any save starts")]
        let states: Vec<_> = (0..8)
            .map(|i| state_with_object(&format!("Obj{i}")))
            .collect();
        let threads: Vec<_> = states
            .into_iter()
            .map(|state| {
                let path = path.clone();
                std::thread::spawn(move || save_now(&state, &path, None))
            })
            .collect();
        for thread in threads {
            thread.join().unwrap().expect("every save succeeds");
        }
        // Whole, parseable JSON from exactly one of the saves; no staging
        // file left; nothing still marked in flight.
        let text = std::fs::read_to_string(&path).unwrap();
        serde_json::from_str::<serde_json::Value>(&text).expect("a whole level");
        assert_eq!(only_level_files(dir.path()), vec!["c.level".to_string()]);
        assert!(!WRITERS.lock().contains_key(&path));
        assert!(is_own_write(&path));
    }

    #[test]
    fn a_save_arriving_during_a_write_is_coalesced_and_latest_wins() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("d.level");
        // Pretend a write is in flight on this path.
        WRITERS.lock().insert(path.clone(), PathWriter::default());
        let mut numbers = Vec::new();
        let mut waiting = Vec::new();
        for name in ["First", "Second", "Third"] {
            let n = NEXT_SAVE.fetch_add(1, Ordering::Relaxed);
            numbers.push(n);
            let snapshot = snapshot_of(&state_with_object(name));
            let thread_path = path.clone();
            waiting.push(std::thread::spawn(move || {
                write_coalesced(&thread_path, snapshot, n)
            }));
            // Let it register as the pending one before the next arrives.
            while !WRITERS
                .lock()
                .get(&path)
                .and_then(|w| w.pending.as_ref())
                .is_some_and(|p| p.number == n)
            {
                std::thread::yield_now();
            }
        }
        assert!(!path.exists(), "nothing is written while one is in flight");

        // The in-flight write ends and hands over, as write_coalesced does.
        let next = WRITERS
            .lock()
            .get_mut(&path)
            .unwrap()
            .pending
            .take()
            .unwrap();
        let result = write_one(&path, next.snapshot, next.number);
        assert!(matches!(result, Ok(SaveOutcome::Saved)));
        for waiter in next.waiters {
            let _ = waiter.send(Ok(()));
        }
        WRITERS.lock().remove(&path);
        for thread in waiting {
            assert!(matches!(thread.join().unwrap(), Ok(SaveOutcome::Saved)));
        }
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(written.contains("Third"));
        assert!(!written.contains("First") && !written.contains("Second"));
    }

    // Windows refuses to replace a read-only file; Unix renames over it.
    #[cfg(windows)]
    #[test]
    fn a_failed_write_keeps_the_old_file_and_leaves_no_staging_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("e.level");
        let n = NEXT_SAVE.fetch_add(1, Ordering::Relaxed);
        save_blocking(&state_with_object("Old"), &path, None, SaveKind::Level, n).unwrap();
        // A read-only level cannot be replaced: the write fails after staging.
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&path, permissions).unwrap();

        let n = NEXT_SAVE.fetch_add(1, Ordering::Relaxed);
        let result = save_blocking(&state_with_object("New"), &path, None, SaveKind::Level, n);

        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        std::fs::set_permissions(&path, permissions).unwrap();
        assert!(result.is_err(), "replacing a read-only level fails");
        let kept = std::fs::read_to_string(&path).unwrap();
        assert!(kept.contains("Old") && !kept.contains("New"));
        assert_eq!(only_level_files(dir.path()), vec!["e.level".to_string()]);
        assert!(!WRITERS.lock().contains_key(&path), "the path is released");
    }

    /// A level with no file is asked for one (`save_or_ask`), and while a
    /// level loads the world is neither level, so nothing is written.
    #[test]
    fn nothing_is_saved_while_a_level_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.level");
        std::fs::write(&path, "old").unwrap();
        let state = state_with_object("Half");
        state.write().scene.begin_opening(None);

        let n = NEXT_SAVE.fetch_add(1, Ordering::Relaxed);
        assert!(save_blocking(&state, &path, None, SaveKind::Level, n).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "old");

        state.write().scene.finish_opening(None);
        let n = NEXT_SAVE.fetch_add(1, Ordering::Relaxed);
        assert!(save_blocking(&state, &path, None, SaveKind::Level, n).is_ok());
    }

    /// A level save keeps the viewport renderer's chunks of the voxel
    /// terrain's edits with the terrain's journal (asked while the renderer
    /// draws), and the level loads with them.
    #[test]
    fn an_older_snapshot_never_overwrites_a_newer_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("b.level");
        let older = NEXT_SAVE.fetch_add(1, Ordering::Relaxed);
        let newer = NEXT_SAVE.fetch_add(1, Ordering::Relaxed);

        assert!(matches!(
            save_blocking(
                &state_with_object("Newer"),
                &path,
                None,
                SaveKind::Level,
                newer
            ),
            Ok(SaveOutcome::Saved)
        ));
        assert!(matches!(
            save_blocking(
                &state_with_object("Older"),
                &path,
                None,
                SaveKind::Level,
                older
            ),
            Ok(SaveOutcome::Superseded)
        ));
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(written.contains("Newer") && !written.contains("Older"));
    }

    /// A disk with no room, for which a limit on how large a file may grow stands
    /// in: a write past it fails in its middle. The limit is a whole process's,
    /// so the save is made by another run of this program.
    #[cfg(unix)]
    #[test]
    fn a_full_disk_leaves_the_level_that_was() {
        // The signal of the limit would end the program where a full disk only
        // fails the write. macOS takes the variable that says where the libraries
        // are away from its own programs, the shell among them.
        const LIBRARIES: &str = "DYLD_FALLBACK_LIBRARY_PATH";
        let script = format!(
            "[ -z \"$LIBRARIES\" ] || export {LIBRARIES}=\"$LIBRARIES\"; \
             trap '' XFSZ; ulimit -f 64; exec \"$0\" \"$@\""
        );
        let output = std::process::Command::new("sh")
            .args(["-c", &script])
            .env("LIBRARIES", std::env::var_os(LIBRARIES).unwrap_or_default())
            .arg(std::env::current_exe().unwrap())
            .arg("ui::save::tests::the_save_on_a_full_disk")
            .args(["--exact", "--ignored", "--nocapture"])
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{said}\n{errors}");
        assert!(said.contains("1 passed"), "{said}");
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "run by a_full_disk_leaves_the_level_that_was, with a limit on the size of files"]
    fn the_save_on_a_full_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("g.level");
        save_now(&state_with_object("Old"), &path, None).unwrap();
        let old = std::fs::read(&path).unwrap();

        let large = state_with_object(&"New".repeat(100_000));
        assert!(save_now(&large, &path, None).is_err());
        assert!(
            large.read().scene.has_unsaved_changes,
            "it is still to save"
        );
        assert_eq!(std::fs::read(&path).unwrap(), old);
        assert_eq!(only_level_files(dir.path()), vec!["g.level".to_string()]);

        // There is room again.
        save_now(&state_with_object("Next"), &path, None).unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().contains("Next"));
    }

    /// One person edits, undoes and redoes while the level is saved again and
    /// again, each file is loaded into another world, and the scene is read:
    /// every file and every look at the scene shows a state it was in.
    #[test]
    fn saves_loads_undo_and_queries_at_once_see_whole_levels() {
        const STEPS: usize = 400;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("h.level");
        let state = state_with_object("First");
        let ids = |world: &World| -> Vec<String> {
            let mut ids: Vec<_> = (world.query::<&engine_backend::scene::StableId>())
                .map(|(_, id)| id.0.clone())
                .collect();
            ids.sort();
            ids
        };
        // The objects of every state the scene was in.
        let been = parking_lot::Mutex::new(std::collections::HashSet::new());
        let scene = state.read().scene.shared_scene();
        been.lock().insert(ids(&scene.read().world));
        let is_done = std::sync::atomic::AtomicBool::new(false);
        let is_done = &is_done;
        let whole = |found: Vec<String>, by: &str| {
            assert!(been.lock().contains(&found), "{by} saw {found:?}");
        };

        let (saved, read) = std::thread::scope(|threads| {
            let saves = threads.spawn(|| {
                let mut count = 0;
                while !is_done.load(Ordering::Acquire) || count == 0 {
                    save_now(&state, &path, None).unwrap();
                    let mut other = engine_backend::scene::new_scene();
                    level_io::load_from_file(&mut other.world, &path).unwrap();
                    whole(ids(&other.world), "a loaded level");
                    count += 1;
                }
                count
            });
            let reads = threads.spawn(|| {
                let mut count = 0;
                while !is_done.load(Ordering::Acquire) || count == 0 {
                    // Under the lock that the edit holds until it is noted.
                    let _editor = state.read();
                    whole(ids(&scene.read().world), "a query");
                    count += 1;
                }
                count
            });
            let mut random = 0x9E37_79B9_7F4A_7C15_u64;
            for step in 0..STEPS {
                random ^= random << 13;
                random ^= random >> 7;
                random ^= random << 17;
                let mut editor = state.write();
                match random % 4 {
                    0 | 1 => add_object(&mut editor, &format!("Step{step}")),
                    2 => drop(editor.scene.undo()),
                    _ => drop(editor.scene.redo()),
                }
                been.lock().insert(ids(&scene.read().world));
                drop(editor);
                std::thread::yield_now();
            }
            is_done.store(true, Ordering::Release);
            (saves.join().unwrap(), reads.join().unwrap())
        });
        assert!(saved > 0 && read > 0);

        // What is saved last is what the scene ended as.
        save_now(&state, &path, None).unwrap();
        let mut last = engine_backend::scene::new_scene();
        level_io::load_from_file(&mut last.world, &path).unwrap();
        assert_eq!(ids(&last.world), ids(&scene.read().world));
    }
}
