//! The person's Editor Settings, Multi user, as the session uses them.

use pulsar_settings::editor::multiuser as keys;

fn text(key: &str) -> Option<String> {
    let value = engine_state::global_config()
        .get(keys::NS, keys::OWNER, key)
        .ok()?;
    value
        .as_str()
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn flag(key: &str) -> bool {
    engine_state::global_config()
        .get(keys::NS, keys::OWNER, key)
        .ok()
        .and_then(|v| v.as_bool().ok())
        .unwrap_or(true)
}

/// What is drawn of the others.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Display {
    pub cursors: bool,
    pub names: bool,
    pub cameras: bool,
}

impl Default for Display {
    fn default() -> Self {
        Self {
            cursors: true,
            names: true,
            cameras: true,
        }
    }
}

pub fn display() -> Display {
    Display {
        cursors: flag(keys::SHOW_CURSORS),
        names: flag(keys::SHOW_NAMES),
        cameras: flag(keys::SHOW_CAMERAS),
    }
}

/// The name to show others: the setting, else the signed-in account's, else
/// this machine's user.
pub fn display_name() -> String {
    text(keys::DISPLAY_NAME)
        .or_else(|| {
            let profile = engine_state::EngineContext::global()?.auth_profile()?;
            profile
                .display_name
                .clone()
                .filter(|n| !n.trim().is_empty())
                .or(Some(profile.login))
        })
        .or_else(|| {
            std::env::var("USERNAME")
                .or_else(|_| std::env::var("USER"))
                .ok()
        })
        .unwrap_or_else(|| "editor".to_string())
}

/// The chosen colour, or one picked from `name`.
pub fn color(name: &str) -> u32 {
    let chosen = text(keys::COLOR);
    if let Some(found) = keys::COLORS
        .iter()
        .find(|(value, ..)| Some(*value) == chosen.as_deref())
    {
        return found.2;
    }
    let hash = name.bytes().fold(2_166_136_261u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(16_777_619)
    });
    keys::COLORS[hash as usize % keys::COLORS.len()].2
}
