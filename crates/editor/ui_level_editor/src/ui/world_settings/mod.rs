//! The world settings panel (`WorldSettingsPanelImpl`).

pub mod panel;
mod player_fields;
mod streaming_fields;
mod watch;

pub use panel::WorldSettingsPanelImpl;
pub(crate) use watch::WorldSettingsWatch;
