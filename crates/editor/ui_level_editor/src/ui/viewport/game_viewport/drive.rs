//! Per-frame driving of the embedded game: honouring stop and start requests,
//! starting it (in the editor, or by loading the game library), ticking it
//! and blitting its output.
use std::sync::Arc;
use std::time::{Duration, Instant};

use engine_backend::services::{PieBlit, PieHost, PieLibraryCopy};
use gpui::WgpuSurfaceHandle;
use pulsar_game::embed::{InEditorGame, InEditorStart};

use super::running::{EditorHosted, RunningGame};
use super::GameViewport;
use crate::state::PieStartRequest;

/// The longest a game waits for hidden viewports to be freed before it loads
/// beside them (a viewport still building holds its renderer for seconds).
const MEMORY_WAIT: Duration = Duration::from_secs(5);

/// Why the Game tab ends Play after a game's frame.
#[derive(Debug, PartialEq)]
enum PlayEnd {
    Quit,
    DrawFailed(String),
}

/// Whether this frame ends Play. Not while a Stop is already under way, so
/// Play ends once. A draw that failed with the GPU device is left to the
/// restart on the new device.
fn play_end(
    stopping: bool,
    device_lost: bool,
    draw_failure: Option<String>,
    quit_requested: bool,
) -> Option<PlayEnd> {
    if stopping {
        return None;
    }
    match draw_failure.filter(|_| !device_lost) {
        Some(reason) => Some(PlayEnd::DrawFailed(reason)),
        None => quit_requested.then_some(PlayEnd::Quit),
    }
}

impl GameViewport {
    /// Drive the game while the tab is not painted (another tab in front, the
    /// window minimized): requests are honoured and the simulation advances,
    /// nothing is drawn unless a screenshot is asked for. Runs on the UI
    /// thread, as painting does, which is the one thread a game may be called
    /// from.
    ///
    /// A lost GPU device waits for the next paint, which has the window that
    /// makes the new surface.
    pub(super) fn drive_unpainted(&mut self) {
        if self.last_painted.elapsed() < super::UNPAINTED_AFTER {
            return;
        }
        let Some(surface) = self.surface.clone().filter(|s| !s.is_device_lost()) else {
            return;
        };
        let (w, h) = surface.size();
        self.drive(&surface, None, false, w, h);
        // The game still writes to GPU buffers (loaded assets, components with
        // lists), and wgpu holds what is written until a submit. In a
        // minimized window nothing else on this device submits.
        if self.game.is_some() {
            if let Some(_permission) = surface.try_submit_guard() {
                surface
                    .queue()
                    .submit(std::iter::empty::<wgpu::CommandBuffer>());
            }
        }
    }

    /// Load a pending game, honour a stop request and tick the active game.
    /// Not `painted`, nothing shows it, so it draws nothing but the frame of
    /// a requested screenshot. A game library's picture is copied into
    /// `view`.
    pub(super) fn drive(
        &mut self,
        surface: &WgpuSurfaceHandle,
        view: Option<&wgpu::TextureView>,
        painted: bool,
        w: u32,
        h: u32,
    ) {
        let (stop, pending) = self.take_play_requests();
        if stop {
            self.stop_game();
        }
        let pending = self.drop_start_in_edit_mode(pending);
        let pending = self.reload_classes_in_running_game(pending);
        if let Some(req) = pending {
            self.load_game(surface, req, w, h);
        }
        let screenshot = {
            let state = self.shared_state.read();
            state.play.pie.pending_screenshot.is_some()
        };
        let (size, ready) = self.unseen.plan(painted, (w, h), screenshot);
        // An in-editor game draws on the render thread into the surface, which
        // nobody composites while unseen (and is a pixel when minimized): draw
        // a screenshot's frames here instead.
        let offscreen =
            screenshot && !painted && self.game.as_ref().is_some_and(RunningGame::is_in_editor);
        let draw = painted || (screenshot && !offscreen);
        self.tick_game(size.0, size.1, draw, surface.is_device_lost());
        if offscreen {
            if let Some(game) = &mut self.game {
                game.draw_offscreen(size.0, size.1);
            }
        }
        if screenshot && ready {
            self.serve_screenshot(surface);
        }
        if let Some(view) = view {
            self.blit_game(surface, view);
        }
    }

    /// Take the stop flag and the pending start from the shared play state.
    /// A start stays there while it waits for video memory, which keeps the
    /// Game tab open and the frames coming.
    fn take_play_requests(&mut self) -> (bool, Option<PieStartRequest>) {
        // One that arrives after this check is taken by the next frame, so
        // none is loaded without having been checked.
        let take_start = self.start_may_proceed();
        let mut st = self.shared_state.write();
        let stop = std::mem::take(&mut st.play.pie.stop_requested);
        let pending = if take_start || stop {
            st.play.pie.pending_start.take()
        } else {
            None
        };
        (stop, pending)
    }

    /// Whether there is a pending start to take now. A game about to load
    /// waits while hidden viewports give their video memory back, so that it
    /// does not take its own beside theirs.
    fn start_may_proceed(&mut self) -> bool {
        let (pending, play_mode) = {
            let state = self.shared_state.read();
            (
                state.play.pie.pending_start.is_some(),
                state.scene.is_play_mode(),
            )
        };
        // A start in edit mode is dropped, not loaded, and a running game
        // being replaced has had hidden viewports freed already.
        if !pending || !play_mode || self.game.is_some() {
            self.waiting_for_memory = None;
            // No game and none starting: a start was cancelled while it
            // waited (Stop, or Play again and a new build).
            if self.game.is_none() {
                self.play_hold = None;
            }
            return pending;
        }
        self.play_hold
            .get_or_insert_with(engine_backend::services::render_runtimes::hold_for_play);
        let since = *self.waiting_for_memory.get_or_insert_with(Instant::now);
        if !engine_backend::services::render_runtimes::frees_pending() {
            return true;
        }
        let waited_enough = since.elapsed() >= MEMORY_WAIT;
        if waited_enough {
            tracing::warn!(
                "PiE: hidden viewports still hold their video memory after {MEMORY_WAIT:?}; loading the game beside them"
            );
        }
        waited_enough
    }

    fn stop_game(&mut self) {
        if let Some(mut game) = self.game.take() {
            game.stop();
        }
        self.frame_times.report_and_reset();
        self.loaded = None;
        self.play_hold = None;
        self.waiting_for_memory = None;
        self.release();
        let mut state = self.shared_state.write();
        state.play.pie.active = false;
        state.play.pie.pending_asset_updates.clear();
        state.play.pie.loaded_artifact = None;
        state.play.pie.supports_control = false;
        // The game is gone: now restore the editor world.
        crate::ui::panel::pie::finish_stop(&mut state, true);
    }

    /// A start that arrived after a Stop (the build outran it, or the
    /// stop above just restored the editor world): the scene is in edit
    /// mode, so a game loaded now would run against the live level with
    /// nothing left to restore. Drop it.
    fn drop_start_in_edit_mode(&self, pending: Option<PieStartRequest>) -> Option<PieStartRequest> {
        pending.filter(|_| {
            let in_play = self.shared_state.read().scene.is_play_mode();
            if !in_play {
                tracing::info!("PiE: dropping a start request; the scene is in edit mode");
            }
            in_play
        })
    }

    /// Play again with only script changes: keep the running game
    /// and reload every class in it; no new game.
    fn reload_classes_in_running_game(
        &self,
        pending: Option<PieStartRequest>,
    ) -> Option<PieStartRequest> {
        let Some(game) = &self.game else {
            return pending;
        };
        match pending {
            Some(req) if req.scripts_only && game.is_in_editor() == req.library.is_none() => {
                tracing::info!("PiE: script-only change; reloading classes in the running game");
                // An in-editor game heard of them from the build.
                if !game.is_in_editor() {
                    self.shared_state
                        .write()
                        .play
                        .pie
                        .pending_asset_updates
                        .extend(req.reload_events);
                }
                None
            }
            other => other,
        }
    }

    fn load_game(&mut self, surface: &WgpuSurfaceHandle, req: PieStartRequest, w: u32, h: u32) {
        // A pending start while a game is already running replaces it. Stop
        // the old one first — its actors die with it, but the world survives
        // because it lives HERE, in the editor's shared store — then start
        // the new one against that same store. A library's RELOAD session
        // flag makes its setup re-bind actor registrations to their existing
        // entities instead of spawning duplicates.
        let was_running = self.game.is_some();
        if let Some(mut old) = self.game.take() {
            old.stop();
        }

        self.waiting_for_memory = None;
        self.play_hold
            .get_or_insert_with(engine_backend::services::render_runtimes::hold_for_play);
        // A game library has its own copy of every cache, so what the editor's
        // copy keeps for its freed viewports would be held twice. A game in the
        // editor's process takes it back instead.
        if req.library.is_some() {
            engine_backend::services::vram::release_idle_gpu_caches();
        }
        // wgpu returns what was dropped at its next maintain; do one now,
        // before the game allocates.
        let _ = surface.device().poll(wgpu::PollType::Poll);
        // Before the start: one that fails may have changed the world by then.
        self.shared_state.write().play.pie.game_had_world = true;
        let started = match &req.library {
            Some(library) => self.load_library(surface, &req, library, w, h),
            None => self.start_in_editor(surface, &req, w, h),
        };
        match started {
            Ok(game) => {
                if let Some(hold) = &mut self.play_hold {
                    hold.game_loaded();
                }
                let mut st = self.shared_state.write();
                st.play.pie.active = true;
                st.play.pie.last_error = None;
                st.play.pie.supports_control = game.has_simulation_control();
                st.play.pie.paused = false;
                st.play.pie.loaded_artifact = req.library.clone().zip(req.library_built);
                drop(st);
                self.game = Some(game);
                // A later restart reads the project again: it may have changed.
                self.loaded = Some(PieStartRequest {
                    content: Default::default(),
                    // A later load makes its own copy.
                    library_copy: None,
                    ..req.clone()
                });
                self.last_frame = Instant::now();
            }
            Err(e) => {
                tracing::error!("PiE load failed: {e}");
                self.play_hold = None;
                // On a failed reload the previous game is already gone;
                // surface why instead of leaving a dead viewport silent.
                let mut st = self.shared_state.write();
                st.play.pie.active = false;
                st.play.pie.last_error = Some(if was_running {
                    format!("Hot reload failed — game stopped. {e}")
                } else {
                    e
                });
            }
        }
    }

    /// Start the game in the editor's process, on the editor's world and the
    /// viewport's GPU device.
    fn start_in_editor(
        &self,
        surface: &WgpuSurfaceHandle,
        req: &PieStartRequest,
        w: u32,
        h: u32,
    ) -> Result<RunningGame, String> {
        let frame_times = self.frame_times.clone();
        let output = Arc::new(
            ui_helio_viewport::SurfaceTarget::new(
                surface.clone(),
                self.frames_published.clone(),
                self.display_refresh_millihertz.clone(),
            )
            .on_publish(move || frame_times.game_frame()),
        );
        let start = InEditorStart {
            output,
            device: surface.device().clone(),
            queue: surface.queue().clone(),
            color_format: surface.format(),
            width: w,
            height: h,
            world: self.shared_state.read().scene.shared_scene(),
            project_root: req.project_root.clone(),
            scene_path: req.scene_path.clone(),
            level_name: req.level_name.clone(),
            view: req
                .view
                .as_ref()
                .map(|view| (view.position, view.yaw, view.pitch)),
            content: req.content.clone(),
        };
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| InEditorGame::start(start)))
            .map_err(|_| "The game panicked while starting".to_string())?
            .map(|game| RunningGame::Editor(Box::new(EditorHosted::new(game))))
    }

    /// Load the project's compiled game library.
    fn load_library(
        &self,
        surface: &WgpuSurfaceHandle,
        req: &PieStartRequest,
        library: &std::path::Path,
        w: u32,
        h: u32,
    ) -> Result<RunningGame, String> {
        // ABI v2: hand the guest THE editor's world -- one count is
        // transferred for the session; the editor keeps its own. The
        // guest adopts it, so mid-session edits and gameplay mutations
        // meet in one world.
        let shared_world = self.shared_state.read().scene.shared_scene();
        let copy = match &req.library_copy {
            Some(copy) => copy.clone(),
            // The same build again (a new GPU device): copied here.
            None => Arc::new(PieLibraryCopy::new(library)?),
        };
        // SAFETY: `PieHost::load` requires `device`/`queue` to be valid for
        // the call and the game library to share the editor's `wgpu`
        // version. Both handles are borrowed from `surface`, which outlives
        // this call; the game library is the project's own `cdylib`, built
        // by the editor's play-in-editor build step against this workspace's
        // `wgpu`. The ABI-version check inside `load` guards the struct
        // contract. `shared_world` is an owned `SharedScene`, so the count
        // handed to the guest is ours to transfer.
        unsafe {
            PieHost::load(
                copy,
                surface.device(),
                surface.queue(),
                surface.format(),
                w,
                h,
                &req.project_root,
                Some(&req.scene_path),
                shared_world,
                req.reload,
                req.view.as_ref().map(|view| {
                    engine_backend::subsystems::render::EditorCameraState {
                        position: view.position,
                        yaw: view.yaw,
                        pitch: view.pitch,
                    }
                }),
                req.level_name.as_deref(),
            )
        }
        .map(|host| RunningGame::Library(Box::new(host)))
    }

    /// Feed the running game its queued asset updates and pause/step
    /// requests, then advance it to now, with a frame drawn if `draw`.
    fn tick_game(&mut self, w: u32, h: u32, draw: bool, device_lost: bool) {
        let Some(host) = self.game.as_mut() else {
            return;
        };
        // Class edits made while playing: the game reloads them
        // at its next frame, no rebuild.
        let (pending, pause, step) = {
            let mut st = self.shared_state.write();
            (
                std::mem::take(&mut st.play.pie.pending_asset_updates),
                st.play.pie.pause_request.take(),
                std::mem::take(&mut st.play.pie.step_request),
            )
        };
        for event in &pending {
            host.asset_updated(event);
        }
        // Pause / step, wired to the game's TickLoop.
        match pause {
            Some(true) => {
                host.pause();
            }
            Some(false) => {
                host.resume();
            }
            None => {}
        }
        if step > 0 {
            host.step(step);
        }
        if draw {
            host.resize(w, h);
        }
        host.set_drawing(draw);
        if !draw {
            self.frame_times.gap();
        }
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32().min(0.1);
        self.last_frame = now;
        host.tick(dt);
        self.frame_times.tick(now.elapsed());
        Self::report_problems(host, &self.shared_state);
        // Quit Game and a game that cannot be drawn end Play, as Stop does;
        // the next frame shuts the game down and restores the editor's world.
        let stopping = {
            let st = self.shared_state.read();
            st.play.pie.stop_requested || st.play.pie.restore_after_stop
        };
        let end = play_end(
            stopping,
            device_lost,
            host.draw_failure(),
            host.quit_requested(),
        );
        match end {
            None => return,
            Some(PlayEnd::Quit) => tracing::info!("PiE: the game quit; stopping Play"),
            Some(PlayEnd::DrawFailed(reason)) => {
                tracing::error!("PiE: the game cannot be drawn ({reason}); stopping Play");
                let mut st = self.shared_state.write();
                st.play.pie.draw_failed = true;
                st.play.pie.last_error = Some(format!(
                    "The game could not be drawn, so Play stopped: {reason}"
                ));
            }
        }
        self.captured = false;
        crate::ui::panel::pie::end_pie(self.shared_state.clone());
    }

    /// Copy a game library's offscreen texture into the surface's back buffer.
    fn blit_game(&mut self, surface: &WgpuSurfaceHandle, view: &wgpu::TextureView) {
        if self.game_draws_itself() {
            return;
        }
        let format = surface.format();
        if self.pie_blit.as_ref().map(|b| b.format) != Some(format) {
            self.pie_blit = Some(PieBlit::new(surface.device(), format));
        }
        if let (Some(blit), Some(game)) = (self.pie_blit.as_mut(), self.game.as_ref()) {
            // The texture is only used for this blit, while the game is
            // borrowed.
            if let Some(tex) = game.out_texture() {
                blit.blit(surface.device(), surface.queue(), &tex, view);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{play_end, PlayEnd};

    fn failed() -> Option<String> {
        Some("drawing a frame panicked".into())
    }

    #[test]
    fn a_failed_draw_ends_play_with_its_reason() {
        let end = Some(PlayEnd::DrawFailed("drawing a frame panicked".into()));
        assert_eq!(play_end(false, false, failed(), false), end);
        // Also when the game asked to quit in the same frame.
        assert_eq!(play_end(false, false, failed(), true), end);
    }

    #[test]
    fn quit_still_ends_play() {
        assert_eq!(play_end(false, false, None, true), Some(PlayEnd::Quit));
        assert_eq!(play_end(false, false, None, false), None);
    }

    #[test]
    fn a_lost_device_is_left_to_the_restart() {
        assert_eq!(play_end(false, true, failed(), false), None);
    }

    #[test]
    fn play_that_is_stopping_is_not_ended_again() {
        assert_eq!(play_end(true, false, failed(), true), None);
    }
}
