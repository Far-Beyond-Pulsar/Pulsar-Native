//! The plugin manager window (`PluginManagerWindow`) and its `model`.

mod components;
mod handlers;
pub mod model;
mod screen;

pub use screen::PluginManagerWindow;

static PROJECT_PLUGIN_LOADER: std::sync::OnceLock<fn(&mut gpui::App)> = std::sync::OnceLock::new();

/// The editor shell's loader of the open project's own plugins, which the
/// window runs again after Allow and Refresh. The first registration stays.
pub fn set_project_plugin_loader(load: fn(&mut gpui::App)) {
    let _ = PROJECT_PLUGIN_LOADER.set(load);
}

pub(crate) fn load_project_plugins(cx: &mut gpui::App) {
    if let Some(load) = PROJECT_PLUGIN_LOADER.get() {
        load(cx);
    }
}
