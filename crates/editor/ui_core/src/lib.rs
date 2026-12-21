//! Core UI Application
//!
//! Core application components including PulsarApp and PulsarRoot

// Force-link the shell's own window crates so their `inventory::submit!`
// registrants are included in the binary and discovered by
// `register_all_windows`. The optional tools (git, the flamegraph, Mission
// Control, Fab search, the chat's providers) are not the shell's: the editor
// binary links them and they register themselves (`ui_common::editor_tools`).
use ui_about as _;
use ui_documentation as _;
use ui_keybindings as _;
use ui_multiplayer as _;
use ui_plugin_manager as _;
use ui_settings as _;
// The object kinds' plugins are not this crate's: the editor binary links
// the installed plugins (`installed_plugins`, generated from each plugin's
// pulsar-plugin.toml) and the project enables them (`pulsar_plugins`).

// Initialize translations
rust_i18n::i18n!("locales", fallback = "en");

// Modules
pub mod actions;
pub mod app;
pub mod builtin_editors;
pub mod custom_providers;
pub mod project_switcher;
pub mod root;

// Re-export main types
pub use app::PulsarApp;
pub use root::PulsarRoot;

// Re-export actions
pub use actions::{
    ActivateOpenEditor, OpenFile, ToggleAgentChat, ToggleCommandPalette, ToggleFileManager,
    ToggleMultiplayer, ToggleProblems,
};

// Re-export file_utils from ui_common
pub use ui_common::file_utils;

// Re-export actions from ui crate
pub use ui::OpenSettings;

/// The host supplies the Tasks view so the editor shell can embed it without
/// depending on the log viewer tool. Each sidebar caches its own instance.
#[derive(Clone, Copy)]
struct TasksPanelFactory(fn(&mut gpui::Window, &mut gpui::App) -> gpui::AnyView);

impl gpui::Global for TasksPanelFactory {}

pub fn register_tasks_panel(
    factory: fn(&mut gpui::Window, &mut gpui::App) -> gpui::AnyView,
    cx: &mut gpui::App,
) {
    cx.set_global(TasksPanelFactory(factory));
}

/// Initialize ui_core: populate the [`WindowRegistry`] and wire GPUI menu actions to it.
///
/// Must be called once from the `gpui_app.run` callback (alongside `ui::init`).
/// Global `cx.on_action` handlers fire regardless of focus, so popup menus always
/// reach their target even when focus is in a disconnected render layer.
///
/// Adding a new menu-triggered window: call `MyWindow::register(cx)` here and add one
/// `cx.on_action` line. Nothing else needs to change.
/// Register GPUI menu actions through the [`WindowRegistry`].
///
/// Window crates call their own `init(cx)` to self-register before this runs.
/// `ui_core` does not import any window crate here — it only maps existing GPUI
/// actions to registry name lookups.
pub fn init(cx: &mut gpui::App) {
    use gpui::UpdateGlobal as _;
    use ui_common::menu::{
        AboutApp, GoBack, GoForward, Preferences, Settings, ShowDocumentation, ShowShortcuts,
    };

    root::register_window_wrappers(cx);

    // Secondary windows made by dragging a tab out of a dock area wear the
    // engine title bar.
    ui_common::popout_decorations::install(cx);

    // Register global keybindings for actions that must work anywhere in the app
    #[cfg(target_os = "windows")]
    let toggle_palette = gpui::KeyBinding::new::<ToggleCommandPalette>(
        "ctrl-shift-p",
        ToggleCommandPalette {},
        None,
    );
    #[cfg(not(target_os = "windows"))]
    let toggle_palette =
        gpui::KeyBinding::new::<ToggleCommandPalette>("alt-space", ToggleCommandPalette {}, None);
    cx.bind_keys([
        toggle_palette,
        gpui::KeyBinding::new::<ToggleCommandPalette>(
            "ctrl-shift-space",
            ToggleCommandPalette {},
            None,
        ),
        gpui::KeyBinding::new::<ToggleFileManager>("ctrl-space", ToggleFileManager {}, None),
        gpui::KeyBinding::new::<GoBack>("alt-left", GoBack {}, None),
        gpui::KeyBinding::new::<GoForward>("alt-right", GoForward {}, None),
        gpui::KeyBinding::new("ctrl-,", Preferences, None),
        gpui::KeyBinding::new::<ShowShortcuts>("ctrl-k ctrl-s", ShowShortcuts {}, None),
    ]);

    // Undo/Redo for whichever editor has focus, each on its own document's
    // history. Text fields keep their own, more
    // specific bindings.
    plugin_editor_api::bind_undo_keys(cx);

    // File-browser shortcuts (Ctrl/Cmd + C/X/V/A), scoped to the file manager focus.
    ui_file_manager::init(cx);
    graphy_gpui::background::install(
        |cx| {
            ui_common::code_background::image_for(ui_common::code_background::Target::Blueprint, cx)
        },
        cx,
    );
    ui_common::code_background::entity_for(ui_common::code_background::Target::Blueprint, cx);

    // Parameterised windows (non-`()` Params) are not auto-registered by the
    // `#[register_window]` macro — register their name-openers so
    // `WindowRegistry::open("…")` keeps working for menus and embedders.
    ui_settings::ProjectSettingsWindow::init(cx);
    ui_settings::register_ai_connections(app::agent_chat_panel::build_ai_connections, cx);
    // The level kinds plugins bring are levels for the default-level picker too.
    ui_settings::set_level_extensions(|| {
        ui_level_editor::extend::level_kinds()
            .into_iter()
            .map(|kind| kind.extension.to_owned())
            .collect()
    });
    // The optional tools the editor binary links (git, the flamegraph, ...):
    // their windows and background work (`ui_common::editor_tools`).
    ui_common::editor_tools::init_editor_tools(cx);

    cx.on_action(|_: &Settings, cx| {
        tracing::debug!("[MENU] Settings");
        window_manager::WindowRegistry::update_global(cx, |reg, cx| {
            reg.open("ProjectSettingsWindow", cx)
        });
    });
    cx.on_action(|_: &Preferences, cx| {
        tracing::debug!("[MENU] Preferences");
        window_manager::WindowRegistry::update_global(cx, |reg, cx| {
            reg.open("EditorSettingsWindow", cx)
        });
    });
    cx.on_action(|_: &AboutApp, cx| {
        window_manager::WindowRegistry::update_global(cx, |reg, cx| reg.open("AboutWindow", cx));
    });
    cx.on_action(|_: &ShowDocumentation, cx| {
        window_manager::WindowRegistry::update_global(cx, |reg, cx| {
            reg.open("DocumentationWindow", cx)
        });
    });
    cx.on_action(|_: &ShowShortcuts, cx| {
        window_manager::WindowRegistry::update_global(cx, |reg, cx| {
            reg.open("KeybindingsWindow", cx)
        });
    });
}

/// Set locale
pub fn set_locale(locale: &str) {
    rust_i18n::set_locale(locale);
}

// Re-export builtin editor registration
pub use builtin_editors::register_all_builtin_editors;
