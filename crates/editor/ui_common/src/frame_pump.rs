//! Notices changes to state GPUI cannot see, without keeping the window awake.
//!
//! The level editor keeps a lot of its state in
//! `Arc<parking_lot::RwLock<LevelEditorState>>` rather than in GPUI entities.
//! GPUI cannot see writes to it, so `AnyView::cached` has no way to know a
//! cached panel went stale: something has to compare the state with what was
//! drawn and call `cx.notify()` on the affected views.
//!
//! [`Window::watch_for_changes`] runs that comparison before every frame, after
//! the UI thread handled an event or ran a task, and ten times a second
//! otherwise. It marks nothing dirty and asks for no frame, so only the
//! `cx.notify()` calls a poll chooses to make cost anything, and the UI thread
//! sleeps while nothing happens. A change made on another thread that wakes
//! nothing here is seen within 100 ms; wake the window
//! (`WgpuSurfaceHandle::request_frame`, a foreground task) where that is late.

use gpui::{Context, Entity, Window};

/// Run `poll` whenever what it reads may have changed, for as long as `entity`
/// is alive.
///
/// The pump stops on its own when the entity is dropped, so callers only need
/// to guard against starting it twice (see the `pump_started` flags at the call
/// sites).
///
/// `poll` should be cheap and should call `cx.notify()` only when it has
/// actually observed a change — an unconditional `notify` here reproduces the
/// full-tree invalidation this module exists to avoid, because
/// `Window::mark_view_dirty` also marks every ancestor view dirty.
///
/// It is no clock: a poll that must run on every frame, changed or not, asks
/// for the next one each time ([`keep_running`]).
pub fn spawn_frame_pump<V, F>(entity: &Entity<V>, window: &mut Window, mut poll: F)
where
    V: 'static,
    F: FnMut(&mut V, &mut Window, &mut Context<V>) + 'static,
{
    let weak = entity.downgrade();
    window
        .watch_for_changes(move |window, cx| {
            // Name it by view type so a pump that starts costing real time is
            // attributable.
            let _pump_scope = profiling::is_profiling_enabled().then(|| {
                profiling::ProfileScope::new(format!(
                    "frame pump poll: {}",
                    std::any::type_name::<V>()
                ))
            });
            weak.update(cx, |view, cx| poll(view, window, cx)).is_ok()
        })
        .detach();
}

/// From a poll: run again on the next frame, whatever happens. The window does
/// not sleep while a poll keeps calling this.
pub fn keep_running(window: &Window) {
    window.on_next_frame(|_, _| {});
}
