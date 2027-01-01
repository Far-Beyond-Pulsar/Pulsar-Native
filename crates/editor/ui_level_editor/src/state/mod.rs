//! Level Editor State Management
//!
//! The editor state is organized into focused **domains**, each owned by a dedicated
//! sub-struct on [`LevelEditorState`]. This keeps state access patterns explicit and
//! prevents the "one big struct" anti-pattern where unrelated fields are coupled.
//!
//! # Domains
//!
//! | Domain | Purpose |
//! |--------|---------|
//! | [`SceneDomain`](scene::SceneDomain) | Scene database, play-mode snapshot, file path, revision counter |
//! | [`EditorDomain`](editor::EditorDomain) | Tool selection, camera mode, rendering toggles (grid, wireframe, etc.) |
//! | [`OverlayDomain`](overlays::OverlayDomain) | Overlay visibility, collapse state, performance metric toggles |
//! | [`HierarchyDomain`](hierarchy::HierarchyDomain) | Hierarchy expand/collapse state, drag-and-drop state |
//! | [`BuildDomain`](build::BuildDomain) | Build configuration, platform target, game process |
//! | [`PlayDomain`](play::PlayDomain) | Play-mode parameters: time scale, target FPS, multiplayer mode |
//!
//! All mutation goes through [`execute_command`](super::commands::execute_command) or
//! domain-specific methods. Direct field mutation outside of these paths is discouraged
//! as it bypasses revision tracking and undo/redo.
//!
//! # Thread Safety
//!
//! The entire state tree is wrapped in `Arc<parking_lot::RwLock<LevelEditorState>>`.
//! Readers take `.read()`, writers take `.write()`. The `SceneDb`
//! inside `SceneDomain` is itself behind a second, inner `RwLock` shared
//! directly with the renderer (`SceneDomain::shared_scene`).

pub(crate) mod batch_preview;
pub mod build;
pub(crate) mod camera_bookmarks;
pub mod editor;
mod held;
pub mod hierarchy;
pub(crate) mod level_cameras;
pub(crate) mod moving;
pub(crate) mod outside;
pub mod overlays;
pub mod play;
pub mod regions;
pub mod scene;

pub use build::BuildDomain;
pub use editor::EditorDomain;
pub(crate) use editor::{next_gizmo_pivot, next_gizmo_space};
pub use hierarchy::HierarchyDomain;
pub use overlays::OverlayDomain;
pub use play::{
    GameScreenshotRequest, PieControl, PieStartRequest, PlayCall, PlayDomain, PlayInput,
    PlayInputOutcome, PlayInspect, PlayStep, MAX_PIE_PROBLEMS,
};
pub use scene::{SceneDomain, SceneEdit};

use engine_backend::subsystems::render::BuildSnapshot;
use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Weak};

// ── LevelEditorState ─────────────────────────────────────────────────────────

/// Root editor state — the single source of truth for the level editor.
///
/// Every panel (toolbar, viewport, hierarchy, properties, world settings)
/// receives an `Arc<parking_lot::RwLock<LevelEditorState>>` and accesses
/// the sub-domain that is relevant to it.
#[derive(Clone, Default)]
pub struct LevelEditorState {
    /// Edits to many objects that wait for the user to apply them.
    pub(crate) batch_preview: batch_preview::BatchPreview,

    /// Scene data — objects, hierarchy, selection, play-mode snapshots.
    pub scene: SceneDomain,

    /// Editor preferences — tool, camera mode, rendering toggles.
    pub editor: EditorDomain,

    /// Overlay UI state — which overlays are visible, collapsed, dragged.
    pub overlays: OverlayDomain,

    /// Hierarchy UI state — expanded/collapsed items, drag state.
    pub hierarchy: HierarchyDomain,

    /// Build & deploy state — config, platform, game process.
    pub build: BuildDomain,

    /// Play-mode state — time scale, target FPS, multiplayer.
    pub play: PlayDomain,

    /// Shared progress for scene hydration and Helio renderer initialization.
    /// Every viewport in this editor reads the same task set for its overlay.
    pub editor_loading: EditorLoadingProgress,

    /// Ephemeral placement override consumed by `extend::add_object` during a
    /// context-menu create action. It is never persisted with the level.
    pub(crate) pending_create_position: Option<[f64; 3]>,

    /// Where the user looks, while a create action runs that names no place.
    pub(crate) pending_view_point: Option<[f64; 3]>,

    /// Where a person may be moving something ([`moving::person_moving`]).
    pub(crate) pointers: moving::Pointers,
}

#[derive(Clone, Default)]
pub struct EditorLoadingProgress {
    inner: Arc<Mutex<EditorLoadingState>>,
}

#[derive(Default)]
struct EditorLoadingState {
    next_id: u64,
    tasks: BTreeMap<u64, EditorLoadingTaskSnapshot>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EditorLoadingTaskSnapshot {
    pub label: String,
    pub progress: f32,
    pub active_tasks: usize,
    /// The pipeline build a task reports: counted by the renderer
    /// ([`BuildSnapshot`]), shown in place of `progress`.
    pub build: Option<BuildSnapshot>,
}

/// RAII handle for one editor initialization operation. The loading overlay
/// remains visible until all overlapping scene and renderer tasks complete.
pub struct EditorLoadingTask {
    inner: Weak<Mutex<EditorLoadingState>>,
    id: u64,
}

impl EditorLoadingProgress {
    pub fn begin(&self, label: impl Into<String>) -> EditorLoadingTask {
        let mut state = self.inner.lock();
        state.next_id = state.next_id.wrapping_add(1).max(1);
        let id = state.next_id;
        state.tasks.insert(
            id,
            EditorLoadingTaskSnapshot {
                label: label.into(),
                progress: 0.0,
                active_tasks: 0,
                build: None,
            },
        );
        EditorLoadingTask {
            inner: Arc::downgrade(&self.inner),
            id,
        }
    }

    pub fn snapshot(&self) -> Option<EditorLoadingTaskSnapshot> {
        let state = self.inner.lock();
        let latest = state.tasks.last_key_value()?.1;
        let progress =
            state.tasks.values().map(|task| task.progress).sum::<f32>() / state.tasks.len() as f32;
        Some(EditorLoadingTaskSnapshot {
            label: if state.tasks.len() == 1 {
                latest.label.clone()
            } else {
                format!("Initializing editor ({} tasks)…", state.tasks.len())
            },
            progress,
            active_tasks: state.tasks.len(),
            build: state
                .tasks
                .values()
                .rev()
                .find_map(|task| task.build.clone()),
        })
    }
}

impl EditorLoadingTask {
    pub fn set_progress(&self, progress: f32) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        let mut state = inner.lock();
        if let Some(task) = state.tasks.get_mut(&self.id) {
            task.progress = progress.clamp(0.0, 1.0);
        }
    }

    /// The pipeline build this task waits for, as the renderer counts it.
    pub fn set_build(&self, build: Option<BuildSnapshot>) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        let mut state = inner.lock();
        if let Some(task) = state.tasks.get_mut(&self.id) {
            task.build = build;
        }
    }
}

impl Drop for EditorLoadingTask {
    fn drop(&mut self) {
        if let Some(inner) = self.inner.upgrade() {
            inner.lock().tasks.remove(&self.id);
        }
    }
}

impl LevelEditorState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Shows the renderer's view `mode` (0 is lit), with the overlays that
    /// draw it.
    pub fn set_view_mode(&mut self, mode: u32) {
        self.editor.viewport_debug_mode = mode;
        self.overlays.state.debug_overlays = if mode == 0 {
            Vec::new()
        } else {
            crate::extend::viewport::overlays_of_mode(mode)
                .map(|overlay| overlay.id)
                .collect()
        };
    }

    /// Where a [`crate::extend::CreateEntry`] puts what it adds: where the user
    /// asked for it, otherwise where they look, otherwise the origin.
    pub fn create_point(&self) -> [f64; 3] {
        self.pending_create_position
            .or(self.pending_view_point)
            .unwrap_or_default()
    }

    /// Clone only the state required by read-only tool UI queries. In
    /// particular, do not duplicate a plugin's stroke history just to build a
    /// few toolbar controls.
    pub fn clone_for_tool_query(&self) -> Self {
        Self {
            batch_preview: Default::default(),
            scene: self.scene.clone_for_tool_query(),
            editor: self.editor.clone_for_tool_query(),
            overlays: self.overlays.clone(),
            hierarchy: self.hierarchy.clone(),
            build: self.build.clone(),
            play: self.play.clone(),
            editor_loading: self.editor_loading.clone(),
            pending_create_position: None,
            pending_view_point: None,
            pointers: self.pointers.clone(),
        }
    }
}

/// Requests that the viewport capture its framebuffer to `<project>/.pulsar/thumbnail.png`
/// on the next render. Consumed by `HelioViewport::render`. Call this from any scene-save
/// success path (toolbar Save button, Save/Save As actions, etc).
pub fn request_thumbnail_capture(shared_state: &Arc<parking_lot::RwLock<LevelEditorState>>) {
    if let Some(project_path) = engine_state::get_project_path() {
        let thumbnail_path = PathBuf::from(project_path)
            .join(".pulsar")
            .join("thumbnail.png");
        shared_state.write().build.pending_thumbnail_capture = Some(thumbnail_path);
    }
}

// Re-export enums at the module level so `use crate::state::{TransformTool, ...}`
// still works. These were previously in the flat state module.
pub use editor::{CameraMode, MultiplayerMode, TransformTool};
pub use hierarchy::{HierarchyDragPayload, HierarchyDragState};
pub use overlays::OverlayState;
pub use scene::EditorMode;
