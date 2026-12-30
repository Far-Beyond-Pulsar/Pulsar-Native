//! What a process has one of: the open project, the active plugins, the installed content and the
//! settings. nextest gives every test a process of its own; `cargo test` runs a binary's tests in one.

use std::sync::{Mutex, MutexGuard, PoisonError};

use engine_state::settings::global_config;
use engine_state::{plugin_settings, EngineContext};

/// Waits for the test that has them, and puts them back as a new process has them. Take it first and
/// keep it until the test ends.
#[must_use = "another test may start once this is dropped"]
pub fn session() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    let one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    pulsar_plugins::deactivate();
    // A packaged game that was played serves the plugins' files from its own content.
    pulsar_content::set_current(None);
    engine_fs::virtual_fs::serve_packaged_folders(None);
    engine_fs::virtual_fs::reset_to_local();
    if let Some(engine) = EngineContext::global() {
        let project = engine
            .store
            .get_or_init::<Option<engine_state::ProjectContext>>();
        project.set(None);
    }
    // Its settings files are watched, and a change to them sets every plugin's settings again.
    if plugin_settings::has_project() {
        plugin_settings::activate(None);
    }
    for changed in global_config().list_all_settings() {
        if changed.current_value != changed.default_value {
            global_config()
                .owner_handle(&changed.namespace, &changed.owner)
                .and_then(|owner| owner.reset_to_default(&changed.key).ok())
                .expect("a listed setting has its owner");
        }
    }
    one
}
