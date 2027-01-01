//! Settings step: load engine configuration.

use crate::appdata;
use crate::init::{InitContext, InitError};
use crate::settings::EngineSettings;

/// Secret editor settings, in the operating system's credential store.
struct OsCredentials;

const SECRET_SERVICE: &str = "com.pulsar.editor.settings";

impl engine_state::SecretStore for OsCredentials {
    fn load(&self, account: &str) -> anyhow::Result<Option<String>> {
        pulsar_secrets::load(SECRET_SERVICE, account)
    }

    fn store(&self, account: &str, secret: &str) -> anyhow::Result<()> {
        pulsar_secrets::store(SECRET_SERVICE, account, secret)
    }

    fn delete(&self, account: &str) -> anyhow::Result<()> {
        pulsar_secrets::delete(SECRET_SERVICE, account)
    }
}

pub fn run(_ctx: &mut InitContext) -> Result<(), InitError> {
    let appdata = appdata::setup_appdata();
    tracing::debug!("Loading engine settings from {:?}", appdata.config_file);
    let engine_settings = EngineSettings::load(&appdata.config_file);

    // Initialize modern ConfigManager Global Settings
    engine_state::register_default_settings();
    // Before the first load, which moves secrets an older editor wrote to a
    // settings file into the credential store.
    engine_state::set_secret_store(OsCredentials);
    let global_settings = engine_state::settings::GlobalSettings::new();
    global_settings.load_all();
    // The linked plugins' editor settings, with their saved values (plugins
    // loaded later join when a project activates).
    global_settings.sync_plugin_settings();

    if !global_settings
        .has_saved_key("advanced", "allow_unsafe_process")
        .unwrap_or(false)
    {
        if let Some(legacy_value) = legacy_unsafe_process_override(&appdata.config_file) {
            if let Err(error) = global_settings.set_and_save(
                "advanced",
                "allow_unsafe_process",
                engine_state::settings::ConfigValue::Bool(legacy_value),
            ) {
                tracing::warn!(%error, "Could not migrate legacy unsafe-process preference");
            }
        }
    }

    let allow_unsafe = engine_state::settings::global_config()
        .get(
            engine_state::settings::NS_EDITOR,
            "advanced",
            "allow_unsafe_process",
        )
        .ok()
        .and_then(|v| v.as_bool().ok())
        .unwrap_or(engine_settings.advanced.allow_unsafe_process);

    pulsar_std::set_unsafe_process_allowed(allow_unsafe);

    // The settings screen (`ui_settings`, which the Hub embeds too) only writes
    // the config; the engine applies the change to the running process.
    if let Some(handle) = engine_state::settings::global_config()
        .owner_handle(engine_state::settings::NS_EDITOR, "advanced")
    {
        match handle.on_change("allow_unsafe_process", |event| {
            if let Ok(allowed) = event.new_value.as_bool() {
                pulsar_std::set_unsafe_process_allowed(allowed);
            }
        }) {
            // The listener is removed when its id drops; it lives as long as
            // the process.
            Ok(id) => std::mem::forget(id),
            Err(error) => tracing::warn!(%error, "Could not watch the unsafe-process setting"),
        }
    }

    Ok(())
}

// std::fs allowed: reads the engine's own per-user config file, outside any project
#[expect(clippy::disallowed_methods)]
fn legacy_unsafe_process_override(path: &std::path::Path) -> Option<bool> {
    let content = std::fs::read_to_string(path).ok()?;
    let document: toml::Value = toml::from_str(&content).ok()?;
    document
        .get("advanced")?
        .get("allow_unsafe_process")?
        .as_bool()
}
