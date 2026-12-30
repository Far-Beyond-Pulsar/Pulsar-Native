//! Which language the game's texts are in and how the first one shown is
//! chosen (`project.localization`).

use pulsar_config::{ConfigManager, FieldType, NamespaceSchema, SchemaEntry};

pub const NS: &str = "project";
pub const OWNER: &str = "localization";

/// The language a game is written in unless it says otherwise.
pub const DEFAULT_SOURCE_LANGUAGE: &str = "en";

pub fn register(cfg: &'static ConfigManager) {
    let schema = NamespaceSchema::new("Languages", "The languages the game is shown in")
        .setting(
            "source_language",
            SchemaEntry::new(
                "The code of the language the game's texts are written in (`en`, `de`, `pt-BR`). It is shown when the game has no translation for the player's language, and fills in for texts a translation lacks",
                DEFAULT_SOURCE_LANGUAGE,
            )
            .label("Source Language")
            .page("Languages")
            .field_type(FieldType::TextInput {
                placeholder: Some(DEFAULT_SOURCE_LANGUAGE.into()),
                multiline: false,
            }),
        )
        .setting(
            "follow_system",
            SchemaEntry::new(
                "Start in the language of the player's system when the game has it, until the player chooses another. Off: start in the source language",
                true,
            )
            .label("Follow System Language")
            .page("Languages")
            .field_type(FieldType::Checkbox),
        );
    let _ = cfg.register(NS, OWNER, schema);
}

/// The settings as the game reads them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Languages {
    pub source: String,
    pub follow_system: bool,
}

impl Languages {
    /// The values in `config`, the default for any that is missing or empty.
    pub fn from_config(config: &ConfigManager) -> Self {
        let get = |key: &str| config.get(NS, OWNER, key).ok();
        Self {
            source: get("source_language")
                .and_then(|value| Some(value.as_str().ok()?.trim().to_owned()))
                .filter(|code| !code.is_empty())
                .unwrap_or_else(|| DEFAULT_SOURCE_LANGUAGE.to_owned()),
            follow_system: get("follow_system")
                .and_then(|value| value.as_bool().ok())
                .unwrap_or(true),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_setting_reaches_the_game() {
        let config: &'static ConfigManager = Box::leak(Box::new(ConfigManager::new()));
        let languages = || Languages::from_config(config);
        let unregistered = languages();
        register(config);
        assert_eq!(languages(), unregistered, "the defaults are the same");
        assert!(languages().follow_system && languages().source == "en");
        let owner = config.owner_handle(NS, OWNER).unwrap();
        owner.set("source_language", " de ").unwrap();
        owner.set("follow_system", false).unwrap();
        assert_eq!(
            languages(),
            Languages {
                source: "de".into(),
                follow_system: false
            }
        );
        owner.set("source_language", "").unwrap();
        assert_eq!(languages().source, "en");
    }
}
