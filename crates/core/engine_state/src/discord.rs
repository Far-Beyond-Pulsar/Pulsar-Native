//! Discord Rich Presence Integration
//!
//! What the status says is the person's choice (Editor Settings, Discord):
//! nothing, only "Pulsar" (the default), or also the project name, the active
//! editor tab, the file name and the time spent. Names are never logged.

use parking_lot::RwLock;
use pulsar_settings::editor::discord as setting;
use rust_discord_activity::*;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// What the person lets Discord show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Sharing {
    Off,
    #[default]
    PulsarOnly,
    Names,
}

impl Sharing {
    /// Anything that is not a known choice is the private default.
    fn parse(value: &str) -> Self {
        match value {
            setting::STATUS_OFF => Self::Off,
            setting::STATUS_NAMES => Self::Names,
            _ => Self::PulsarOnly,
        }
    }

    fn chosen() -> Self {
        crate::global_config()
            .get(setting::NS, setting::OWNER, setting::STATUS)
            .ok()
            .and_then(|value| value.as_str().ok().map(Self::parse))
            .unwrap_or_default()
    }
}

/// The words and pictures of one status.
#[derive(Debug, PartialEq, Eq)]
struct Message {
    details: String,
    state: Option<String>,
    large_text: &'static str,
    /// The small image's key and hover text.
    small: Option<(String, String)>,
    show_elapsed: bool,
}

/// The status to send, or `None` when nothing may be sent.
fn message(
    sharing: Sharing,
    project: Option<&str>,
    tab: Option<&str>,
    file: Option<&str>,
    icon_key: Option<&str>,
) -> Option<Message> {
    match sharing {
        Sharing::Off => None,
        Sharing::PulsarOnly => Some(Message {
            details: "Pulsar".to_string(),
            state: None,
            large_text: "Pulsar",
            small: None,
            show_elapsed: false,
        }),
        Sharing::Names => {
            // Only the file's name, never the folders it is in.
            let filename = file.map(|file| {
                std::path::Path::new(file)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(file)
            });
            let details = match (project, filename) {
                (Some(project), Some(file)) => format!("Project: {} | {}", project, file),
                (Some(project), None) => format!("Project: {}", project),
                (None, Some(file)) => format!("Editing {}", file),
                (None, None) => "Pulsar Game Engine".to_string(),
            };
            Some(Message {
                details,
                state: Some(match tab {
                    Some(tab) => format!("Editing in {}", tab),
                    None => "Idle".to_string(),
                }),
                large_text: "Pulsar Engine",
                small: icon_key.map(|key| (key.to_string(), tab.unwrap_or("Editor").to_string())),
                show_elapsed: true,
            })
        }
    }
}

/// Discord Rich Presence state
pub struct DiscordPresence {
    inner: Arc<RwLock<DiscordPresenceInner>>,
}

struct DiscordPresenceInner {
    client: Option<DiscordClient>,
    application_id: String,
    project_name: Option<String>,
    active_tab: Option<String>,
    active_file: Option<String>,
    discord_icon_key: Option<String>, // Store the custom icon key
    start_time: u128,
    enabled: bool,
}

impl DiscordPresence {
    /// Create a new Discord presence instance
    ///
    /// # Arguments
    /// * `application_id` - Your Discord application ID (get from https://discord.com/developers/applications)
    pub fn new(application_id: impl Into<String>) -> Self {
        let app_id = application_id.into();
        let start_time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();

        Self {
            inner: Arc::new(RwLock::new(DiscordPresenceInner {
                client: None,
                application_id: app_id,
                project_name: None,
                active_tab: None,
                active_file: None,
                discord_icon_key: None,
                start_time,
                enabled: false,
            })),
        }
    }

    /// Connect to Discord
    pub fn connect(&self) -> anyhow::Result<()> {
        let mut inner = self.inner.write();

        if inner.client.is_some() {
            return Ok(()); // Already connected
        }

        let mut client = DiscordClient::new(&inner.application_id);
        client
            .connect()
            .map_err(|e| anyhow::anyhow!("Failed to connect to Discord: {:?}", e))?;

        inner.client = Some(client);
        inner.enabled = true;

        Ok(())
    }

    /// Update all presence information at once
    pub fn update_all(
        &self,
        project_name: Option<String>,
        tab_name: Option<String>,
        file_path: Option<String>,
    ) {
        self.update_all_with_icon(project_name, tab_name, file_path, None);
    }

    /// Update all presence information at once with custom Discord icon key
    pub fn update_all_with_icon(
        &self,
        project_name: Option<String>,
        tab_name: Option<String>,
        file_path: Option<String>,
        icon_key: Option<&'static str>,
    ) {
        let mut inner = self.inner.write();
        inner.project_name = project_name;
        inner.active_tab = tab_name;
        inner.active_file = file_path;
        inner.discord_icon_key = icon_key.map(|s| s.to_string());
        drop(inner);
        self.refresh();
    }

    /// Send the current state again, under the choice in force: after a tab
    /// change, and when the setting changes.
    pub fn refresh(&self) {
        let mut inner = self.inner.write();

        if !inner.enabled {
            return;
        }

        let Some(message) = message(
            Sharing::chosen(),
            inner.project_name.as_deref(),
            inner.active_tab.as_deref(),
            inner.active_file.as_deref(),
            inner.discord_icon_key.as_deref(),
        ) else {
            // Closing the connection removes the status from the profile.
            inner.client = None;
            return;
        };

        // Turned back on after being off.
        if inner.client.is_none() {
            let mut client = DiscordClient::new(&inner.application_id);
            if let Err(e) = client.connect() {
                tracing::debug!("Failed to connect to Discord: {:?}", e);
                return;
            }
            inner.client = Some(client);
        }

        // NOTE: the image keys must be uploaded to the Discord application's Rich Presence art
        // assets (https://discord.com/developers/applications/<app_id>/rich-presence/assets).
        // Each panel can name its own small image with `discord_icon_key()`.
        let (small_image, small_text) = message.small.unzip();
        let asset = Asset::new(
            Some("pulsar_logo".into()),
            Some(message.large_text.into()),
            small_image,
            small_text,
        );

        let mut activity = Activity::new();
        activity
            .set_state(message.state)
            .set_details(Some(message.details))
            .set_activity_type(Some(ActivityType::GAME))
            .set_assets(Some(asset));
        if message.show_elapsed {
            activity.set_timestamps(Some(Timestamp::new(Some(inner.start_time), None)));
        }

        let payload = Payload::new(EventName::Activity, EventData::Activity(activity));

        if let Some(ref mut client) = inner.client {
            if let Err(e) = client.send_payload(payload) {
                tracing::debug!("Failed to update Discord presence: {:?}", e);
            }
        }
    }
}

impl Clone for DiscordPresence {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

impl Drop for DiscordPresenceInner {
    fn drop(&mut self) {
        // Clean disconnect when dropping
        self.client = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(sharing: Sharing) -> Option<Message> {
        message(
            sharing,
            Some("SecretGame"),
            Some("Level Editor"),
            Some("/home/someone/SecretGame/levels/boss.level"),
            Some("level_editor"),
        )
    }

    #[test]
    fn the_default_shows_nothing_but_pulsar() {
        for value in ["", "pulsar", "something else"] {
            assert_eq!(Sharing::parse(value), Sharing::PulsarOnly);
        }
        assert_eq!(Sharing::default(), Sharing::PulsarOnly);
        assert_eq!(
            build(Sharing::PulsarOnly),
            Some(Message {
                details: "Pulsar".to_string(),
                state: None,
                large_text: "Pulsar",
                small: None,
                show_elapsed: false,
            })
        );
    }

    #[test]
    fn off_sends_nothing() {
        assert_eq!(Sharing::parse(setting::STATUS_OFF), Sharing::Off);
        assert_eq!(build(Sharing::Off), None);
    }

    #[test]
    fn names_are_shown_only_when_chosen_and_never_the_folders() {
        assert_eq!(Sharing::parse(setting::STATUS_NAMES), Sharing::Names);
        let shown = build(Sharing::Names).unwrap();
        assert_eq!(shown.details, "Project: SecretGame | boss.level");
        assert_eq!(shown.state.as_deref(), Some("Editing in Level Editor"));
        assert_eq!(
            shown.small,
            Some(("level_editor".to_string(), "Level Editor".to_string()))
        );
        assert!(shown.show_elapsed);
    }
}
