//! Publishing the global manager is announced: whoever read `None` reads again.

use std::sync::atomic::{AtomicBool, Ordering};

#[test]
fn publishing_the_manager_is_announced() {
    static TOLD: AtomicBool = AtomicBool::new(false);
    let _subscription = plugin_manager::subscribe_published(|| {
        TOLD.store(plugin_manager::global().is_some(), Ordering::SeqCst);
    });
    plugin_manager::initialize_global(plugin_manager::PluginManager::new());
    assert!(
        TOLD.load(Ordering::SeqCst),
        "and the manager is there by then"
    );
}
