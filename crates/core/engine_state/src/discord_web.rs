//! Discord Rich Presence on the web: there is none (no local Discord to talk
//! to from a browser). Same API as `discord.rs`.

/// Discord Rich Presence state.
#[derive(Clone)]
pub struct DiscordPresence;

impl DiscordPresence {
    pub fn new(_application_id: impl Into<String>) -> Self {
        Self
    }

    pub fn connect(&self) -> anyhow::Result<()> {
        anyhow::bail!("Discord Rich Presence is not available in a browser")
    }

    pub fn refresh(&self) {}

    pub fn update_all(
        &self,
        _project_name: Option<String>,
        _tab_name: Option<String>,
        _file_path: Option<String>,
    ) {
    }

    pub fn update_all_with_icon(
        &self,
        _project_name: Option<String>,
        _tab_name: Option<String>,
        _file_path: Option<String>,
        _icon_key: Option<&'static str>,
    ) {
    }
}
