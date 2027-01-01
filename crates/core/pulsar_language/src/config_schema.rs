//! A language server's settings, read from the JSON Schema it describes.

use pulsar_config::{ConfigValue, DropdownOption, FieldType, SchemaEntry, Validator};
use serde_json::Value;

use crate::spec::merge_json;

/// The JSON Schema of a server's own settings, shown beside the standard ones.
pub struct ServerConfigSchema {
    pub origin: &'static str,
    /// The `id` of the server's spec.
    pub server: &'static str,
    pub schema: &'static str,
}

impl pulsar_plugins::Contribution for ServerConfigSchema {
    const CATEGORY: &'static str = "language server settings schema";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        format!("{}.{}", self.origin, self.server)
    }

    fn label(&self) -> String {
        self.server.to_string()
    }
}

pulsar_plugins::registration!(ServerConfigSchema);

/// The key prefix of a schema setting in the server's settings group.
const OPTIONS_PREFIX: &str = "options.";

impl ServerConfigSchema {
    pub(crate) fn of(origin: &str, server: &str) -> Option<&'static Self> {
        pulsar_plugins::all_registered::<Self>()
            .find(|schema| schema.origin == origin && schema.server == server)
    }

    pub(crate) fn settings(&self) -> Vec<(String, SchemaEntry)> {
        self.declared()
            .into_iter()
            .map(|(key, entry)| (format!("{OPTIONS_PREFIX}{key}"), entry))
            .collect()
    }

    fn declared(&self) -> Vec<(String, SchemaEntry)> {
        serde_json::from_str(self.schema)
            .map(|value| settings_from_schema(&value))
            .unwrap_or_else(|error| {
                tracing::warn!(
                    server = self.server,
                    %error,
                    "invalid language server settings schema"
                );
                Vec::new()
            })
    }
}

/// The server's `initialization_options` from its schema's changed settings
/// with the raw JSON field merged over them (the raw field wins).
pub(crate) fn initialization_options(
    origin: &str,
    server: &str,
    value: impl Fn(&str) -> Option<ConfigValue>,
    raw: Option<Value>,
) -> Option<Value> {
    let Some(registration) = ServerConfigSchema::of(origin, server) else {
        return raw;
    };
    let mut changed = changed_options(&registration.declared(), |key| {
        value(&format!("{OPTIONS_PREFIX}{key}"))
    });
    if changed
        .as_object()
        .is_some_and(|options| !options.is_empty())
    {
        if let Some(raw) = &raw {
            merge_json(&mut changed, raw);
        }
        Some(changed)
    } else {
        raw
    }
}

/// The settings a language server's JSON Schema describes, by dotted name (`format.mode`).
fn settings_from_schema(schema: &Value) -> Vec<(String, SchemaEntry)> {
    let mut settings = Vec::new();
    collect(schema, "", &mut settings);
    settings
}

/// The values that differ from their default, as the nested JSON the server reads.
pub(crate) fn changed_options(
    settings: &[(String, SchemaEntry)],
    value: impl Fn(&str) -> Option<ConfigValue>,
) -> Value {
    let mut options = Value::Object(serde_json::Map::new());
    for (name, entry) in settings {
        let Some(current) = value(name) else {
            continue;
        };
        if current == entry.default {
            continue;
        }
        let value = match current {
            ConfigValue::Bool(v) => Value::Bool(v),
            ConfigValue::Int(v) => Value::from(v),
            ConfigValue::String(v) => Value::String(v),
            _ => continue,
        };
        let nested = name
            .rsplit('.')
            .fold(value, |value, key| serde_json::json!({ (key): value }));
        merge_json(&mut options, &nested);
    }
    options
}

fn collect(schema: &Value, prefix: &str, settings: &mut Vec<(String, SchemaEntry)>) {
    let Some(properties) = schema.get("properties").and_then(Value::as_object) else {
        return;
    };
    for (name, property) in properties {
        let path = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}.{name}")
        };
        if property.get("properties").is_some_and(Value::is_object) {
            collect(property, &path, settings);
        } else if let Some(entry) = entry(property, &path) {
            settings.push((path, entry));
        }
    }
}

fn entry(property: &Value, path: &str) -> Option<SchemaEntry> {
    let text = |key: &str| property.get(key).and_then(Value::as_str);
    let description = text("description").unwrap_or("");
    let mut parts = path.rsplitn(2, '.');
    let name = parts.next()?;
    let page = parts.next().map_or_else(
        || "Settings".to_string(),
        |group| group.split('.').map(words).collect::<Vec<_>>().join(" "),
    );
    let kind = text("type")?;
    let default = property.get("default")?;
    let entry = match kind {
        "boolean" => {
            SchemaEntry::new(description, default.as_bool()?).field_type(FieldType::Checkbox)
        }
        "integer" => {
            let value = default.as_i64()?;
            let min = property.get("minimum").and_then(Value::as_i64);
            let max = property.get("maximum").and_then(Value::as_i64);
            if min.is_some_and(|m| value < m) || max.is_some_and(|m| value > m) {
                return None;
            }
            SchemaEntry::new(description, value)
                .field_type(FieldType::NumberInput {
                    min: min.map(|v| v as f64),
                    max: max.map(|v| v as f64),
                    step: Some(1.0),
                })
                .validator(Validator::int_range(
                    min.unwrap_or(i64::MIN),
                    max.unwrap_or(i64::MAX),
                ))
        }
        "string" => {
            let value = default.as_str()?;
            match property.get("enum").and_then(Value::as_array) {
                Some(values) => {
                    let mut names = Vec::new();
                    for choice in values {
                        names.push(choice.as_str()?);
                    }
                    if !names.contains(&value) {
                        return None;
                    }
                    let described = property.get("enumDescriptions").and_then(Value::as_array);
                    let options = names
                        .iter()
                        .enumerate()
                        .map(|(i, &value)| {
                            let label = described
                                .and_then(|d| d.get(i))
                                .and_then(Value::as_str)
                                .unwrap_or(value);
                            DropdownOption::new(label, value)
                        })
                        .collect();
                    SchemaEntry::new(description, value)
                        .field_type(FieldType::Dropdown { options })
                        .validator(Validator::string_one_of(names))
                }
                None => SchemaEntry::new(description, value).field_type(FieldType::TextInput {
                    placeholder: None,
                    multiline: false,
                }),
            }
        }
        _ => return None,
    };
    Some(entry.label(words(name)).page(page))
}

fn words(name: &str) -> String {
    let mut text = String::new();
    for c in name.chars() {
        if c.is_uppercase() && !text.is_empty() {
            text.push(' ');
        }
        text.push(c.to_ascii_lowercase());
    }
    if let Some(first) = text.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulsar_config::{ConfigManager, NamespaceSchema};

    const JJP: &str = include_str!("../tests/fixtures/jjp-settings.schema.json");

    fn lookup<'a>(settings: &'a [(String, SchemaEntry)], name: &str) -> &'a SchemaEntry {
        &settings
            .iter()
            .find(|(key, _)| key == name)
            .unwrap_or_else(|| panic!("no setting {name}"))
            .1
    }

    #[test]
    fn jjp_schema_gives_its_three_settings() {
        let schema: Value = serde_json::from_str(JJP).unwrap();
        let settings = settings_from_schema(&schema);
        let mut names: Vec<&str> = settings.iter().map(|(name, _)| name.as_str()).collect();
        names.sort();
        assert_eq!(
            names,
            ["format.endOfLine", "format.mode", "format.preferredWidth"]
        );

        let mode = lookup(&settings, "format.mode");
        assert_eq!(mode.label.as_deref(), Some("Mode"));
        assert_eq!(mode.page.as_deref(), Some("Format"));
        assert_eq!(mode.default, ConfigValue::String("pretty".into()));
        let FieldType::Dropdown { options } = mode.field_type.as_ref().unwrap() else {
            panic!("mode is not a dropdown");
        };
        assert_eq!(
            options,
            &[
                DropdownOption::new("Pretty print with indentation and line breaks", "pretty"),
                DropdownOption::new(
                    "Remove all insignificant whitespace, also known as minifying",
                    "uglify"
                ),
            ]
        );

        let width = lookup(&settings, "format.preferredWidth");
        assert_eq!(width.label.as_deref(), Some("Preferred width"));
        assert_eq!(width.page.as_deref(), Some("Format"));
        assert_eq!(width.default, ConfigValue::Int(80));
        assert_eq!(
            width.field_type,
            Some(FieldType::NumberInput {
                min: Some(0.0),
                max: None,
                step: Some(1.0),
            })
        );
    }

    #[test]
    fn other_shapes_are_left_out() {
        let schema = serde_json::json!({
            "type": "object",
            "properties": {
                "enabled": { "type": "boolean", "default": true, "description": "On" },
                "name": { "type": "string", "default": "x" },
                "paths": { "type": "array", "default": [] },
                "missing": { "type": "boolean" },
                "wrong": { "type": "integer", "default": "x" }
            }
        });
        let settings = settings_from_schema(&schema);
        let mut names: Vec<&str> = settings.iter().map(|(name, _)| name.as_str()).collect();
        names.sort();
        assert_eq!(names, ["enabled", "name"]);
        let enabled = lookup(&settings, "enabled");
        assert_eq!(enabled.label.as_deref(), Some("Enabled"));
        assert_eq!(enabled.page.as_deref(), Some("Settings"));
        assert_eq!(enabled.default, ConfigValue::Bool(true));
        assert_eq!(enabled.field_type, Some(FieldType::Checkbox));
        let name = lookup(&settings, "name");
        assert_eq!(name.default, ConfigValue::String("x".into()));
        assert_eq!(
            name.field_type,
            Some(FieldType::TextInput {
                placeholder: None,
                multiline: false,
            })
        );
    }

    #[test]
    fn invalid_defaults_and_choices_are_left_out() {
        let schema = serde_json::json!({
            "type": "object",
            "properties": {
                "badChoice": { "type": "string", "enum": ["x", "y"], "default": "z" },
                "belowMin": { "type": "integer", "minimum": 1, "default": 0 },
                "badEnum": {
                    "type": "string",
                    "enum": [null, "x"],
                    "enumDescriptions": ["None", "Ex"],
                    "default": "x"
                }
            }
        });
        assert!(settings_from_schema(&schema).is_empty());
    }

    #[test]
    fn only_changed_values_are_sent_as_nested_options() {
        let schema: Value = serde_json::from_str(JJP).unwrap();
        let cfg = ConfigManager::new();
        let page = settings_from_schema(&schema)
            .into_iter()
            .fold(NamespaceSchema::new("JJP", ""), |s, (k, e)| s.setting(k, e));
        let handle = cfg.register("plugin", "jjp", page).unwrap();
        let read = || changed_options(&settings_from_schema(&schema), |key| handle.get(key).ok());
        assert_eq!(read(), serde_json::json!({}));

        handle.set("format.mode", "uglify").unwrap();
        handle.set("format.preferredWidth", 120_i64).unwrap();
        assert_eq!(
            read(),
            serde_json::json!({ "format": { "mode": "uglify", "preferredWidth": 120 } })
        );
    }
}
