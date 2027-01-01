//! Reading and writing one setting's value.
//!
//! Editor and project settings live straight in the settings database (saved
//! by `GlobalSettings` / `ProjectSettings`). Plugin-namespace settings are
//! layered over their defaults (`engine_state::plugin_settings`): a write is
//! a project override, and writing the default value removes the override.

use engine_state::plugin_settings;
use engine_state::{global_config, ConfigValue, NS_PROJECT};
use pulsar_settings::project::rendering;

use super::model::SettingId;

/// The value in effect now (`None`: the owner is not registered): what the
/// choice the setting follows gives it, else its own.
pub fn read(id: &SettingId) -> Option<ConfigValue> {
    if id.namespace == NS_PROJECT {
        if let Some(value) = rendering::in_effect(global_config(), &id.owner, &id.key) {
            return Some(value);
        }
    }
    global_config().get(&id.namespace, &id.owner, &id.key).ok()
}

/// The schema default.
pub fn default_of(id: &SettingId) -> Option<ConfigValue> {
    global_config()
        .owner_handle(&id.namespace, &id.owner)?
        .list_settings()
        .into_iter()
        .find(|info| info.key == id.key)
        .map(|info| info.default_value)
}

/// The choice that decides the setting now and the option chosen, as labels
/// (`None`: it has a value of its own).
pub fn given_by(id: &SettingId) -> Option<(&'static str, &'static str)> {
    (id.namespace == NS_PROJECT)
        .then(|| rendering::given_by(global_config(), &id.owner, &id.key))
        .flatten()
}

/// Whether writing the setting can change what others show: it is a choice they
/// follow, or it follows one itself (which then turns to Custom).
pub fn moves_others(id: &SettingId) -> bool {
    id.namespace == NS_PROJECT
        && (rendering::is_driver(&id.owner, &id.key) || given_by(id).is_some())
}

/// Write `value` (validated by the schema). A choice the setting follows turns
/// to Custom, so that the value counts.
pub fn write(id: &SettingId, value: ConfigValue) -> Result<(), String> {
    if id.is_plugin() {
        if default_of(id).as_ref() == Some(&value) {
            plugin_settings::reset(&id.owner, &id.key);
            return Ok(());
        }
        return plugin_settings::set(&id.owner, &id.key, value)
            .map_err(|error| format!("{error:#}"));
    }
    if id.namespace == NS_PROJECT {
        return rendering::set(global_config(), &id.owner, &id.key, value)
            .map_err(|error| error.to_string());
    }
    global_config()
        .owner_handle(&id.namespace, &id.owner)
        .ok_or_else(|| {
            format!(
                "settings `{}/{}` are not registered",
                id.namespace, id.owner
            )
        })?
        .set(&id.key, value)
        .map_err(|error| error.to_string())
}

/// Put the setting back to its default.
pub fn reset(id: &SettingId) -> Result<(), String> {
    if id.is_plugin() {
        plugin_settings::reset(&id.owner, &id.key);
        return Ok(());
    }
    global_config()
        .owner_handle(&id.namespace, &id.owner)
        .ok_or_else(|| {
            format!(
                "settings `{}/{}` are not registered",
                id.namespace, id.owner
            )
        })?
        .reset_to_default(&id.key)
        .map_err(|error| error.to_string())
}

/// What a write or reset of one setting can change, as it was before it: put
/// back when the person discards their unsaved changes.
pub struct Before {
    id: SettingId,
    value: Option<ConfigValue>,
    /// A project setting's choices and followers, which a write can move.
    held: Option<rendering::Held>,
}

impl Before {
    pub fn of(id: &SettingId) -> Self {
        Self {
            id: id.clone(),
            value: global_config().get(&id.namespace, &id.owner, &id.key).ok(),
            held: (id.namespace == NS_PROJECT)
                .then(|| rendering::Held::of(global_config(), &id.owner, &[id.key.as_str()])),
        }
    }

    pub fn id(&self) -> &SettingId {
        &self.id
    }

    /// Whether this write changed `id`: the setting itself, or a choice or
    /// follower that it moved.
    pub fn changed(&self, id: &SettingId) -> bool {
        self.id == *id
            || (id.namespace == NS_PROJECT
                && self.held.as_ref().is_some_and(|held| {
                    held.moved(global_config())
                        .any(|(owner, key)| owner == id.owner && key == id.key)
                }))
    }

    pub fn restore(&self) {
        if let Some(held) = &self.held {
            held.restore(global_config());
        }
        let Some(value) = self.value.clone() else {
            return;
        };
        let restored = if self.id.is_plugin() {
            write(&self.id, value)
        } else {
            global_config()
                .owner_handle(&self.id.namespace, &self.id.owner)
                .ok_or_else(|| "not registered".to_string())
                .and_then(|owner| {
                    owner
                        .set(&self.id.key, value)
                        .map_err(|error| error.to_string())
                })
        };
        if let Err(error) = restored {
            tracing::warn!("{} was not put back: {error}", self.id.key_string());
        }
    }
}

/// Whether the project or person chose the value: it differs from the default,
/// and no choice above it decides it.
pub fn is_changed(id: &SettingId) -> bool {
    if given_by(id).is_some() {
        return false;
    }
    match (read(id), default_of(id)) {
        (Some(value), Some(default)) => value != default,
        _ => false,
    }
}

/// `value` for a number field: an integer setting stays an integer (a
/// fractional or out-of-range entry is refused), a float stays a float.
pub fn number_value(value: f64, like: &ConfigValue) -> Result<ConfigValue, &'static str> {
    match like {
        ConfigValue::Int(_) => {
            if !value.is_finite() || value.fract() != 0.0 {
                return Err("integer settings require a finite whole number");
            }
            if value < i64::MIN as f64 || value >= i64::MAX as f64 {
                return Err("integer setting value is outside the i64 range");
            }
            Ok(ConfigValue::Int(value as i64))
        }
        ConfigValue::Float(_) => Ok(ConfigValue::Float(value)),
        _ => Err("number setting has a non-numeric value"),
    }
}

#[cfg(test)]
mod tests {
    use super::number_value;
    use engine_state::ConfigValue;

    #[test]
    fn integers_stay_integers_and_floats_floats() {
        assert_eq!(
            number_value(12.0, &ConfigValue::Int(1)),
            Ok(ConfigValue::Int(12))
        );
        assert_eq!(
            number_value(12.5, &ConfigValue::Float(1.0)),
            Ok(ConfigValue::Float(12.5))
        );
        assert!(number_value(12.5, &ConfigValue::Int(1)).is_err());
        assert!(number_value(f64::NAN, &ConfigValue::Int(1)).is_err());
    }
}
