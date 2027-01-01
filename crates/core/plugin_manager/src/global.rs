//! The process-wide plugin manager and its lock-free file-type lookup.
//!
//! Entry points: [`initialize_global`] (once at startup), [`global`] and
//! [`file_type_for_path`].

use crate::{FileTypeLookup, PluginManager};
use parking_lot::RwLock;
use std::sync::OnceLock;

/// Global plugin manager instance.
static GLOBAL_PLUGIN_MANAGER: OnceLock<RwLock<PluginManager>> = OnceLock::new();

/// Initialize the global plugin manager.
/// This should be called once at application startup.
pub fn initialize_global(manager: PluginManager) {
    let lookup = manager.file_type_registry().lookup_handle();
    if GLOBAL_PLUGIN_MANAGER.set(RwLock::new(manager)).is_err() {
        tracing::warn!("Global plugin manager already initialized");
    } else {
        // Only the manager that won the race publishes its lookup, so the
        // handle always belongs to the global manager.
        let _ = GLOBAL_FILE_TYPE_LOOKUP.set(lookup);
    }
    PUBLISHED.announce();
}

static PUBLISHED: pulsar_plugins::Listeners = pulsar_plugins::Listeners::new();

/// Call `listener` when the global manager is published ([`initialize_global`]:
/// [`global`] reads `None` until then), until the returned subscription drops.
#[must_use = "the listener is removed when the subscription drops"]
pub fn subscribe_published(listener: impl Fn() + Send + 'static) -> pulsar_plugins::Subscription {
    PUBLISHED.subscribe(listener)
}

/// The global manager's file-type lookup, kept current by its registry.
static GLOBAL_FILE_TYPE_LOOKUP: OnceLock<std::sync::Arc<arc_swap::ArcSwap<FileTypeLookup>>> =
    OnceLock::new();

/// The file type registered for `path`, without touching the plugin manager's
/// lock.
///
/// Prefer this over `global()?.read().file_type_registry()` anywhere that can
/// run while an editor is being created: `ui_core` holds the manager's write
/// lock for that whole time, and these locks are not reentrant, so a blocking
/// `read()` from inside the editor's own thread waits on itself forever.
/// Returns `None` until the manager is initialized.
pub fn file_type_for_path(path: &std::path::Path) -> Option<plugin_editor_api::FileTypeId> {
    GLOBAL_FILE_TYPE_LOOKUP
        .get()?
        .load()
        .file_type_for_path(path)
}

/// The type `path`'s extension registers, from the name alone: never asks the
/// disk, so the UI thread may ask it (see
/// [`FileTypeLookup::file_type_by_extension`]).
pub fn file_type_by_extension(path: &std::path::Path) -> Option<plugin_editor_api::FileTypeId> {
    GLOBAL_FILE_TYPE_LOOKUP
        .get()?
        .load()
        .file_type_by_extension(path)
}

// The project file index (`engine_fs`) records each file's registered type
// through this lock-free lookup.
inventory::submit! {
    engine_fs::FileTypeClassifier {
        origin: pulsar_plugins::engine_origin!(),
        id: "editor.file_types",
        classify: |path| file_type_for_path(path).map(|file_type| file_type.as_str().to_owned()),
    }
}

/// Get a handle to the global plugin manager.
///
/// `parking_lot`-backed — `.read()` / `.write()` return guards directly,
/// no `.unwrap()` needed.
pub fn global() -> Option<&'static RwLock<PluginManager>> {
    GLOBAL_PLUGIN_MANAGER.get()
}
