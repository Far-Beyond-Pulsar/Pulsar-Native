//! From how far a level that streams brings in what is only there to be seen.

use pulsar_config::{
    ConfigManager, ConfigValue, DropdownOption, FieldType, SchemaEntry, Validator,
};

use super::streaming::{NS, OWNER};

pub(super) const KEY: &str = "scenery_distance";

/// How much of a level's load range its scenery gets
/// (`streaming.scenery_distance`). What is solid, heard or acts by itself has
/// just that, whatever is chosen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SceneryDistance {
    Low,
    Medium,
    #[default]
    High,
    Ultra,
}

impl SceneryDistance {
    pub const ALL: [Self; 4] = [Self::Low, Self::Medium, Self::High, Self::Ultra];

    /// The value stored in the settings database.
    pub fn key(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Ultra => "ultra",
        }
    }

    /// Its part of the load range.
    pub fn part(self) -> f64 {
        match self {
            Self::Low => 0.5,
            Self::Medium => 0.75,
            Self::High => 1.0,
            Self::Ultra => 1.5,
        }
    }

    /// The project's choice; the default when there is none, or none of these.
    pub fn from_config(config: &ConfigManager) -> Self {
        let Ok(ConfigValue::String(chosen)) = config.get(NS, OWNER, KEY) else {
            return Self::default();
        };
        let found = Self::ALL.into_iter().find(|it| it.key() == chosen);
        found.unwrap_or_default()
    }
}

/// Its key and what the settings window shows of it.
pub(super) fn entry() -> (&'static str, SchemaEntry) {
    let entry = SchemaEntry::new(
        "From how far a level that streams brings in objects that are only there to be seen: static meshes without a collider, and lights. Low is half of the level's load range, Medium three quarters, High all of it and Ultra one and a half times as much. What is solid, makes a sound, acts by itself or has a Load Range of its own is not changed. A script finds an object by its name only while it is in the world, so set a Load Range for scenery that scripts look for",
        SceneryDistance::default().key(),
    )
    .label("Scenery Distance")
    .page("Levels")
    .field_type(FieldType::Dropdown {
        options: vec![
            DropdownOption::new("Low (50%)", SceneryDistance::Low.key()),
            DropdownOption::new("Medium (75%)", SceneryDistance::Medium.key()),
            DropdownOption::new("High (100%)", SceneryDistance::High.key()),
            DropdownOption::new("Ultra (150%)", SceneryDistance::Ultra.key()),
        ],
    })
    .validator(Validator::string_one_of(
        SceneryDistance::ALL.map(SceneryDistance::key),
    ));
    (KEY, entry)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_gets_what_it_chose_and_otherwise_all_of_the_range() {
        let bare: &'static ConfigManager = Box::leak(Box::new(ConfigManager::new()));
        assert_eq!(SceneryDistance::from_config(bare), SceneryDistance::High);

        crate::project::streaming::register(bare);
        let handle = bare.owner_handle(NS, OWNER).unwrap();
        assert_eq!(SceneryDistance::from_config(bare), SceneryDistance::High);
        assert_eq!(SceneryDistance::High.part(), 1.0);
        for chosen in SceneryDistance::ALL {
            handle.set(KEY, chosen.key()).unwrap();
            assert_eq!(SceneryDistance::from_config(bare), chosen);
        }
        assert!(handle.set(KEY, "highest").is_err());
    }
}
