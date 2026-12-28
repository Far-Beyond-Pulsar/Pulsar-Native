//! The UI framework's compositor thread: the editor setting that turns it off
//! and its entry in the Tasks window (`docs/public/docs/engine-dev/editor/ui-compositor.md`).

use std::cell::RefCell;
use std::time::Duration;

use editor_task_queue::{PersistentTask, TaskDescription, ThreadGuard, ThreadRole, ThreadSpec};
use pulsar_settings::editor::ui;

thread_local! {
    /// Held by the compositor thread for its life.
    static REGISTERED: RefCell<Option<(ThreadGuard, PersistentTask)>> = const { RefCell::new(None) };
}

/// Apply the saved setting. Call after the settings are loaded and before the
/// GPUI application is built, which is when the framework reads the switch.
pub(crate) fn configure() {
    gpui::compositor_thread::install_thread_hook(gpui::compositor_thread::ThreadHook {
        on_start: Box::new(|name| {
            let thread = editor_task_queue::register_current_thread(
                ThreadSpec::new(name, ThreadRole::Service).owner("engine"),
            );
            let task = editor_task_queue::global().persistent_task(
                TaskDescription::persistent(name, "ui"),
                Some(Duration::from_secs(5)),
            );
            REGISTERED.with(|slot| *slot.borrow_mut() = Some((thread, task)));
        }),
        on_beat: Box::new(|| {
            REGISTERED.with(|slot| {
                if let Some((_, task)) = slot.borrow().as_ref() {
                    task.context().heartbeat();
                }
            });
        }),
        on_exit: Box::new(|| {
            REGISTERED.with(|slot| slot.borrow_mut().take());
        }),
    });

    let on = engine_state::settings::global_config()
        .get(ui::NS, ui::OWNER, ui::COMPOSITOR_THREAD)
        .ok()
        .and_then(|value| value.as_bool().ok())
        .unwrap_or(true);
    // On leaves the framework's own default (on where the platform has it), so
    // `WGPUI_COMPOSITOR_THREAD=0` still turns the thread off for a single run.
    if !on {
        gpui::compositor_thread::set_enabled(Some(false));
    }
}
