//! Editor settings, one module per group: advanced, appearance, build notifications, code
//! editor, compatibility notice,
//! debugger, Discord, file manager, navigation, build cluster, radial menu, renderer, source control, UI and
//! viewport.

pub mod advanced;
pub mod ai;
pub mod appearance;
pub mod autosave;
pub mod build_notifications;
pub mod code_editor;
pub mod compatibility;
pub mod debugger;
pub mod discord;
pub mod editor_background;
pub mod file_manager;
pub mod mcp;
pub mod memory_explorer;
pub mod multiuser;
pub mod navigation;
pub mod nebula;
pub mod radial_menu;
pub mod renderer;
pub mod source_control;
pub mod ui;
pub mod viewport;
pub mod vr;

use pulsar_config::ConfigManager;

/// Whether the editor setting `owner`/`key` is a secret: masked in the settings
/// window, kept in the credential store and never written to a settings file.
pub fn is_secret(owner: &str, key: &str) -> bool {
    owner == nebula::OWNER && key == nebula::SUBMIT_KEY
}

/// The settings database namespace of every editor setting.
pub const NS: &str = "editor";

pub fn register_all(cfg: &'static ConfigManager) {
    ai::register(cfg);
    source_control::register(cfg);
    appearance::register(cfg);
    autosave::register(cfg);
    build_notifications::register(cfg);
    code_editor::register(cfg);
    compatibility::register(cfg);
    discord::register(cfg);
    editor_background::register_blueprints(cfg);
    file_manager::register(cfg);
    navigation::register(cfg);
    nebula::register(cfg);
    renderer::register(cfg);
    viewport::register(cfg);
    vr::register(cfg);
    advanced::register(cfg);
    radial_menu::register(cfg);
    debugger::register(cfg);
    mcp::register(cfg);
    memory_explorer::register(cfg);
    multiuser::register(cfg);
    ui::register(cfg);
}
