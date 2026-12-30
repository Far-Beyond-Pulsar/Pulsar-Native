//! The `pulsar.join_codes` plugin: players in different homes join a game with
//! a code its host reads out.
//!
//! It is one of the engine's session services (`pulsar_sessions`), for games
//! that have no store to bring their players together. [`service`] is what the
//! engine calls; the `join_codes` crate has both ends' part and the relay's,
//! and `join_relay` is the relay as a program. [`settings`] says which relay.
//! Without one there are no codes, and nothing is sent to anybody.

// The settings' text, in the Interface Language (`locales/`).
rust_i18n::i18n!("locales", fallback = "en");

mod service;
mod settings;

pulsar_plugins::installed!("pulsar-plugin.toml", build);

pub fn build(p: &mut pulsar_plugins::PluginBuilder) {
    // Text registered in English, translated where shown (`locales/`).
    pulsar_plugins::translations!(p);
    p.add(pulsar_settings::project::ProjectSettingsRegistration {
        origin: p.origin(),
        name: "join_codes.settings",
        register: settings::register,
    });
    p.add(pulsar_sessions::SessionServiceRegistration {
        origin: p.origin(),
        name: "codes",
        label: "Join codes",
        service: &service::JoinCodes,
    });
}

#[cfg(feature = "dll")]
plugin_editor_api::export_library_plugin!();
