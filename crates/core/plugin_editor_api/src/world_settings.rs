//! The settings plugins keep in each level, as World Settings shows them.

/// What a [`WorldSettingField`] holds and how World Settings edits it.
#[derive(Clone, Copy, Debug)]
pub enum WorldSettingKind {
    /// On or off.
    Toggle { default: bool },
    /// On or off, by a command of the level editor instead of a change of the
    /// value: what it does to the level is more than that.
    Switch {
        turn: fn(on: bool) -> Box<dyn gpui::Action>,
    },
    /// One number, with its unit (`"s"`) and the least value it accepts.
    Number {
        default: f64,
        unit: &'static str,
        min: Option<f64>,
    },
    /// One number out of a few, a button for each.
    Choice {
        default: f64,
        options: &'static [(fn() -> String, f64)],
    },
    /// Buttons that each set several other fields at once. The one the level
    /// is set to is lit, and nothing says which was pressed: a level whose
    /// fields were changed since is none of them.
    Presets { options: &'static [SettingPreset] },
    /// [`Self::Number`], or for the engine to pick: the field is empty then and
    /// the level has the text `auto` under the key. A level without the key has
    /// `default`.
    NumberOrAuto {
        default: f64,
        unit: &'static str,
        min: Option<f64>,
        auto: &'static str,
        /// The number that is picked, as far as the level's settings say.
        picked: fn(&serde_json::Value) -> Option<f64>,
        /// How the engine picks, for the tooltip.
        help: fn() -> String,
    },
    /// Three numbers (a direction, a gravity), with their unit.
    Vector3 {
        default: [f64; 3],
        unit: &'static str,
    },
    /// One line of text; empty clears it.
    Text { placeholder: fn() -> String },
    /// [`Self::Text`] with names in it, commas between them, and a menu of
    /// those there are. The menu asks for them when it opens.
    Names {
        placeholder: fn() -> String,
        known:
            fn(&pulsar_world_registry::pulsar_scenedb::World) -> std::collections::BTreeSet<String>,
    },
    /// A project file of one of these extensions (without the dot), stored as
    /// its project-relative path; `None` clears it.
    AssetPath {
        extensions: &'static [&'static str],
        /// Under the picker: what the chosen file is for.
        help: fn() -> String,
    },
}

/// One button of [`WorldSettingKind::Presets`].
#[derive(Clone, Copy, Debug)]
pub struct SettingPreset {
    pub label: fn() -> String,
    /// The keys of the fields it sets, all registered, and to what.
    pub sets: &'static [(&'static str, SettingValue)],
}

/// What a [`SettingPreset`] sets a field to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SettingValue {
    Bool(bool),
    Number(f64),
}

/// A setting a plugin keeps in each level's `world_settings` (the input
/// plugin's player input mapping, the physics plugin's gravity). World
/// Settings shows every enabled plugin's fields, grouped by `section`, and
/// edits them by kind; the value is stored under `key`, which the plugin's
/// runtime reads from the level (`pulsar_traits::WorldRoles::setting`). A
/// disabled plugin's fields are absent and their saved values are kept.
///
/// another engine's details panel builds its rows from `AWorldSettings`' reflected
/// properties by type; these are the same rows, declared by the plugin that
/// owns the setting rather than by the World Settings class.
pub struct WorldSettingField {
    pub origin: &'static str,
    /// Stable within the plugin (`"input.player_mapping"`).
    pub id: &'static str,
    /// The card it is shown in (`"Input"`, `"Physics"`): fields with the
    /// same name share a card. It names the card and is not shown.
    pub section: &'static str,
    /// The card's title, in the current language.
    pub section_title: fn() -> String,
    pub label: fn() -> String,
    /// Its place in its section, lowest first.
    pub order: i32,
    /// Key in the level's `world_settings`. Empty for
    /// [`WorldSettingKind::Presets`], which sets other fields.
    pub key: &'static str,
    pub kind: WorldSettingKind,
}

impl WorldSettingField {
    /// What a level has that says nothing of it, for the kinds a preset sets.
    pub fn default_value(&self) -> Option<SettingValue> {
        match self.kind {
            WorldSettingKind::Toggle { default } => Some(SettingValue::Bool(default)),
            WorldSettingKind::Number { default, .. } | WorldSettingKind::Choice { default, .. } => {
                Some(SettingValue::Number(default))
            }
            _ => None,
        }
    }
}

/// The enabled fields, by section, then `order`.
pub fn world_setting_fields() -> Vec<&'static WorldSettingField> {
    let mut all: Vec<&'static WorldSettingField> =
        pulsar_plugins::registered::<WorldSettingField>().collect();
    all.sort_by_key(|field| (field.section, field.order, field.id));
    all
}

impl pulsar_plugins::Contribution for WorldSettingField {
    const CATEGORY: &'static str = "editor.world_setting_field";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.id.to_string()
    }

    fn label(&self) -> String {
        (self.label)()
    }
}

pulsar_plugins::registration!(WorldSettingField);
