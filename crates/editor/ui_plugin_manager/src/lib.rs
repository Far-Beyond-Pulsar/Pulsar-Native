//! The plugin manager window (`PluginManagerWindow`) and its `model`.

rust_i18n::i18n!("locales", fallback = "en");

mod components;
mod handlers;
mod license_window;
pub mod model;
pub mod packages;
mod readme;
mod screen;
#[cfg(test)]
mod screen_tests;

pub use readme::{prepare_readme, ReadmePart};

pub use screen::PluginManagerWindow;

/// The editor shell's ways to bring in the open project's own plugins.
#[derive(Clone, Copy)]
pub struct ProjectPluginActions {
    /// Load those already built (after Allow and Refresh).
    pub load: fn(&mut gpui::App),
    /// Build those that need it and load them: the window's Build button only.
    pub build: fn(&mut gpui::App),
}

static PROJECT_PLUGIN_ACTIONS: std::sync::OnceLock<ProjectPluginActions> =
    std::sync::OnceLock::new();

/// The first registration stays.
pub fn set_project_plugin_actions(actions: ProjectPluginActions) {
    let _ = PROJECT_PLUGIN_ACTIONS.set(actions);
}

pub(crate) fn load_project_plugins(cx: &mut gpui::App) {
    if let Some(actions) = PROJECT_PLUGIN_ACTIONS.get() {
        (actions.load)(cx);
    }
}

pub(crate) fn build_project_plugins(cx: &mut gpui::App) {
    if let Some(actions) = PROJECT_PLUGIN_ACTIONS.get() {
        (actions.build)(cx);
    }
}
