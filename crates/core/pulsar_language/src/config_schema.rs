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
    /// The VS Code section prefix in setting names (`rust-analyzer.`), empty if none.
    pub section: &'static str,
    /// Options the plugin always sends: values here become setting defaults.
    pub starting: Value,
    /// The alternative server this belongs to (`None`: the server itself).
    pub alternative: Option<&'static str>,
}

impl pulsar_plugins::Contribution for ServerConfigSchema {
    const CATEGORY: &'static str = "language server settings schema";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        let alternative = self
            .alternative
            .map(|name| format!(".{name}"))
            .unwrap_or_default();
        format!("{}.{}{}", self.origin, self.server, alternative)
    }

    fn label(&self) -> String {
        self.server.to_string()
    }
}

pulsar_plugins::registration!(ServerConfigSchema);

/// The key prefix of a schema setting in the server's settings group.
const OPTIONS_PREFIX: &str = "options.";

impl ServerConfigSchema {
    pub(crate) fn for_server<'a>(
        origin: &'a str,
        server: &'a str,
    ) -> impl Iterator<Item = &'static Self> + 'a {
        pulsar_plugins::all_registered::<Self>()
            .filter(move |schema| schema.origin == origin && schema.server == server)
    }

    pub(crate) fn of(
        origin: &str,
        server: &str,
        alternative: Option<&str>,
    ) -> Option<&'static Self> {
        Self::for_server(origin, server).find(|schema| schema.alternative == alternative)
    }

    fn key_prefix(&self) -> String {
        let alternative = self
            .alternative
            .map_or(String::new(), |name| format!("{name}_"));
        format!("{alternative}{OPTIONS_PREFIX}")
    }

    pub(crate) fn settings(&self) -> Vec<(String, SchemaEntry)> {
        let prefix = self.key_prefix();
        self.declared()
            .into_iter()
            .map(|(key, entry)| (format!("{prefix}{key}"), entry))
            .collect()
    }

    fn declared(&self) -> Vec<(String, SchemaEntry)> {
        serde_json::from_str(self.schema)
            .map(|value| parse_schema(&value, self.section, &self.starting))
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
    alternative: Option<&str>,
    value: impl Fn(&str) -> Option<ConfigValue>,
    raw: Option<Value>,
) -> Option<Value> {
    let Some(registration) = ServerConfigSchema::of(origin, server, alternative) else {
        return raw;
    };
    let prefix = registration.key_prefix();
    let mut changed = changed_options(&registration.declared(), |key| {
        value(&format!("{prefix}{key}"))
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
#[cfg(test)]
fn settings_from_schema(schema: &Value) -> Vec<(String, SchemaEntry)> {
    parse_schema(schema, "", &Value::Null)
}

fn parse_schema(schema: &Value, section: &str, starting: &Value) -> Vec<(String, SchemaEntry)> {
    let mut settings = Vec::new();
    let parts = match schema {
        Value::Array(parts) => parts.as_slice(),
        _ => std::slice::from_ref(schema),
    };
    for part in parts {
        collect(part, "", section, starting, &mut settings);
    }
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

fn collect(
    schema: &Value,
    prefix: &str,
    section: &str,
    starting: &Value,
    settings: &mut Vec<(String, SchemaEntry)>,
) {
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
            collect(property, &path, section, starting, settings);
        } else if let Some(path) = after_section(&path, section) {
            if let Some(entry) = entry(property, path, starting, section) {
                settings.push((path.to_string(), entry));
            }
        }
    }
}

fn after_section<'a>(path: &'a str, section: &str) -> Option<&'a str> {
    if section.is_empty() {
        return Some(path);
    }
    path.strip_prefix(section)?.strip_prefix('.')
}

fn starting_at<'a>(starting: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.')
        .try_fold(starting, |value, key| value.get(key))
}

fn default_value<T>(
    path: &str,
    starting: Option<&Value>,
    schema_default: Option<&Value>,
    read: impl Fn(&Value) -> Option<T>,
) -> Option<T> {
    if let Some(value) = starting {
        if let Some(value) = read(value) {
            return Some(value);
        }
        tracing::warn!(
            setting = path,
            ?value,
            "server starting value is invalid for this setting"
        );
    }
    schema_default.and_then(read)
}

fn entry(property: &Value, path: &str, starting: &Value, section: &str) -> Option<SchemaEntry> {
    let text = |key: &str| property.get(key).and_then(Value::as_str);
    let description = text("description")
        .or_else(|| text("markdownDescription"))
        .unwrap_or("");
    let mut parts = path.rsplitn(2, '.');
    let name = parts.next()?;
    let page = parts.next().map_or_else(
        || "Settings".to_string(),
        |group| group.split('.').map(words).collect::<Vec<_>>().join(" "),
    );
    let page = if section.is_empty() {
        page
    } else {
        format!("{section}: {page}")
    };
    let kind = text("type")?;
    let schema_default = property.get("default");
    let starting = starting_at(starting, path);
    let entry = match kind {
        "boolean" => SchemaEntry::new(
            description,
            default_value(path, starting, schema_default, Value::as_bool)?,
        )
        .field_type(FieldType::Checkbox),
        "integer" => {
            let min = property.get("minimum").and_then(Value::as_i64);
            let max = property.get("maximum").and_then(Value::as_i64);
            let allowed =
                |value: i64| min.is_none_or(|m| value >= m) && max.is_none_or(|m| value <= m);
            let value = default_value(path, starting, schema_default, |v| {
                v.as_i64().filter(|v| allowed(*v))
            })?;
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
        "string" => match property.get("enum").and_then(Value::as_array) {
            Some(values) => {
                let mut names = Vec::new();
                for choice in values {
                    names.push(choice.as_str()?);
                }
                let value = default_value(path, starting, schema_default, |v| {
                    v.as_str().filter(|v| names.contains(v)).map(str::to_owned)
                })?;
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
            None => {
                let value = default_value(path, starting, schema_default, |v| {
                    v.as_str().map(str::to_owned)
                })?;
                SchemaEntry::new(description, value).field_type(FieldType::TextInput {
                    placeholder: None,
                    multiline: false,
                })
            }
        },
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
    fn vscode_schema_shapes_and_sections_are_read() {
        let object = ServerConfigSchema {
            origin: "test",
            server: "glancer",
            schema: r#"{"type":"object","properties":{
                "glancer.diagnostics.onSave":{"type":"boolean","default":false,"description":"Save"},
                "glancer.inlayHints.maxLength":{"type":"integer","minimum":0,"default":25,"markdownDescription":"Max"},
                "glancer.ignored":{"type":["string","null"],"default":null},
                "other.setting":{"type":"boolean","default":true},
                "glancer.path":{"type":"string","default":"x"}
            }}"#,
            section: "glancer",
            starting: Value::Null,
            alternative: None,
        };
        let entries = object.declared();
        let mut names: Vec<&str> = entries.iter().map(|(name, _)| name.as_str()).collect();
        names.sort();
        assert_eq!(
            names,
            ["diagnostics.onSave", "inlayHints.maxLength", "path"]
        );
        let on_save = lookup(&entries, "diagnostics.onSave");
        assert_eq!(on_save.page.as_deref(), Some("glancer: Diagnostics"));
        assert_eq!(on_save.description, "Save");
        let max = lookup(&entries, "inlayHints.maxLength");
        assert_eq!(max.description, "Max");
        assert_eq!(max.label.as_deref(), Some("Max length"));

        let list = ServerConfigSchema {
            origin: "test",
            server: "ra",
            schema: r#"[
                {"title":"Assist","properties":{"ra.assist.emitMustUse":{"type":"boolean","default":false,"markdownDescription":"Insert"}}},
                {"title":"Check","properties":{"ra.check.command":{"type":"string","enum":["a","b"],"enumDescriptions":["A","B"],"default":"a"}}}
            ]"#,
            section: "ra",
            starting: Value::Null,
            alternative: None,
        };
        let entries = list.declared();
        let mut names: Vec<&str> = entries.iter().map(|(name, _)| name.as_str()).collect();
        names.sort();
        assert_eq!(names, ["assist.emitMustUse", "check.command"]);
        assert_eq!(lookup(&entries, "assist.emitMustUse").description, "Insert");
        let FieldType::Dropdown { options } = lookup(&entries, "check.command")
            .field_type
            .as_ref()
            .unwrap()
        else {
            panic!("expected dropdown");
        };
        assert_eq!(
            options,
            &[DropdownOption::new("A", "a"), DropdownOption::new("B", "b")]
        );
    }

    #[test]
    fn starting_values_become_defaults_and_changed_values_are_sent() {
        let registration = ServerConfigSchema {
            origin: "test",
            server: "glancer",
            schema: r#"{"type":"object","properties":{
                "rust-glancer.cargo.allFeatures":{"type":"boolean","default":false}
            }}"#,
            section: "rust-glancer",
            starting: serde_json::json!({"cargo": {"allFeatures": true}}),
            alternative: None,
        };
        let entries = registration.declared();
        assert_eq!(
            lookup(&entries, "cargo.allFeatures").default,
            ConfigValue::Bool(true)
        );
        let changed = changed_options(&entries, |key| {
            (key == "cargo.allFeatures").then_some(ConfigValue::Bool(false))
        });
        assert_eq!(
            changed,
            serde_json::json!({"cargo": {"allFeatures": false}})
        );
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
