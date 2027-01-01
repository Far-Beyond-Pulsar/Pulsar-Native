//! The level editor's main loop: what was asked of the panel through its
//! shared state, by the UI, the render thread and tools, is acted on here.
//!
//! It runs when the window looks for changes (before a frame, after the UI
//! thread did something, and ten times a second otherwise), with every other
//! view that watches the same state, so it wakes the thread no more often than
//! they already do. A window that has no area does not look, so a slow timer
//! stands in for it.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use engine_backend::subsystems::render::ViewportEdit;

use super::*;
use crate::ui::viewport::components::camera_selector::CameraSpeedControl;

/// The shortest time between two passes: a busy UI thread looks for changes
/// every few milliseconds, and the renderer waits for the same lock.
const LEAST: Duration = Duration::from_millis(16);
/// How long without a pass before the timer makes one.
const BACKSTOP: Duration = Duration::from_millis(500);

/// What a pass works on.
pub(super) struct Wired {
    pub state: Arc<parking_lot::RwLock<LevelEditorState>>,
    pub gpu: Arc<Mutex<GpuRenderer>>,
    pub mailbox: Option<HelioEditorMailbox>,
    pub input: Arc<InputState>,
    pub extras: split_viewports::ExtraViewports,
    pub playback_host: u64,
}

type Snapshot = (
    (bool, bool, bool, bool, u64),
    (Option<PathBuf>, bool),
    (Option<String>, TransformTool),
    Option<(u64, bool)>,
);

/// What one pass leaves for the next.
pub(super) struct MainLoop {
    wired: Rc<Wired>,
    last: Option<Snapshot>,
    ran: Option<Instant>,
    /// What [`Self::wake_sharing`] saw last.
    session: Option<(u64, Option<PathBuf>)>,
    shown_levels: u64,
    streaming: crate::ui::streaming_findings::StreamingFindings,
    missing: crate::ui::missing_files::MissingFiles,
    outside: crate::ui::outside_changes::OutsideChanges,
}

pub(super) type Shared = Rc<RefCell<MainLoop>>;

impl MainLoop {
    pub(super) fn new(wired: Wired) -> Shared {
        Rc::new(RefCell::new(Self {
            wired: Rc::new(wired),
            last: None,
            ran: None,
            session: None,
            shown_levels: engine_backend::scene::sublevel_display::applied_generation(),
            streaming: Default::default(),
            missing: Default::default(),
            outside: Default::default(),
        }))
    }

    /// The timer that stands in for a window that does not look.
    pub(super) fn backstop(this: &Shared, cx: &mut Context<LevelEditorPanel>) -> Task<()> {
        let main_loop = this.clone();
        cx.spawn(async move |panel, cx| loop {
            cx.background_executor().timer(BACKSTOP).await;
            let pass = panel.update(cx, |panel, cx| {
                main_loop.borrow_mut().pass_after(BACKSTOP, panel, cx);
            });
            if pass.is_err() {
                return;
            }
        })
    }

    /// A pass, unless the last one is younger than `least`.
    fn pass_after(
        &mut self,
        least: Duration,
        panel: &mut LevelEditorPanel,
        cx: &mut Context<LevelEditorPanel>,
    ) {
        if self.ran.is_some_and(|ran| ran.elapsed() < least) {
            return;
        }
        self.ran = Some(Instant::now());
        self.pass(panel, cx);
        self.wake_sharing();
    }

    /// The loop that shares the level sleeps until woken. A project session
    /// starting, ending or running, and another level, are reasons to wake it.
    fn wake_sharing(&mut self) {
        let state = self.wired.state.read();
        let session = (
            project_session::changes(),
            state.scene.current_scene.clone(),
        );
        let running = project_session::current().is_some();
        if running || self.session.as_ref() != Some(&session) {
            state.scene.collab_wake.wake();
            self.session = Some(session);
        }
    }

    fn pass(&mut self, panel: &mut LevelEditorPanel, cx: &mut Context<LevelEditorPanel>) {
        let wired = self.wired.clone();
        // A sublevel's file is read by a worker and lands in some
        // frame's sync: the hierarchy shows it from the next revision.
        let applied = engine_backend::scene::sublevel_display::applied_generation();
        if applied != self.shown_levels {
            self.shown_levels = applied;
            wired.state.write().scene.bump_revision(false);
        }
        // What the editor asked of this loop, read under one lock: the
        // renderer and the UI wait for the same one.
        let (interacting, restore, camera_asked, asked_speed, mirrored_speed) = {
            let s = wired.state.read();
            // Report Play-In-Editor status to the engine-global playback state.
            super::playback_host::publish_playback_status(wired.playback_host, &s);
            (
                crate::extend::interaction_in_progress(&s),
                s.play.pie.restore_after_stop,
                s.editor.camera_request.is_some(),
                s.editor.camera_speed_request,
                s.editor.camera_move_speed,
            )
        };
        // A plugin's interaction that ended (a released sculpt
        // stroke) becomes one undo step once the render thread
        // applied its last samples.
        if interacting {
            let mut s = wired.state.write();
            crate::extend::finish_interactions(&mut s, false);
        }
        // A Stop the Game viewport did not process in time still
        // restores the editor world.
        if restore {
            let mut s = wired.state.write();
            crate::ui::panel::pie::finish_stop(&mut s, false);
        }
        // An edit asked for the camera elsewhere (a new voxel
        // world's view of its ground).
        let camera = camera_asked
            .then(|| wired.state.write().editor.camera_request.take())
            .flatten();
        if let (Some(camera), Some(mailbox)) = (camera, &wired.mailbox) {
            mailbox.queue_camera(EditorCameraState {
                position: camera.position,
                yaw: camera.yaw,
                pitch: camera.pitch,
            });
        }
        // The fly speed belongs to the viewport's controls: apply one
        // asked for without them, and mirror theirs back.
        let speed = wired.input.get_move_speed();
        if let Some(asked) = asked_speed {
            wired.state.write().editor.camera_speed_request = None;
            wired.input.adjust_move_speed(asked - speed);
        } else if mirrored_speed != speed {
            wired.state.write().editor.camera_move_speed = speed;
        }
        // What a streaming level keeps loaded, and a finding's
        // "Select these objects".
        if let Some(ids) = self.streaming.follow(&wired.state) {
            let mut s = wired.state.write();
            s.scene.select_objects(&ids);
            s.scene.pending_selection_sync = true;
            s.scene.bump_revision(false);
            drop(s);
            cx.notify();
        }
        // Files that its objects name and that are not there.
        self.missing.follow(&wired.state);
        // Another program changed the level's files.
        self.outside.follow(&wired.state);
        // Viewports added by the split buttons (dropped ones pruned).
        let extras = wired.extras.live();
        // A shared editing session is pumped by its own, faster loop
        // (`lifecycle.rs`): a drag is shared and shown frame by frame.
        // Finished moves become undo steps, whichever viewport made
        // them, and the controller's undo and redo run after the
        // moves queued before them.
        let edits: Vec<_> = wired
            .mailbox
            .iter()
            .chain(extras.iter().map(|extra| &extra.mailbox))
            .flat_map(|mailbox| mailbox.take_edits())
            .collect();
        if !edits.is_empty() {
            let mut stepped = false;
            let step = |redo| {
                let executor = cx.background_executor();
                crate::ui::regions::step_history(&wired.state, redo, executor)
            };
            for edit in edits {
                match edit {
                    ViewportEdit::Moved(drag) => {
                        let mut s = wired.state.write();
                        if s.scene.takes_back_drag(&drag.moved) {
                            continue;
                        }
                        crate::extend::tool_handles_moved(&mut s, &drag.moved);
                        s.scene.record_gizmo_drag(&drag.moved);
                    }
                    ViewportEdit::Undo => stepped |= step(false),
                    ViewportEdit::Redo => stepped |= step(true),
                }
            }
            // The step may have changed the selection.
            wired.state.write().scene.pending_selection_sync |= stepped;
            if stepped {
                cx.notify();
            }
        }
        // A gizmo drag on a Static/Stationary object; the
        // notification needs a window, so render shows it.
        if let Some(warning) = wired
            .mailbox
            .iter()
            .chain(extras.iter().map(|extra| &extra.mailbox))
            .find_map(|mailbox| mailbox.take_static_drag_warning())
        {
            panel.pending_static_drag_warning = Some(warning);
            cx.notify();
        }
        // The rest of what this pass shows, again under one lock.
        let (sync_selection, pipeline, wants_window, snapshot) = {
            let s = wired.state.read();
            let failed = s.scene.write_failure.lock().is_some();
            (
                s.scene.pending_selection_sync,
                s.scene.render_pipeline(),
                // A refused command's notice needs a window, whichever
                // panel ran it, and so does Play: render starts it.
                failed
                    || s.scene.pending_notice.is_some()
                    || s.scene.pending_ask.is_some()
                    || s.play.pie.play_requested,
                (
                    (
                        s.play.pie.building,
                        s.play.pie.active,
                        s.play.pie.pending_start.is_some(),
                        s.play.pie.last_error.is_some(),
                        // Class updates rebuilt placed instances.
                        s.scene.class_updates,
                    ),
                    (s.scene.current_scene.clone(), s.scene.has_unsaved_changes),
                    (s.scene.selected_object(), s.editor.current_tool),
                    // A box select of sub-objects changes no object's selection.
                    s.scene.sub_object_selection(),
                ),
            )
        };
        // Undo/redo from a caller without a renderer handle (the AI
        // tools) may have changed the selection. Cleared only once
        // the gizmo follows it.
        if sync_selection {
            if let Ok(mut engine) = wired.gpu.try_lock() {
                wired.state.write().scene.pending_selection_sync = false;
                engine.sync_selection_to_helio();
                for extra in &extras {
                    if let Ok(mut engine) = extra.gpu.try_lock() {
                        engine.sync_selection_to_helio();
                    }
                }
            }
        }
        // The level's render pipeline (World Settings) reaches every
        // viewport's renderer; a change rebuilds it at a frame boundary.
        if let Some(pipeline) = pipeline {
            for mailbox in wired
                .mailbox
                .iter()
                .chain(extras.iter().map(|extra| &extra.mailbox))
            {
                mailbox.set_render_pipeline(pipeline.clone());
            }
        }
        if wants_window {
            cx.notify();
        }

        let (pie_changed, title_changed, selection_changed) = match &self.last {
            Some(last) => (
                snapshot.0 != last.0,
                snapshot.1 != last.1,
                snapshot.2 != last.2,
            ),
            None => (true, true, true),
        };

        if selection_changed {
            // Selection or tool changed: sync both into the renderer.
            // `.try_lock()`, never a blocking lock — this runs on the
            // UI thread; a missed tick is corrected by the next one.
            if let Ok(mut engine) = wired.gpu.try_lock() {
                let (_, tool) = &snapshot.2;
                let (_, helio_mode) = LevelEditorPanel::tool_to_gizmo(*tool);
                engine.queue_gizmo_mode(helio_mode);
                engine.sync_selection_to_helio();
            }
            for extra in &extras {
                if let Ok(mut engine) = extra.gpu.try_lock() {
                    let (_, tool) = &snapshot.2;
                    let (_, helio_mode) = LevelEditorPanel::tool_to_gizmo(*tool);
                    engine.queue_gizmo_mode(helio_mode);
                    engine.sync_selection_to_helio();
                }
            }
        }

        if pie_changed || title_changed {
            cx.notify();
        }

        // The inspector shows the count and whether the box select's limit cut it.
        if self.last.as_ref().is_some_and(|last| last.3 != snapshot.3) {
            cx.refresh_windows();
        }
        self.last = Some(snapshot);
    }
}

impl LevelEditorPanel {
    /// Run the main loop with `window`'s change watches. Each window the tab is
    /// moved to gets its own, once.
    pub(super) fn pump_main_loop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self
            .pumped_windows
            .insert(window.window_handle().window_id())
        {
            return;
        }
        let main_loop = self.main_loop.clone();
        ui_common::frame_pump::spawn_frame_pump(&cx.entity(), window, move |panel, _, cx| {
            main_loop.borrow_mut().pass_after(LEAST, panel, cx);
        });
    }
}
