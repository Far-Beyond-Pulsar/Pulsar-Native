//! Looks after the running game once per window frame without rebuilding a
//! view. The game ticks on its own thread.
//!
//! `request_animation_frame` notified this tab on every frame, and a notify
//! dirties every view above it, so the whole editor was re-rendered at the
//! game's rate. The pump instead runs from `on_next_frame`: it passes on what
//! was asked for, asks the window to composite when a frame was published
//! (`refresh_buffers`, which keeps every cached view), and notifies only when
//! something the tab shows as elements changed.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use gpui::{Context, Window};

use super::GameViewport;

/// How often the tab is rendered anyway, so the surface element's prepaint
/// sees a new size that came with no signal (the same as the level viewport).
const FULL_RENDER_INTERVAL: Duration = Duration::from_millis(2500);

impl GameViewport {
    /// Start pumping in this window, if nothing is yet. A tab moved to
    /// another window starts again there: the old window may be gone, and its
    /// callback never run.
    pub(super) fn start_pump(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = window.window_handle().window_id();
        if self.pumping != Some(id) {
            self.pumping = Some(id);
            cx.on_next_frame(window, Self::pump);
        }
    }

    /// A start or stop that [`Self::drive_surface`] has yet to act on.
    pub(super) fn has_play_request(&self) -> bool {
        let state = self.shared_state.read();
        state.play.pie.pending_start.is_some() || state.play.pie.stop_requested
    }

    fn pump(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The pump moved to another window since this was scheduled.
        if self.pumping != Some(window.window_handle().window_id()) {
            return;
        }
        // Not shown: the unpainted driver takes over, and `render` starts the
        // pump again.
        if !self.shown() {
            self.frame_times.gap();
            self.pumping = None;
            return;
        }
        // Someone clicked elsewhere: the keys go there now.
        if self.captured && !self.focus_handle.is_focused(window) {
            self.release();
            cx.notify();
        }
        let was_running = self.game.is_some();
        let was_starting = self.loading.is_some();
        if was_running {
            self.frame_times.editor_frame();
        }
        // A new surface needs its element.
        let had_surface = self.surface.is_some();
        self.ensure_surface(window);
        if had_surface != self.surface.is_some() {
            cx.notify();
        }
        self.drive_surface();
        self.poll_status(window, cx);
        if self.poll_events() {
            cx.notify();
        }

        let published = self.frames_published.load(Ordering::Acquire);
        if published != self.seen_published {
            self.seen_published = published;
            window.refresh_buffers();
        }

        let running = self.game.is_some();
        let resized = Some(window.viewport_size()) != self.rendered_window_size;
        if running != was_running
            || was_starting != self.loading.is_some()
            || resized
            || self.rendered_at.elapsed() >= FULL_RENDER_INTERVAL
        {
            cx.notify();
        }
        if running || self.has_play_request() {
            cx.on_next_frame(window, Self::pump);
        } else {
            self.pumping = None;
            cx.notify();
        }
    }

    /// Whether the tab is on screen: the level editor's tab and this dock tab
    /// are in front.
    pub(super) fn shown(&self) -> bool {
        self.dock_tab_active && self.editor_tab_active
    }

    /// The level editor's tab (`editor`) or this dock tab was shown or hidden.
    pub(crate) fn set_tab_active(&mut self, editor: bool, active: bool) {
        if editor {
            self.editor_tab_active = active;
        } else {
            self.dock_tab_active = active;
        }
    }

    /// Note that the view was just rendered, which also means it is shown.
    pub(super) fn rendered(&mut self, window: &Window) {
        self.dock_tab_active = true;
        self.editor_tab_active = true;
        self.rendered_at = Instant::now();
        self.rendered_window_size = Some(window.viewport_size());
        self.last_painted = Instant::now();
    }
}
