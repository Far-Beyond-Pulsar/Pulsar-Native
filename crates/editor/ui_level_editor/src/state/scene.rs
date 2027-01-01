//! Scene Domain — the actual level data (objects, hierarchy, play-mode snapshots)
//!
//! It holds the [`SharedScene`] (the `pulsar_scenedb::SceneDb` shared with the
//! renderer) plus the editor-only state around it: mode, file path, undo history.
//!
//! The `revision` counter is bumped on every mutation so that observer tasks
//! (running on the GPUI main thread) can detect changes made by background
//! threads (AI tools, asset import, etc.) and trigger a re-render.

use crate::scene_edit::history::followed::Before;
use crate::scene_edit::{self, ObjectId, SceneHistoryDelta, SceneHistorySnapshot, SceneObjectData};
use crate::world_settings_data::{WorldSettingsChange, WorldSettingsData};
use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::lock::{WorldReadGuard, WorldWriteGuard};
use engine_backend::scene::{SceneWorldExt as _, SharedScene};
use engine_fs::sync_status::SyncStatusStore;
use parking_lot::RwLock;
use plugin_editor_api::undo::{lock, DocumentId, History, SharedHistory, UndoEntry, UndoService};
use pulsar_scenedb::Entity;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

mod play_keep;

/// Undo/redo history depth cap. Each entry is a full
/// scene snapshot (`scene_edit::history::capture_history_snapshot`'s cost is
/// O(scene size) -- see that method's doc), so this bounds memory rather
/// than letting an unbounded session-long history grow forever. Not tuned
/// against a real project yet; a reasonable starting point for a v1.
/// Hard cap on retained undo/redo checkpoints. These contain scene snapshots,
/// so this is a memory and worst-case restore-cost limit, not just a UI limit.
/// Modelling takes many small steps, so the history is deep; the entries are
/// also held to the history's byte budget ([`SceneEdit::bytes`]).
const MAX_UNDO_HISTORY: usize = 256;

// ── Editor mode ────────────────────────────────────────────────────────────

/// Editor mode — either editing the scene or playing it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorMode {
    /// Editing mode — gizmos active, game thread paused.
    Edit,
    /// Play mode — game running, gizmos hidden.
    Play,
}

// ── Scene domain ──────────────────────────────────────────────────────────

/// Scene-level state — the authoritative source for all scene object data.
///
/// Fields:
/// - `scene` — the SceneDB scene shared with the renderer; read/edit its world directly.
/// - `editor_mode` — `Edit` or `Play`.
/// - `current_scene` — path to the currently open `.level` file on disk.
/// - `has_unsaved_changes` — set by every mutation, cleared on save.
/// - `revision` — monotonic counter bumped on every mutation.
/// - `snapshot` — play-mode snapshot captured on `enter_play_mode`.
#[derive(Clone)]
pub struct SceneDomain {
    /// The scene — single source of truth for all scene data. Panels read and
    /// edit its `World` directly (see [`Self::world`] / [`Self::world_mut`]).
    pub scene: SharedScene,
    /// Settings persisted alongside the current level's scene data.
    pub world_settings: WorldSettingsData,
    /// Bumped whenever the whole scene is rebuilt in place (leaving play
    /// mode). Objects are respawned, so anything caching entities must rebind
    /// when this moves.
    pub rebuild_epoch: u64,
    /// Snapshot of scene state when entering play mode (for reset on stop).
    /// Immutable snapshot captured before PIE; it carries parent links and
    /// component instances atomically.
    pub snapshot: Option<SceneHistorySnapshot>,
    /// Every entity alive when the snapshot was taken. Stop despawns the
    /// rest, including entities spawned during Play without a StableId
    /// (which the snapshot restore can't see).
    play_entities: Option<HashSet<Entity>>,
    /// The history put aside for a Play, and the changes to keep from it.
    play_keep: Arc<parking_lot::Mutex<play_keep::PlayKeep>>,
    /// Play started, and what is in closed regions is not in the world yet
    /// ([`super::regions::bring_closed_regions`]).
    pub(super) lacks_closed_regions: bool,
    /// Current editor mode.
    pub editor_mode: EditorMode,
    /// Bumped when a class update rebuilt placed instances, from
    /// whatever thread published it; the level editor redraws on a change.
    pub class_updates: u64,
    /// Currently open scene file path.
    pub current_scene: Option<PathBuf>,
    /// Bumped when another level is opened or created, not when this one is
    /// saved under another name. Unlike [`Self::current_scene`] it tells two
    /// never-saved levels apart.
    pub level_epoch: u64,
    /// The level file being loaded, until it is the current one or its load
    /// failed (see [`Self::begin_opening`]).
    opening: Option<PathBuf>,
    /// `opening` is only a guess: the first level panel has yet to choose its
    /// level (see [`Self::expect_opening`]).
    choosing: bool,
    /// A level is being loaded into the scene: its world is partly the old
    /// level and partly the new one, so nothing saves it.
    loading: bool,
    /// Whether the scene has unsaved changes.
    pub has_unsaved_changes: bool,
    /// Monotonic revision counter — bumped on every mutation so pollers
    /// (and the observer system) can detect external changes.
    pub revision: u64,
    /// How many times the user has changed the level (commands, undo, redo).
    /// Panels held still while a game plays show their own edits by it; what
    /// the game writes does not count.
    pub edit_count: u64,
    /// How many undo steps have been recorded, for callers that say how many
    /// one action made. Only grows: the history's length stops at its cap.
    pub(crate) recorded_steps: u64,
    /// Set by callers without a renderer handle (the AI tools) after undo/redo,
    /// which may change the selection; the panel poller takes it and points
    /// the gizmo at the restored selection.
    pub pending_selection_sync: bool,
    /// The level's undo history: one entry per
    /// mutating `SceneCommand` (`execute_command` commits them) or plugin
    /// edit (a sculpt stroke), in the order they were made, bounded at
    /// [`MAX_UNDO_HISTORY`]. Registered with the host's `UndoService` under
    /// the level's file (see [`Self::set_current_scene`]).
    pub(super) history: SharedHistory<SceneEdit>,
    /// Objects in closed regions that another program changed, as the history
    /// knows them ([`Self::bring_history_up_to_date`]).
    pub(super) unfollowed: Before,
    /// The host's undo histories, when the editor was given them: the
    /// level's history is registered there under its file.
    pub undo_service: Option<UndoService>,
    /// `current_scene` as the undo service knows it. Working it out asks the
    /// disk, so a level load does it on its own thread.
    document: Option<DocumentId>,
    /// The editor's `construct` pump: an editing session over this scene,
    /// run once per viewport frame (`engine_backend::scene::construct_pump`).
    /// Suspended while a Play-in-Editor game owns the world (the world's one
    /// owner at a time, `docs/public/docs/engine-dev/scene-data/component-lifecycle.md`, "The session") and resumed
    /// with one rescan when [`Self::exit_play_mode`] restored the snapshot.
    pub construct_pump: engine_backend::scene::EditorConstructPump,
    /// The shared editing session over this scene, while one is open
    /// (`core::collab`). Local edits are recorded into it, remote ones
    /// arrive through [`Self::pump_collab`], and undo/redo become the
    /// participant's own.
    pub collab: Option<Arc<parking_lot::Mutex<crate::core::collab::LevelCollab>>>,
    /// Wakes the loop that takes what a session left for the editor.
    pub collab_wake: crate::core::collab::CollabWake,
    /// The level held open in the project session (`core::collab::session`).
    pub shared_level: crate::core::collab::session::SharedLevel,
    /// Why a command did nothing, for the panel to show as a notification.
    pub pending_notice: Option<String>,
    /// Why a write that runs on its own (an undo of "Apply to class") failed,
    /// for the panel to show like [`Self::pending_notice`].
    pub(crate) write_failure: Arc<parking_lot::Mutex<Option<String>>>,
    /// What the panel has to do because another program changed the level's
    /// file.
    pub(crate) pending_ask: Option<super::outside::Ask>,
    /// Shared with every snapshot that is still to be written.
    pub(crate) saving: Arc<()>,
    /// Shared with whoever needs the level to stay as it is
    /// ([`super::held::Held`]).
    pub(super) held: Arc<()>,
    /// Shared with who writes the level's files in the other form. Another level
    /// that opens keeps it: its load waits for them too.
    pub(super) converting: Arc<()>,
    /// See [`Self::have_converted`].
    pub(super) is_converted: bool,
    /// Whether this copy of a multi-user project may be edited
    /// ([`Self::is_out_of_sync`]).
    pub(crate) sync: &'static SyncStatusStore,
}

/// One undoable change to a level.
#[derive(Debug)]
pub enum SceneEdit {
    /// A command's before/after state of the objects it touched.
    Scene(Box<SceneHistoryDelta>),
    /// A plugin's own undo step (a sculpt stroke: the edits it appended).
    Extension(Box<dyn crate::extend::ExtensionUndo>),
    /// A change in World Settings ([`SceneDomain::edit_world_settings`]).
    Settings(Box<WorldSettingsChange>),
}

impl UndoEntry for SceneEdit {
    fn label(&self) -> String {
        match self {
            SceneEdit::Scene(delta) => delta
                .label
                .as_ref()
                .map(|label| label.text())
                .unwrap_or_default(),
            SceneEdit::Extension(edit) => edit.label(),
            SceneEdit::Settings(_) => {
                scene_edit::history::UndoLabel::Key("LevelEditor.Undo.WorldSettings").text()
            }
        }
    }

    fn merge(&mut self, next: &Self) -> bool {
        let (last, next) = match (self, next) {
            (SceneEdit::Scene(last), SceneEdit::Scene(next)) => (last, next),
            (SceneEdit::Settings(last), SceneEdit::Settings(next)) => return last.merge(next),
            _ => return false,
        };
        // The same objects, changed again by the same typing.
        if last.run.is_none() || last.run != next.run || last.overtaken {
            return false;
        }
        last.after = next.after.clone();
        true
    }

    fn bytes(&self) -> usize {
        match self {
            SceneEdit::Scene(delta) => {
                delta.before.estimated_bytes() + delta.after.estimated_bytes()
            }
            SceneEdit::Extension(_) | SceneEdit::Settings(_) => 0,
        }
    }
}

const OVERTAKEN_UNDO_NOTICE: &str = "Someone else changed this object after your edit, \
     and undo would take their change back too. Undo again to do it anyway.";

const PARTLY_LEFT_OUT_NOTICE: &str = "Another program changed some of the same values after \
     your edit. They stay as they are in the files.";

const STALE_SELECTION_NOTICE: &str = "The selection inside this object was dropped: what it \
    held has been replaced since (its file changed). Nothing was changed; select again.";

/// The undo step of an edit of sub-objects (a move, a delete): the edit that takes it back, and after an undo the
/// edit that does it again. The handles in them are the kind's, as each apply left them.
#[derive(Debug)]
struct InstanceUndo {
    /// The locale key of the step's name.
    label: &'static str,
    object_id: String,
    /// What the handles were counted over (`sub_object_numbering`) when the step was made.
    numbering: u64,
    inverse: engine_backend::scene::pick::InstanceEdit,
    redo: Option<engine_backend::scene::pick::InstanceEdit>,
}

impl InstanceUndo {
    /// Applies `edit` to the object's sub-objects; the edit that takes it back.
    fn apply(
        &self,
        scene: &mut SceneDomain,
        edit: &engine_backend::scene::pick::InstanceEdit,
    ) -> Option<engine_backend::scene::pick::InstanceEdit> {
        use engine_backend::scene::pick::{commit_numbered_edit, sync_instance_proxy, EditError};
        use engine_backend::scene::SceneWorldExt;
        let applied = {
            let mut world = scene.world_mut();
            let object = world.entity_for(&self.object_id)?;
            let applied = commit_numbered_edit(&mut world, object, edit, self.numbering);
            sync_instance_proxy(&mut world);
            applied
        };
        if applied == Err(EditError::Renumbered) {
            tracing::warn!("a sub-object step is not applied: the object was renumbered since");
            scene.pending_notice = Some(
                "This step was not applied: what it edited has been replaced since (its file \
                 changed), so it would have changed other things. The step was dropped."
                    .to_string(),
            );
        }
        applied.ok()
    }
}

impl crate::extend::ExtensionUndo for InstanceUndo {
    fn label(&self) -> String {
        scene_edit::history::UndoLabel::Key(self.label).text()
    }

    fn undo(&mut self, scene: &mut SceneDomain) -> bool {
        self.redo = self.apply(scene, &self.inverse);
        self.redo.is_some()
    }

    fn redo(&mut self, scene: &mut SceneDomain) -> bool {
        let Some(redo) = self.redo.take() else {
            return false;
        };
        let Some(inverse) = self.apply(scene, &redo) else {
            return false;
        };
        self.inverse = inverse;
        true
    }
}

fn new_history() -> SharedHistory<SceneEdit> {
    Arc::new(std::sync::Mutex::new(History::with_capacity(
        MAX_UNDO_HISTORY,
    )))
}

impl Default for SceneDomain {
    fn default() -> Self {
        Self {
            scene: Arc::new(RwLock::new(engine_backend::scene::new_scene())),
            world_settings: WorldSettingsData::default(),
            rebuild_epoch: 0,
            snapshot: None,
            play_entities: None,
            play_keep: Default::default(),
            lacks_closed_regions: false,
            editor_mode: EditorMode::Edit,
            class_updates: 0,
            current_scene: None,
            level_epoch: 0,
            opening: None,
            choosing: false,
            loading: false,
            has_unsaved_changes: false,
            revision: 0,
            edit_count: 0,
            recorded_steps: 0,
            pending_selection_sync: false,
            history: new_history(),
            undo_service: None,
            document: None,
            construct_pump: engine_backend::scene::EditorConstructPump::new(),
            collab: None,
            collab_wake: Default::default(),
            shared_level: Default::default(),
            pending_notice: None,
            write_failure: Arc::default(),
            pending_ask: None,
            unfollowed: Before::default(),
            saving: Arc::default(),
            held: Arc::default(),
            converting: Arc::default(),
            is_converted: false,
            sync: engine_fs::sync_status::store(),
        }
    }
}

impl SceneDomain {
    /// Make the lightweight scene copy used by read-only tool UI queries.
    ///
    /// Tool-mode toolbar/status generation needs the editor fields and a
    /// shared scene handle, but never needs undo snapshots. Cloning those
    /// here made toolbar refresh cost grow with voxel history size.
    pub(crate) fn clone_for_tool_query(&self) -> Self {
        Self {
            scene: Arc::clone(&self.scene),
            world_settings: self.world_settings.clone(),
            rebuild_epoch: self.rebuild_epoch,
            snapshot: None,
            play_entities: None,
            play_keep: Default::default(),
            lacks_closed_regions: false,
            editor_mode: self.editor_mode,
            class_updates: self.class_updates,
            current_scene: self.current_scene.clone(),
            level_epoch: self.level_epoch,
            opening: self.opening.clone(),
            choosing: self.choosing,
            loading: self.loading,
            has_unsaved_changes: self.has_unsaved_changes,
            revision: self.revision,
            edit_count: self.edit_count,
            recorded_steps: self.recorded_steps,
            pending_selection_sync: self.pending_selection_sync,
            history: new_history(),
            undo_service: self.undo_service.clone(),
            document: self.document.clone(),
            construct_pump: self.construct_pump.clone(),
            collab: self.collab.clone(),
            collab_wake: self.collab_wake.clone(),
            shared_level: Default::default(),
            pending_notice: None,
            write_failure: Arc::default(),
            pending_ask: None,
            unfollowed: Before::default(),
            saving: Arc::default(),
            held: Arc::default(),
            converting: Arc::default(),
            is_converted: false,
            sync: self.sync,
        }
    }

    // ── The world ─────────────────────────────────────────────────────────

    /// Read access to the scene's `World`. Holds the scene lock for as long as
    /// the guard lives.
    ///
    /// The read is recursive: it is granted even while a writer waits, so a
    /// caller that holds one `world()` guard and calls a helper that takes
    /// another (`require_object` under `level_editor_get_hierarchy`) cannot
    /// deadlock. A plain `read()` queues behind a waiting writer (the render
    /// thread writes the scene every frame), the writer waits for the first
    /// guard, and the UI thread then waits for the writer for good.
    #[track_caller]
    pub fn world(&self) -> WorldReadGuard<'_> {
        WorldReadGuard(self.scene.read_recursive_at(std::panic::Location::caller()))
    }

    /// Write access to the scene's `World`. Same locking rule as [`Self::world`].
    #[track_caller]
    pub fn world_mut(&self) -> WorldWriteGuard<'_> {
        WorldWriteGuard(self.scene.write_at(std::panic::Location::caller()))
    }

    /// Monotonic count of every mutation the world has recorded -- what panel
    /// frame pumps compare to notice the scene changed.
    #[track_caller]
    pub fn world_revision(&self) -> u64 {
        self.scene
            .read_at(std::panic::Location::caller())
            .world
            .revision()
    }

    /// The shared scene handle, for consumers that must hold the same world the
    /// editor mutates (the PIE host handing its world to the guest, the renderer).
    pub fn shared_scene(&self) -> SharedScene {
        Arc::clone(&self.scene)
    }

    // ── Selection ─────────────────────────────────────────────────────────

    pub fn selected_object(&self) -> Option<ObjectId> {
        scene_edit::objects::get_selected_object_id(&self.world())
    }

    pub fn select_object(&mut self, object_id: Option<ObjectId>) {
        scene_edit::objects::select_object(&mut self.world_mut(), object_id.as_deref());
    }

    /// Every selected object, in pick order (the primary last).
    pub fn selected_objects(&self) -> Vec<ObjectId> {
        scene_edit::objects::selected_object_ids(&self.world())
    }

    /// Select exactly `ids`, in pick order (the last becomes the primary).
    pub fn select_objects(&mut self, ids: &[ObjectId]) {
        scene_edit::objects::select_objects(&mut self.world_mut(), ids);
    }

    pub fn get_selected_object(&self) -> Option<SceneObjectData> {
        scene_edit::objects::get_selected_object(&self.world())
    }

    // ── Scene traversal ───────────────────────────────────────────────────

    // ── Editor mode helpers ──────────────────────────────────────────────

    pub fn is_edit_mode(&self) -> bool {
        self.editor_mode == EditorMode::Edit
    }

    pub fn is_play_mode(&self) -> bool {
        self.editor_mode == EditorMode::Play
    }

    // ── Revision tracking ────────────────────────────────────────────────

    /// Bump the revision counter and optionally mark the scene as unsaved.
    pub fn bump_revision(&mut self, marks_unsaved: bool) {
        self.revision = self.revision.saturating_add(1);
        if marks_unsaved {
            self.has_unsaved_changes = true;
        }
    }

    // ── Undo/redo ────────────────────────────────────
    //
    // v1, correctness-first: whole-scene snapshot per step, no per-command
    // diffing. `commands.rs::execute_command` is the sole call site that
    // commits scene edits -- it captures the pre-state before running a
    // mutating command and commits it here only if the command actually
    // changed something, so no-op commands and selection changes never
    // clutter the history. `undo`/`redo` themselves are not run through
    // `execute_command` -- they have their own pre/post semantics (push onto
    // the *other* stack) that don't fit that flow.
    //
    // Restores write through the World like any edit, so the renderer and
    // every change watch follow them; nothing needs a resync afterward.

    /// Capture the scene's current state for later restore. Exposed so
    /// `execute_command` can capture *before* running a command (the state
    /// undo should return to), not after.
    pub fn capture_history_snapshot(&self) -> SceneHistorySnapshot {
        scene_edit::history::capture_history_snapshot(&self.world())
    }

    /// Show the level stored at `path` (`None`: a never-saved one), and use
    /// its history. `keep_history` carries the edits made so far over, for
    /// the same level saved under a new name; opening or creating a level
    /// starts from that level's own history instead, so an undo never
    /// applies another level's edits.
    pub fn set_current_scene(&mut self, path: Option<PathBuf>, keep_history: bool) {
        let document = path.as_deref().map(DocumentId::for_path);
        self.set_current_scene_as(path, document, keep_history);
    }

    /// [`Self::set_current_scene`] with the file's id already worked out
    /// (`DocumentId::for_path`, off the UI thread).
    pub fn set_current_scene_as(
        &mut self,
        path: Option<PathBuf>,
        document: Option<DocumentId>,
        keep_history: bool,
    ) {
        // Another level replaces the one the session shares: leave it rather
        // than send the new level over the old one's edits.
        if !keep_history && self.collab.is_some() {
            tracing::warn!(
                "a level was opened while a shared session was open; the session was left"
            );
            self.stop_collab();
        }
        self.current_scene = path;
        if !keep_history {
            self.history = new_history();
            self.unfollowed = Before::default();
            self.level_epoch = self.level_epoch.wrapping_add(1);
            self.held = Arc::default();
            self.is_converted = false;
        }
        self.document = document;
        self.adopt_history();
    }

    fn adopt_history(&self) {
        if let (Some(service), Some(document)) = (&self.undo_service, &self.document) {
            service.adopt(document, &self.history);
        }
    }

    /// A load of the level at `path` was requested (`None`: a new level).
    /// [`Self::current_scene`] follows only when the load is done, minutes
    /// later for a large level; until then [`Self::tab_file`] answers for it.
    pub fn begin_opening(&mut self, path: Option<PathBuf>) {
        self.opening = path;
        self.choosing = false;
        self.loading = true;
    }

    /// The level to open is still being chosen; the tab stands for `path`
    /// until [`Self::begin_opening`] says which it is.
    pub fn expect_opening(&mut self, path: Option<PathBuf>) {
        self.opening = path;
        self.choosing = true;
        self.loading = false;
    }

    /// Whether the level to open is still being chosen.
    pub fn is_choosing(&self) -> bool {
        self.choosing
    }

    /// No level could be chosen. A level opened meanwhile stays.
    pub fn stop_choosing(&mut self) {
        if self.choosing {
            self.opening = None;
            self.choosing = false;
        }
    }

    /// The load of `path` ended, loaded or not. A later request for another
    /// level stays.
    pub fn finish_opening(&mut self, path: Option<&Path>) {
        if self.opening.as_deref() == path {
            self.opening = None;
            self.loading = false;
        }
    }

    /// The render pipeline the level asks for (World Settings), or that it asks
    /// for none; `None` while the level is chosen or read and nobody knows yet.
    pub fn render_pipeline(&self) -> Option<Option<String>> {
        let pipeline = self.world_settings.render_pipeline.clone();
        let known = pipeline.is_some() || !(self.choosing || self.loading);
        known.then_some(pipeline)
    }

    /// Whether a level is being loaded into the scene.
    pub fn is_loading(&self) -> bool {
        self.loading
    }

    /// The file the editor's tab stands for: the level being loaded, else the
    /// open one. Opening a file looks for its tab by this, so a level that is
    /// still loading gets its tab activated, not a second editor (a second
    /// scene, renderer and viewport).
    pub fn tab_file(&self) -> Option<&Path> {
        self.opening.as_deref().or(self.current_scene.as_deref())
    }

    /// Whether something would be lost if the level closed now. A save that is
    /// not over yet may still fail, or leave something out.
    pub fn is_unsaved(&self) -> bool {
        self.has_unsaved_changes || self.is_saving()
    }

    /// Use the host's undo histories from now on, keeping the edits made
    /// so far.
    pub fn set_undo_service(&mut self, service: UndoService) {
        self.undo_service = Some(service);
        self.adopt_history();
    }

    /// The level's history, for menus and the host's undo service.
    pub fn history(&self) -> &SharedHistory<SceneEdit> {
        &self.history
    }

    /// Commit a previously captured pre-state as one undoable edit. Called
    /// by `execute_command` only when the command it preceded actually
    /// changed something.
    pub fn commit_undo_checkpoint(
        &mut self,
        pre_state: SceneHistorySnapshot,
        post_state: SceneHistorySnapshot,
    ) {
        self.commit_labeled_checkpoint(pre_state, post_state, None);
    }

    /// [`Self::commit_undo_checkpoint`], named for the Edit menu by the
    /// locale key `label`.
    pub fn commit_labeled_checkpoint(
        &mut self,
        pre_state: SceneHistorySnapshot,
        post_state: SceneHistorySnapshot,
        label: Option<scene_edit::history::UndoLabel>,
    ) {
        self.commit_run_checkpoint(pre_state, post_state, label, None);
    }

    /// [`Self::commit_labeled_checkpoint`] for one change of a value being
    /// typed: changes of the same `run` are one undo step.
    pub fn commit_run_checkpoint(
        &mut self,
        pre_state: SceneHistorySnapshot,
        post_state: SceneHistorySnapshot,
        label: Option<scene_edit::history::UndoLabel>,
        run: Option<u64>,
    ) {
        let reselects = (pre_state.selection != post_state.selection)
            .then(|| (pre_state.selection.clone(), post_state.selection.clone()));
        self.recorded_steps += 1;
        let mut history = lock(&self.history);
        history.push(SceneEdit::Scene(Box::new(SceneHistoryDelta {
            before: pre_state,
            after: post_state,
            label,
            overtaken: false,
            run,
            reselects,
        })));
        // Only a run is left open for the next change to join.
        if run.is_none() {
            history.seal();
        }
    }

    /// Record a finished gizmo drag as one undo step, however many
    /// objects it moved. The renderer moves the objects directly while
    /// dragging; this captures them as they were (by briefly putting the
    /// starting transforms back, so a placed class's overrides are captured
    /// the same way as any edit) and as they are now.
    pub fn record_gizmo_drag(
        &mut self,
        moved: &[(Entity, engine_backend::scene::TransformValue)],
    ) -> bool {
        use engine_backend::scene::{Transform, TransformValue};
        // A drag of a selection proxy edits the sub-objects it stands for, not an object.
        let proxy = {
            let world = self.world();
            moved.iter().copied().find(|(entity, _)| {
                world
                    .get::<engine_backend::scene::pick::InstanceProxy>(*entity)
                    .is_some()
            })
        };
        if let Some((proxy, before)) = proxy {
            return self.record_instance_move(proxy, before);
        }
        let shared_pair: Option<(crate::core::collab::Capture, crate::core::collab::Capture)>;
        // (entity, id, before, now) for each object that actually moved.
        let changed: Vec<(Entity, String, TransformValue, TransformValue)> = {
            let mut world = self.world_mut();
            let changed: Vec<_> = moved
                .iter()
                .filter_map(|&(entity, before)| {
                    let id = world.stable_id_of(entity)?.to_string();
                    let now = world.get::<Transform>(entity).map(|t| t.load())?;
                    (now != before).then_some((entity, id, before, now))
                })
                .collect();
            for (entity, _, before, _) in &changed {
                if let Some(mut transform) = world.get_mut::<Transform>(*entity) {
                    transform.set(*before);
                }
            }
            changed
        };
        if changed.is_empty() {
            return false;
        }
        let ids: Vec<String> = changed.iter().map(|(_, id, _, _)| id.clone()).collect();
        // A previewed pose is not the level's: take it off before capturing.
        crate::extend::run_edit_hooks(&self.scene, Some(&ids));
        crate::extend::begin_recording(&self.scene, &ids);
        let (pre, shared_pre, starts) = {
            let mut world = self.world_mut();
            let pre = scene_edit::history::capture_history_subset(&world, &ids);
            let shared_pre = self.collab.as_ref().map(|s| s.lock().capture(&world, &ids));
            // What the drag changed, over what the level holds.
            let mut starts = Vec::with_capacity(changed.len());
            for &(entity, _, before, now) in &changed {
                if let Some(mut transform) = world.get_mut::<Transform>(entity) {
                    let start = transform.load();
                    let mut next = start;
                    if now.position != before.position {
                        next.position = now.position;
                    }
                    if now.rotation != before.rotation {
                        next.rotation = now.rotation;
                    }
                    if now.scale != before.scale {
                        next.scale = now.scale;
                    }
                    transform.set(next);
                    starts.push((entity, start));
                }
            }
            (pre, shared_pre, starts)
        };
        // A tool may keep the drag (auto-key, recording).
        if crate::extend::take_recorded(&self.scene, &ids) {
            return true;
        }
        let post = {
            let mut world = self.world_mut();
            // A kind may take the drag into its own data (scale into the
            // shape), in this same step.
            for (entity, start) in &starts {
                for bake in crate::extend::transform_bakes() {
                    (bake.bake)(&mut world, *entity, start);
                }
            }
            let post = scene_edit::history::capture_history_subset(&world, &ids);
            shared_pair = shared_pre.map(|pre| {
                (
                    pre,
                    self.collab
                        .as_ref()
                        .map(|s| s.lock().capture(&world, &ids))
                        .unwrap_or_default(),
                )
            });
            post
        };
        self.commit_labeled_checkpoint(
            pre,
            post,
            Some(scene_edit::history::UndoLabel::Key("LevelEditor.Undo.Move")),
        );
        // The renderer moved the objects itself, so no command has said that
        // the level changed.
        self.bump_revision(true);
        if let (Some(session), Some((before, after))) = (&self.collab, shared_pair) {
            if let Err(error) = session.lock().record(&before, &after) {
                tracing::warn!("a shared move was not accepted: {error:?}");
            }
        }
        true
    }

    /// A finished drag of a selection proxy: the kind that holds the sub-objects applies the
    /// move, and the edit that undoes it is one undo step. Whatever happens the proxy is put
    /// back where its sub-object is. A shared session refuses it unless a plugin shares
    /// the object's sub-object edits (`crate::extend::SharedEdits`).
    fn record_instance_move(
        &mut self,
        proxy: Entity,
        before: engine_backend::scene::TransformValue,
    ) -> bool {
        use engine_backend::scene::pick::{
            commit_instance_edit, drop_stale_instance_selection, proxy_move, sub_object_numbering,
            sync_instance_proxy,
        };
        let shared = self.collab.is_some();
        let applied = {
            let mut world = self.world_mut();
            let Some((layer, edit)) = proxy_move(&world, proxy, before) else {
                let layer = world
                    .get::<engine_backend::scene::pick::InstanceProxy>(proxy)
                    .map(|marker| marker.layer);
                if layer.is_some_and(|layer| drop_stale_instance_selection(&mut world, layer)) {
                    sync_instance_proxy(&mut world);
                    drop(world);
                    self.pending_notice = Some(STALE_SELECTION_NOTICE.to_string());
                }
                return false;
            };
            let id = world.stable_id_of(layer).map(str::to_string);
            let applied = match id {
                Some(_) if shared && !crate::extend::shared_sub_objects(&world, layer) => {
                    tracing::warn!("these sub-objects cannot be moved in a shared session yet");
                    None
                }
                Some(id) => match commit_instance_edit(&mut world, layer, &edit) {
                    Ok(inverse) => Some((id, sub_object_numbering(&world, layer), inverse)),
                    Err(error) => {
                        tracing::warn!("the move was not applied: {error:?}");
                        None
                    }
                },
                None => None,
            };
            sync_instance_proxy(&mut world);
            applied
        };
        let Some((object_id, numbering, inverse)) = applied else {
            return false;
        };
        self.commit_extension_edit(Box::new(InstanceUndo {
            label: "LevelEditor.Undo.Move",
            object_id,
            numbering,
            inverse,
            redo: None,
        }));
        self.bump_revision(true);
        true
    }

    /// The selected object that has sub-objects selected inside it, and what they are called.
    /// While there is one, a command on the whole object is meant for them.
    fn live_sub_selection(&self) -> Option<(Entity, &'static str)> {
        let world = self.world();
        let object = world.selection().into_iter().find(|&object| {
            engine_backend::scene::pick::live_instance_selection(&world, object)
                .is_some_and(|selection| !selection.set.is_empty())
        })?;
        let noun = engine_backend::scene::pick::sub_object_summary(&world, object)
            .map_or("parts", |summary| summary.noun);
        Some((object, noun))
    }

    /// Drops the sub-object selections of the selected objects whose handles were numbered anew
    /// since, and says so in [`Self::pending_notice`]; whether there was one. A command meant
    /// for those sub-objects must then do nothing, not fall through to the whole object.
    fn drop_stale_sub_selections(&mut self) -> bool {
        use engine_backend::scene::pick::{drop_stale_instance_selection, sync_instance_proxy};
        use engine_backend::scene::SceneWorldExt;
        let mut dropped = false;
        {
            let mut world = self.world_mut();
            for object in world.selection() {
                dropped |= drop_stale_instance_selection(&mut world, object);
            }
            if dropped {
                sync_instance_proxy(&mut world);
            }
        }
        if dropped {
            self.pending_notice = Some(STALE_SELECTION_NOTICE.to_string());
        }
        dropped
    }

    /// Delete on a selection holding sub-objects: their kind deletes them, as one undo step, or
    /// nothing happens and [`Self::pending_notice`] says why. `None` without such a selection
    /// (the command is for the objects); otherwise whether anything was deleted.
    pub fn delete_selected_sub_objects(&mut self) -> Option<bool> {
        use engine_backend::scene::pick::{
            commit_instance_edit, sub_object_numbering, sync_instance_proxy, InstanceEdit,
        };
        if self.drop_stale_sub_selections() {
            return Some(false);
        }
        let (object, noun) = self.live_sub_selection()?;
        let shared = self.collab.is_some();
        let applied = {
            let mut world = self.world_mut();
            let set = engine_backend::scene::pick::live_instance_selection(&world, object)?
                .set
                .clone();
            let id = world.stable_id_of(object).map(str::to_string);
            let applied = match id {
                Some(id) if !shared || crate::extend::shared_sub_objects(&world, object) => {
                    commit_instance_edit(&mut world, object, &InstanceEdit::Delete { set })
                        .ok()
                        .map(|inverse| (id, sub_object_numbering(&world, object), inverse))
                }
                _ => None,
            };
            sync_instance_proxy(&mut world);
            applied
        };
        let Some((object_id, numbering, inverse)) = applied else {
            self.pending_notice = Some(format!(
                "The selected {noun} cannot be deleted yet, so nothing was deleted. To delete \
                 the whole object, click it in the hierarchy, then delete it."
            ));
            return Some(false);
        };
        self.commit_extension_edit(Box::new(InstanceUndo {
            label: "LevelEditor.Undo.Delete",
            object_id,
            numbering,
            inverse,
            redo: None,
        }));
        self.bump_revision(true);
        Some(true)
    }

    /// Duplicate would copy the whole object, so with sub-objects selected it is refused (none
    /// can be duplicated yet) and [`Self::pending_notice`] says why. Whether it was refused.
    pub fn refuse_duplicate_of_sub_objects(&mut self) -> bool {
        if self.drop_stale_sub_selections() {
            return true;
        }
        let Some((_, noun)) = self.live_sub_selection() else {
            return false;
        };
        self.pending_notice = Some(format!(
            "The selected {noun} cannot be duplicated yet, so nothing was duplicated. To \
             duplicate the whole object, click it in the hierarchy, then duplicate it."
        ));
        true
    }

    /// Copy and cut take whole objects, so with sub-objects selected they are
    /// refused and [`Self::pending_notice`] says why. Whether it was refused.
    pub fn refuse_copy_of_sub_objects(&mut self) -> bool {
        if self.drop_stale_sub_selections() {
            return true;
        }
        let Some((_, noun)) = self.live_sub_selection() else {
            return false;
        };
        self.pending_notice = Some(format!(
            "The selected {noun} cannot be copied yet, so nothing was copied. To copy the \
             whole object, click it in the hierarchy, then copy it."
        ));
        true
    }

    /// The level that is open, as the clipboard tells levels apart.
    pub(crate) fn clipboard_origin(&self) -> crate::scene_edit::clipboard::Origin {
        crate::scene_edit::clipboard::Origin {
            path: self.current_scene.clone(),
            epoch: self.level_epoch,
        }
    }

    /// How many sub-objects are selected inside the primary selection, and whether a box select
    /// held more than it took.
    pub fn sub_object_selection(&self) -> Option<(u64, bool)> {
        let world = self.world();
        let entity = world.selected_entity()?;
        let selection = engine_backend::scene::pick::live_instance_selection(&world, entity)?;
        Some((selection.set.len(), selection.truncated))
    }

    /// Change the level's World Settings: the one way a person or a tool does.
    /// What `edit` changes is one undo step, and the changes of one typing
    /// `run` are one step together. `false` when it changed nothing. It refuses
    /// nothing itself: a tool asks `refuses_edits` and whether a game
    /// plays before it calls this.
    ///
    /// World Settings are not part of a shared session, whose participants
    /// undo their own shared edits only: there this step is never taken back,
    /// and goes with the rest of the history when the session ends.
    pub fn edit_world_settings(
        &mut self,
        run: Option<u64>,
        edit: impl FnOnce(&mut WorldSettingsData),
    ) -> bool {
        let before = self.world_settings.clone();
        edit(&mut self.world_settings);
        let Some(change) = WorldSettingsChange::between(&before, &self.world_settings, run) else {
            return false;
        };
        {
            let mut history = lock(&self.history);
            history.push(SceneEdit::Settings(Box::new(change)));
            if run.is_none() {
                history.seal();
            }
        }
        self.edit_count += 1;
        self.bump_revision(true);
        true
    }

    /// Commit a plugin's own undo step (a sculpt stroke's appended edits,
    /// without capturing the terrain component). The level is unsaved from
    /// then on, so autosave keeps it and closing asks first.
    pub fn commit_extension_edit(&mut self, edit: Box<dyn crate::extend::ExtensionUndo>) {
        {
            let mut history = lock(&self.history);
            self.recorded_steps += 1;
            history.push(SceneEdit::Extension(edit));
            history.seal();
        }
        self.bump_revision(true);
        self.share_plugin_edits();
    }

    /// Send what plugins changed that no node says to the others of a shared
    /// session. Outside one, the changes are only forgotten as sent.
    fn share_plugin_edits(&mut self) {
        let changes = crate::extend::take_shared(&mut self.world_mut());
        if let Some(session) = &self.collab {
            session.lock().record_plugin(changes);
        }
    }

    pub fn can_undo(&self) -> bool {
        match &self.collab {
            Some(session) => session.lock().can_undo(),
            None => lock(&self.history).can_undo(),
        }
    }

    pub fn can_redo(&self) -> bool {
        match &self.collab {
            Some(session) => session.lock().can_redo(),
            None => lock(&self.history).can_redo(),
        }
    }

    /// Undo the last edit, scene command or plugin edit, in the order they
    /// were made. Returns `true` if something was undone (the caller should
    /// then bump the revision/mark unsaved, which this method deliberately
    /// leaves to the caller since it has no `cx` to notify with here). An
    /// edit that can no longer be reverted is dropped; one whose closed regions
    /// cannot be read stays. Those are read here, on the calling thread.
    pub fn undo(&mut self) -> bool {
        if self.history_waits() {
            return false;
        }
        self.edit_count += 1;
        crate::extend::run_edit_hooks(&self.scene, None);
        if let Some(session) = self.collab.clone() {
            // Someone else changed what our edit changed: ask once, and take
            // it back when undo is asked again.
            let hold = session.lock().hold_undo(&self.world());
            if hold {
                self.pending_notice = Some(OVERTAKEN_UNDO_NOTICE.to_string());
                return false;
            }
            // In a shared session undo is this participant's own: it takes back
            // their last edit and leaves other people's edits to the object alone.
            let stepped = session.lock().undo();
            return self.after_collab_step(stepped, "undo");
        }
        // The step stays: the files may be repaired.
        if !self.open_for_next_step(false) {
            return false;
        }
        let history = Arc::clone(&self.history);
        let mut history = lock(&history);
        history
            .undo(|edit| match edit {
                SceneEdit::Extension(edit) => edit.undo(self),
                SceneEdit::Settings(change) => change.undo(&mut self.world_settings),
                SceneEdit::Scene(delta) => {
                    let ids = delta.ids();
                    let current = scene_edit::history::capture_history_subset(&self.world(), &ids);
                    if !self.restore_delta(&delta.before, &ids) {
                        return false;
                    }
                    if let Some((was, became)) = &delta.reselects {
                        self.reselect(became, was, &current.selection);
                    }
                    // Redo returns to the state just left. Keeping `before`
                    // keeps the ids it names in scope, so redoing a removal
                    // removes the object.
                    delta.after = current;
                    if std::mem::take(&mut delta.overtaken) {
                        self.pending_notice = Some(PARTLY_LEFT_OUT_NOTICE.to_owned());
                    }
                    true
                }
            })
            .is_some()
    }

    /// The names and colours of the other people in a shared session who have
    /// the object `id` selected. Empty outside one, or while it is busy.
    pub fn others_selecting(&self, id: &str) -> Vec<(String, u32)> {
        self.collab
            .as_ref()
            .and_then(|session| Some(session.try_lock()?.others_on(id)))
            .unwrap_or_default()
    }

    /// Redo the last undone edit. See [`Self::undo`]'s doc for the caller's
    /// responsibilities on success.
    pub fn redo(&mut self) -> bool {
        if self.history_waits() {
            return false;
        }
        self.edit_count += 1;
        crate::extend::run_edit_hooks(&self.scene, None);
        if let Some(session) = self.collab.clone() {
            let stepped = session.lock().redo();
            return self.after_collab_step(stepped, "redo");
        }
        if !self.open_for_next_step(true) {
            return false;
        }
        let history = Arc::clone(&self.history);
        let mut history = lock(&history);
        history
            .redo(|edit| match edit {
                SceneEdit::Extension(edit) => edit.redo(self),
                SceneEdit::Settings(change) => change.redo(&mut self.world_settings),
                SceneEdit::Scene(delta) => {
                    let ids = delta.ids();
                    let current = scene_edit::history::capture_history_subset(&self.world(), &ids);
                    if !self.restore_delta(&delta.after, &ids) {
                        return false;
                    }
                    if let Some((was, became)) = &delta.reselects {
                        self.reselect(was, became, &current.selection);
                    }
                    // Undo returns to the state just left; `after` keeps its
                    // ids in scope, so undoing a redone add removes the object.
                    delta.before = current;
                    if std::mem::take(&mut delta.overtaken) {
                        self.pending_notice = Some(PARTLY_LEFT_OUT_NOTICE.to_owned());
                    }
                    true
                }
            })
            .is_some()
    }

    /// Rebuild the scene from `snapshot` in place. Bumps [`Self::rebuild_epoch`]
    /// on success; on failure the live scene is untouched.
    fn restore(&mut self, snapshot: &SceneHistorySnapshot) -> bool {
        let result = scene_edit::history::restore_history_snapshot(&mut self.world_mut(), snapshot);
        match result {
            Ok(()) => {
                self.rebuild_epoch = self.rebuild_epoch.wrapping_add(1);
                // Every object came back: one rescan for the construct pump.
                self.construct_pump.request_rescan();
                true
            }
            Err(error) => {
                tracing::error!(%error, "scene restore rejected");
                false
            }
        }
    }

    /// A step that changed the selection (a delete) takes it from `from` to
    /// `to` when stepped over, unless something else was selected since (`now`).
    fn reselect(&mut self, from: &[ObjectId], to: &[ObjectId], now: &[ObjectId]) {
        if now == from {
            scene_edit::objects::select_objects(&mut self.world_mut(), to);
            self.pending_selection_sync = true;
        }
    }

    fn restore_delta(&mut self, snapshot: &SceneHistorySnapshot, ids: &[ObjectId]) -> bool {
        // The write guard must be gone before the sync below takes it again.
        let restored =
            scene_edit::history::restore_history_delta(&mut self.world_mut(), snapshot, ids);
        match restored {
            Ok(()) => {
                // A restored object may stand elsewhere than its sub-objects' proxy.
                engine_backend::scene::pick::sync_instance_proxy(&mut self.world_mut());
                // Displays that came back (or went) show (or drop) their levels.
                // On the UI thread: the level files come from a worker, and
                // the viewport's next frame applies them.
                engine_backend::scene::sublevel_display::sync_level_instances_deferred(
                    &mut self.world_mut(),
                );
                true
            }
            Err(error) => {
                tracing::error!(%error, "scoped scene restore rejected");
                false
            }
        }
    }

    // ── Play mode ─────────────────────────────────────────────────────────

    /// Enter play mode — snapshot scene and start game thread.
    ///
    /// The snapshot is the world as it was before the FIRST Play: pressing
    /// Play again while a game runs (a hot reload) keeps it, so Stop still
    /// restores the pre-Play world, not a mid-play one.
    pub fn enter_play_mode(&mut self) {
        if self.snapshot.is_none() {
            self.snapshot = Some(self.capture_history_snapshot());
            let live = self
                .world()
                .query::<()>()
                .map(|(entity, ())| entity)
                .collect::<HashSet<_>>();
            self.begin_play_keep(live.clone());
            self.play_entities = Some(live);
            // They come after it, so that Stop takes them out again.
            self.lacks_closed_regions = true;
        }
        // The game's session owns the shared world from here: the editor's
        // construct pump delivers nothing until Stop (the game's own session
        // constructs, once per frame, during Play).
        self.construct_pump.suspend_for_play();
        // A game has every region of the sublevels.
        engine_backend::scene::sublevel_display::set_playing(&self.world(), true);
        self.editor_mode = EditorMode::Play;
    }

    /// Whether a Play has started and nothing has changed the world for it yet
    /// ([`super::regions::bring_closed_regions`] is the first to).
    pub(crate) fn play_has_not_the_world(&self) -> bool {
        self.is_play_mode() && self.lacks_closed_regions
    }

    /// Whether a pre-Play snapshot is waiting to be restored.
    pub fn has_play_snapshot(&self) -> bool {
        self.snapshot.is_some()
    }

    /// Exit play mode — restore scene state from snapshot.
    ///
    /// The restore rebuilds the scene from the pre-Play snapshot: every
    /// object with a StableId is removed first, which includes everything
    /// scripts spawned during Play (`world::spawn` objects carry runtime
    /// StableIds, `<Class>_rt<n>`), and the snapshot's objects come back
    /// with their components. Entities spawned during Play without a
    /// StableId (e.g. by native actors) are despawned first. Call it only
    /// once the game stopped (see `end_pie`), so no game code runs against
    /// the restored world.
    pub fn exit_play_mode(&mut self) {
        self.lacks_closed_regions = false;
        engine_backend::scene::sublevel_display::set_playing(&self.world(), false);
        if let Some(before) = self.play_entities.take() {
            let mut world = self.world_mut();
            let spawned: Vec<Entity> = world
                .query::<()>()
                .map(|(entity, ())| entity)
                .filter(|entity| !before.contains(entity))
                .collect();
            for entity in spawned {
                if world.is_alive(entity) {
                    world.despawn(entity);
                }
            }
        }
        let mut restored = false;
        if let Some(snapshot) = self.snapshot.take() {
            // The restore rebuilds the complete hierarchy and rehydrates registered
            // components together with the object data.
            restored = self.restore(&snapshot);
            if !restored {
                tracing::error!("failed to restore the editor scene after play mode");
            }
        }
        self.end_play_keep(restored);
        // The play session ended before this ran (`end_pie`: the game's
        // `end_play`s precede the restore) and the world is the editor's
        // again: resume the pump with one rescan, not one construct per
        // component the restore touched.
        self.construct_pump.resume_after_play();
        self.editor_mode = EditorMode::Edit;
    }
}

// ── Shared editing ─────────────────────────────────────────────────────────

impl SceneDomain {
    /// Open a shared editing session over this scene. Local history is not
    /// used while it is open (undo is the participant's own, see
    /// [`Self::undo`]).
    pub fn start_collab(
        &mut self,
        mut session: crate::core::collab::LevelCollab,
    ) -> Result<(), String> {
        // The session runs on its own thread; the editor drains it when it is woken.
        let wake = self.collab_wake.clone();
        session.set_wake(Arc::new(move || wake.wake()));
        // Changes made before the session are in what a joiner is told, not ops.
        drop(crate::extend::take_shared(&mut self.world_mut()));
        // Said before the thread starts: it applies what the others did as it joins.
        let sharing = |on| crate::extend::shared_edits().for_each(|edits| (edits.sharing)(on));
        sharing(true);
        session.spawn().map_err(|e| {
            sharing(false);
            format!("could not start the shared editing thread: {e}")
        })?;
        self.collab = Some(Arc::new(parking_lot::Mutex::new(session)));
        self.collab_wake.wake();
        Ok(())
    }

    /// Leave the session. The scene stays as it is.
    pub fn stop_collab(&mut self) {
        if let Some(session) = self.collab.take() {
            session.lock().close();
            for edits in crate::extend::shared_edits() {
                (edits.sharing)(false);
            }
            self.collab_wake.wake();
        }
        self.history = new_history();
        self.unfollowed = Before::default();
    }

    /// The scene as a collaboration backend.
    pub fn live_scene(&self) -> scene_edit::collab::LiveScene {
        scene_edit::collab::LiveScene::new(Arc::clone(&self.scene))
    }

    /// What the net thread has for the editor: flags and results, taken
    /// without waiting for anything (the session runs on its own thread and
    /// applies remote edits, interpolates drags and marks selections in the
    /// world itself). `None` when no session is open or the handle is busy.
    pub fn pump_collab(&mut self, selection: &[ObjectId]) -> Option<crate::core::collab::Pump> {
        profiling::profile_scope!("collab::ui::apply_remote");
        let session = self.collab.clone()?;
        let mut session = session.try_lock()?;
        session.sync_selection(selection);
        let pump = session.pump();
        drop(session);
        if pump.remote_changed {
            self.bump_revision(true);
            if !pump.moves_only {
                self.pending_selection_sync = true;
                self.construct_pump.request_rescan();
            }
        }
        Some(pump)
    }

    /// The objects an edit of `ids` may change, before it runs (`None` when
    /// no session is open).
    pub(crate) fn collab_capture(&self, ids: &[ObjectId]) -> Option<crate::core::collab::Capture> {
        let session = self.collab.as_ref()?;
        Some(session.lock().capture(&self.world(), ids))
    }

    /// Tell the session what an edit did, given its [`Self::collab_capture`].
    pub(crate) fn collab_record(
        &self,
        before: Option<crate::core::collab::Capture>,
        ids: &[ObjectId],
    ) {
        let (Some(session), Some(before)) = (&self.collab, before) else {
            return;
        };
        let mut session = session.lock();
        let after = session.capture(&self.world(), ids);
        if let Err(error) = session.record(&before, &after) {
            tracing::warn!("a shared edit was not accepted: {error:?}");
        }
    }

    fn after_collab_step(&mut self, stepped: Result<bool, collab::LocalError>, what: &str) -> bool {
        match stepped {
            Ok(true) => {
                self.pending_selection_sync = true;
                true
            }
            Ok(false) => false,
            Err(error) => {
                tracing::warn!("shared {what} was not accepted: {error:?}");
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_loaded_level_is_known_to_undo_by_the_id_its_load_worked_out() {
        let mut scene = super::SceneDomain::default();
        let service = plugin_editor_api::undo::UndoService::new();
        scene.set_undo_service(service.clone());
        // Neither the file nor this id exists: nothing was asked of the disk.
        let id = plugin_editor_api::undo::DocumentId::new("from the load");
        scene.set_current_scene_as(Some("no/such.level".into()), Some(id.clone()), false);
        assert!(service.view(&id).is_some());
    }

    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn a_change_in_world_settings_is_undone_and_redone() {
        let mut scene = SceneDomain::default();
        assert!(scene.edit_world_settings(None, |settings| settings.time_scale = 2.0));
        assert!(scene.edit_world_settings(None, |settings| {
            settings.render_pipeline = Some("g/a.rendergraph".into());
            settings.set_value("a_flag", Some(serde_json::json!(true)));
        }));
        assert!(scene.has_unsaved_changes);
        assert!(!scene.edit_world_settings(None, |settings| settings.time_scale = 2.0));
        assert_eq!(
            lock(scene.history()).undo_label(),
            Some(rust_i18n::t!("LevelEditor.Undo.WorldSettings").to_string())
        );

        // What the engine writes on its own stays through an undo.
        let picked = Some(serde_json::json!(8.0));
        scene.world_settings.set_value("picked", picked.clone());
        assert!(scene.undo());
        assert_eq!(scene.world_settings.render_pipeline, None);
        assert_eq!(scene.world_settings.value("a_flag"), None);
        assert_eq!(scene.world_settings.time_scale, 2.0);
        assert!(scene.undo());
        assert_eq!(scene.world_settings.time_scale, 1.0);
        assert_eq!(scene.world_settings.value("picked"), picked.as_ref());
        assert!(!scene.can_undo());

        assert!(scene.redo());
        assert!(scene.redo());
        assert_eq!(scene.world_settings.time_scale, 2.0);
        assert_eq!(
            scene.world_settings.render_pipeline.as_deref(),
            Some("g/a.rendergraph")
        );
        assert!(scene.world_settings.value("a_flag").is_some());
    }

    #[test]
    fn what_is_typed_in_one_go_is_one_undo_step() {
        let mut scene = SceneDomain::default();
        for (run, scale) in [(1, 3.0), (1, 30.0), (2, 4.0)] {
            scene.edit_world_settings(Some(run), |settings| settings.time_scale = scale);
        }
        assert!(scene.undo());
        assert_eq!(scene.world_settings.time_scale, 30.0);
        assert!(scene.undo());
        assert_eq!(scene.world_settings.time_scale, 1.0);
        assert!(!scene.can_undo());
    }

    #[test]
    fn a_level_has_its_tab_from_the_request_to_open_it() {
        let (first, second) = (Path::new("a.level"), Path::new("b.level"));
        let mut scene = SceneDomain::default();
        assert_eq!(scene.tab_file(), None);

        scene.begin_opening(Some(first.to_path_buf()));
        assert_eq!(scene.tab_file(), Some(first), "still loading");
        assert_eq!(scene.current_scene, None, "not the open level yet");
        scene.set_current_scene(Some(first.to_path_buf()), false);
        scene.finish_opening(Some(first));
        assert_eq!(scene.tab_file(), Some(first), "loaded");

        // A failed load leaves the tab with the level it still shows.
        scene.begin_opening(Some(second.to_path_buf()));
        assert_eq!(scene.tab_file(), Some(second));
        scene.finish_opening(Some(second));
        assert_eq!(scene.tab_file(), Some(first));
    }

    #[test]
    fn a_load_that_ends_late_leaves_the_newer_request_alone() {
        let (first, second) = (Path::new("a.level"), Path::new("b.level"));
        let mut scene = SceneDomain::default();
        scene.begin_opening(Some(first.to_path_buf()));
        scene.begin_opening(Some(second.to_path_buf()));
        scene.finish_opening(Some(first));
        assert_eq!(scene.tab_file(), Some(second));
    }

    #[test]
    fn an_expected_level_gives_way_to_the_chosen_one() {
        let (guess, chosen) = (Path::new("a.level"), Path::new("b.level"));
        let mut scene = SceneDomain::default();
        scene.expect_opening(Some(guess.to_path_buf()));
        assert_eq!(scene.tab_file(), Some(guess));
        assert!(scene.is_choosing());
        assert!(!scene.is_loading());
        scene.begin_opening(Some(chosen.to_path_buf()));
        assert!(!scene.is_choosing());
        assert!(scene.is_loading());
        // The choice failed late: the level opened meanwhile stays.
        scene.stop_choosing();
        assert_eq!(scene.tab_file(), Some(chosen));

        scene.expect_opening(Some(guess.to_path_buf()));
        scene.stop_choosing();
        assert!(!scene.is_loading());
        assert_eq!(scene.tab_file(), None);
    }

    /// The renderer is ready before the level is read: "none" would be an error.
    #[test]
    fn a_level_asks_for_no_pipeline_only_once_it_is_read() {
        let level = Path::new("a.level");
        let mut scene = SceneDomain::default();
        assert_eq!(scene.render_pipeline(), Some(None));
        scene.expect_opening(Some(level.to_path_buf()));
        assert_eq!(scene.render_pipeline(), None);
        scene.begin_opening(Some(level.to_path_buf()));
        assert_eq!(scene.render_pipeline(), None);
        let lit = Some("a.rendergraph".to_string());
        scene.world_settings.render_pipeline.clone_from(&lit);
        assert_eq!(scene.render_pipeline(), Some(lit));
        scene.world_settings.render_pipeline = None;
        scene.finish_opening(Some(level));
        assert_eq!(scene.render_pipeline(), Some(None));
    }

    /// A `world()` guard held while a writer waits must not stop a second
    /// `world()` on the same thread (the AI tools do this: a helper such as
    /// `require_object` takes its own read under the caller's). With a plain
    /// `read()` this deadlocked the editor: the render thread's per-frame
    /// scene write queued, the second read queued behind it, and the writer
    /// waited for the first read.
    #[test]
    fn nested_world_reads_do_not_deadlock_behind_a_waiting_writer() {
        let domain = Arc::new(SceneDomain::default());
        let (done_tx, done_rx) = mpsc::channel();
        let (held_tx, held_rx) = mpsc::channel();
        let reader = {
            let domain = Arc::clone(&domain);
            std::thread::spawn(move || {
                let _first = domain.world();
                held_tx.send(()).unwrap();
                // Give the writer time to queue behind the first read.
                std::thread::sleep(Duration::from_millis(300));
                let _second = domain.world();
                done_tx.send(()).unwrap();
            })
        };
        held_rx.recv().unwrap();
        let writer = {
            let domain = Arc::clone(&domain);
            std::thread::spawn(move || drop(domain.world_mut()))
        };
        assert!(
            done_rx.recv_timeout(Duration::from_secs(10)).is_ok(),
            "a nested world() read deadlocked behind a waiting writer"
        );
        reader.join().unwrap();
        writer.join().unwrap();
    }
}
