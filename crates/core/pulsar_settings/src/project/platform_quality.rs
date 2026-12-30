//! The quality preset a game starts with on each platform
//! (`rendering.quality_preset`, `helio_settings::QUALITY_PRESET`). A game
//! takes its platform's choice as it starts, before the player's own graphics
//! options; the editor and Play-in-Editor show the project's settings.

use pulsar_config::{
    ConfigManager, ConfigValue, DropdownOption, FieldType, NamespaceSchema, SchemaEntry,
};

use super::{rendering, NS};

pub const OWNER: &str = "platform_quality";

/// The choice that keeps the project's own quality settings.
pub const PROJECT: &str = "project";

/// Each platform's key, label and default choice.
pub const PLATFORMS: [(&str, &str, &str); 7] = [
    ("windows", "Windows", PROJECT),
    ("linux", "Linux", PROJECT),
    ("macos", "macOS", PROJECT),
    ("android", "Android", "low"),
    ("ios", "iOS", "low"),
    ("quest", "Meta Quest", "low"),
    ("web", "Web", "medium"),
];

pub fn register(cfg: &'static ConfigManager) {
    let schema = PLATFORMS.iter().fold(
        NamespaceSchema::new(
            "Quality by Platform",
            "The quality preset a game starts with on each platform",
        ),
        |schema, (key, label, default)| {
            let options = [
                (PROJECT, "Project's settings"),
                ("low", "Low"),
                ("medium", "Medium"),
                ("high", "High"),
                ("ultra", "Ultra"),
            ]
            .map(|(value, label)| DropdownOption::new(label, value))
            .to_vec();
            schema.setting(
                *key,
                SchemaEntry::new(
                    "The quality preset the game starts with on this platform. A player's own \
                     graphics options go on top of it",
                    *default,
                )
                .label(*label)
                .page("Presets")
                .field_type(FieldType::Dropdown { options }),
            )
        },
    );
    let _ = cfg.register(NS, OWNER, schema);
}

/// Give a starting game the quality preset of `platform` (a key of
/// [`PLATFORMS`]). Nothing changes where the choice is the project's settings.
pub fn apply(cfg: &ConfigManager, platform: &str) {
    let Ok(ConfigValue::String(preset)) = cfg.get(NS, OWNER, platform) else {
        return;
    };
    if preset == PROJECT {
        return;
    }
    if let Err(error) = rendering::set(
        cfg,
        rendering::OWNER,
        helio_settings::QUALITY_PRESET,
        ConfigValue::String(preset.clone()),
    ) {
        tracing::warn!("the {preset} quality preset for {platform} was not applied: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> &'static ConfigManager {
        let cfg: &'static ConfigManager = Box::leak(Box::new(ConfigManager::new()));
        rendering::register(cfg);
        register(cfg);
        cfg
    }

    fn preset(cfg: &ConfigManager) -> ConfigValue {
        cfg.get(NS, rendering::OWNER, helio_settings::QUALITY_PRESET)
            .expect("registered")
    }

    #[test]
    fn a_phone_starts_on_low_and_a_computer_keeps_the_projects_settings() {
        let cfg = config();
        apply(cfg, "windows");
        assert_eq!(preset(cfg), ConfigValue::String("custom".into()));
        apply(cfg, "android");
        assert_eq!(preset(cfg), ConfigValue::String("low".into()));
    }

    #[test]
    fn every_platforms_default_is_offered() {
        let cfg = config();
        for (key, _, default) in PLATFORMS {
            assert_eq!(
                cfg.get(NS, OWNER, key).ok(),
                Some(ConfigValue::String(default.into())),
                "{key}"
            );
        }
    }
}
