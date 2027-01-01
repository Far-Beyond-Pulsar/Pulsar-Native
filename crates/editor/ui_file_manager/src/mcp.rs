//! Asset import as MCP tools: `asset_import_options` and `asset_import_source`.
//!
//! They act through the seams the import configurator window uses: the
//! format's importer (`asset_import::importer_for`), the companions plugins
//! offer (`asset_import::offers_for`) and the import service, which runs the
//! conversion as an editor task. Neither needs the UI thread.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use asset_import::{
    FieldKind, FormatPresets, ImportField, ImportMode, ImportPresets, ImportRequest,
    ImportSettings, Importer,
};
use engine_fs::project_path::{in_project, Access};
use pulsar_mcp::{Annotations, McpToolRegistration, ToolResult};
use serde_json::{json, Value};

/// What a call names: the project, the source file in it and its importer.
struct Source {
    project: PathBuf,
    path: PathBuf,
    ext: String,
    importer: &'static dyn Importer,
}

fn source_of(arguments: &Value, access: Access) -> Result<Source, String> {
    let given = arguments
        .get("path")
        .and_then(Value::as_str)
        .ok_or("`path` is required: a source file in the project")?;
    let project = engine_state::get_project_path()
        .map(PathBuf::from)
        .ok_or("no project is open")?;
    let found =
        in_project(&project, Path::new(given), access).map_err(|refused| refused.to_string())?;
    // The import works out names from the project's own spelling.
    let path = if found.path.starts_with(&project) {
        found.path
    } else {
        project.join(found.relative)
    };
    if !engine_fs::virtual_fs::exists(&path).unwrap_or(false) {
        return Err(format!("{} does not exist", path.display()));
    }
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let importer = asset_import::importer_for(&ext)
        .ok_or_else(|| format!("{} is not an importable format", path.display()))?;
    Ok(Source {
        project,
        path,
        ext,
        importer,
    })
}

/// The importer's options when the caller names none.
fn default_options(source: &Source) -> Value {
    let dir = source.path.parent().unwrap_or(&source.project);
    let asset = source.importer.asset_path(dir, &source.path);
    let defaults = source.importer.stored_options(&asset, &source.ext, None);
    source.importer.serialize_options(&defaults)
}

/// An option as the tool lists it, with what it may hold.
fn describe(field: &ImportField) -> Value {
    let mut described = json!({
        "key": field.key,
        "label": field.label,
        "doc": field.doc,
        "group": field.group,
        "default": field.default,
    });
    let holds = match &field.kind {
        FieldKind::Bool => json!({"kind": "bool"}),
        FieldKind::Int { min, max, .. } => json!({"kind": "int", "min": min, "max": max}),
        FieldKind::Float { min, max, .. } => json!({"kind": "float", "min": min, "max": max}),
        FieldKind::Choice(choices) => json!({
            "kind": "choice",
            "choices": choices
                .iter()
                .map(|choice| json!({"value": choice.value, "label": choice.label}))
                .collect::<Vec<_>>(),
        }),
        FieldKind::Text => json!({"kind": "text"}),
    };
    if let (Some(described), Value::Object(holds)) = (described.as_object_mut(), holds) {
        described.extend(holds);
    }
    described
}

/// The options to import with: `given` over `defaults`, each value checked.
fn chosen_options(
    fields: &[ImportField],
    mut defaults: Value,
    given: &Value,
) -> Result<Value, String> {
    if !defaults.is_object() {
        defaults = json!({});
    }
    let (Some(given), Some(chosen)) = (given.as_object(), defaults.as_object_mut()) else {
        return Err("`options` is an object of field key to value".into());
    };
    for (key, value) in given {
        let field = fields
            .iter()
            .find(|field| field.key == *key)
            .ok_or_else(|| format!("no import option `{key}`; asset_import_options lists them"))?;
        chosen.insert(key.clone(), field.check(value)?);
    }
    Ok(defaults)
}

fn fields(source: &Source) -> Vec<ImportField> {
    source
        .importer
        .options_schema(&source.ext)
        .map(|schema| schema.fields)
        .unwrap_or_default()
}

fn offers(source: &Source) -> Vec<asset_import::CompanionOffer> {
    asset_import::offers_for(source.importer.id(), std::slice::from_ref(&source.path))
}

/// The presets the project keeps for the format of `source`.
fn presets(source: &Source) -> FormatPresets {
    let mut presets = ImportPresets::load(&source.project);
    presets.formats.remove(&source.ext).unwrap_or_default()
}

/// The presets as the options answer lists them, each with the values it would
/// give now.
fn describe_presets(presets: &FormatPresets, fields: &[ImportField]) -> Value {
    let settings = |kept: &ImportSettings| json!({"options": kept.complete(fields), "companions": kept.companions});
    let named: serde_json::Map<String, Value> = presets
        .named
        .iter()
        .map(|(name, kept)| (name.clone(), settings(kept)))
        .collect();
    json!({
        "named": named,
        "last_used": presets.last.as_ref().map(settings),
        "automatic": presets.automatic.as_ref().map(settings),
    })
}

/// The kept settings a call asks for, if it asks for any.
fn kept_settings<'a>(
    presets: &'a FormatPresets,
    arguments: &Value,
) -> Result<Option<&'a ImportSettings>, String> {
    let name = match arguments.get("preset") {
        None | Some(Value::Null) => None,
        Some(name) => Some(name.as_str().ok_or("`preset` is the name of a preset")?),
    };
    let last = match arguments.get("last_used") {
        None | Some(Value::Null) => false,
        Some(last) => last.as_bool().ok_or("`last_used` is true or false")?,
    };
    match (name, last) {
        (Some(_), true) => Err("name `preset` or `last_used`, not both".into()),
        (Some(name), false) => presets.named.get(name).map(Some).ok_or_else(|| {
            let known: Vec<&str> = presets.named.keys().map(String::as_str).collect();
            let known = if known.is_empty() {
                "none".to_string()
            } else {
                known.join(", ")
            };
            format!(
                "no preset `{name}` for this format; there are: {known} (a damaged import_presets.json reads as none: logs_query says so)"
            )
        }),
        (None, true) => presets
            .last
            .as_ref()
            .map(Some)
            .ok_or_else(|| "nothing of this format was imported from the window yet".into()),
        (None, false) => Ok(None),
    }
}

/// `defaults` with the values of the kept settings `kept`, as the import window
/// applies a preset.
fn with_kept(fields: &[ImportField], mut defaults: Value, kept: &ImportSettings) -> Value {
    if !defaults.is_object() {
        defaults = json!({});
    }
    if let Some(values) = defaults.as_object_mut() {
        values.extend(kept.complete(fields));
    }
    defaults
}

fn parse(arguments: &str) -> Value {
    serde_json::from_str(arguments).unwrap_or_else(|_| json!({}))
}

fn import_options(arguments: &str) -> ToolResult {
    let source = match source_of(&parse(arguments), Access::Read) {
        Ok(source) => source,
        Err(message) => return ToolResult::error(message),
    };
    let companions: Vec<Value> = offers(&source)
        .into_iter()
        .map(|offer| {
            json!({
                "id": offer.companion_id,
                "label": offer.offer.label,
                "description": offer.offer.description,
                "default": offer.offer.default_enabled,
            })
        })
        .collect();
    ToolResult::json(&json!({
        "importer": source.importer.id(),
        "fields": fields(&source).iter().map(describe).collect::<Vec<_>>(),
        "current": default_options(&source),
        "companions": companions,
        "presets": describe_presets(&presets(&source), &fields(&source)),
    }))
}

fn import_source(arguments: &str) -> ToolResult {
    let arguments = parse(arguments);
    let source = match source_of(&arguments, Access::Write) {
        Ok(source) => source,
        Err(message) => return ToolResult::error(message),
    };
    let mode = match arguments.get("mode").and_then(Value::as_str) {
        None | Some("link") => ImportMode::Link,
        Some("convert") => ImportMode::ConvertInPlace,
        Some(other) => {
            return ToolResult::error(format!("`mode` is \"link\" or \"convert\", not {other:?}"))
        }
    };
    let presets = presets(&source);
    let kept = match kept_settings(&presets, &arguments) {
        Ok(kept) => kept,
        Err(message) => return ToolResult::error(message),
    };
    let mut chosen = default_options(&source);
    if let Some(kept) = kept {
        chosen = with_kept(&fields(&source), chosen, kept);
    }
    if let Some(given) = arguments.get("options") {
        chosen = match chosen_options(&fields(&source), chosen, given) {
            Ok(chosen) => chosen,
            Err(message) => return ToolResult::error(message),
        };
    }
    let offered = offers(&source);
    let companions: Vec<String> = match arguments.get("companions") {
        None => offered
            .into_iter()
            .filter(|offer| match kept {
                Some(kept) => kept.companions.contains(&offer.companion_id),
                None => offer.offer.default_enabled,
            })
            .map(|offer| offer.companion_id)
            .collect(),
        Some(wanted) => {
            let Ok(wanted) = serde_json::from_value::<Vec<String>>(wanted.clone()) else {
                return ToolResult::error("`companions` is an array of companion ids");
            };
            if let Some(unknown) = wanted
                .iter()
                .find(|id| !offered.iter().any(|offer| offer.companion_id == **id))
            {
                return ToolResult::error(format!(
                    "no companion `{unknown}` is offered for this source"
                ));
            }
            wanted
        }
    };
    let tasks = asset_import::submit(
        ImportRequest {
            project_root: source.project.clone(),
            sources: vec![source.path],
            mode,
            options: chosen.clone(),
            companions: companions.clone(),
        },
        Arc::new(|_| {}),
    );
    ToolResult::json(&json!({
        "task_ids": tasks.iter().map(|task| task.get()).collect::<Vec<_>>(),
        "options": chosen,
        "companions": companions,
    }))
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "asset_import_options",
        title: "Describe how a source file would import",
        description: "For a source file in the project (a model such as .gltf or .fbx): which importer takes it, its option fields with their defaults and what each may hold, the values it would use now, the companions plugins offer (such as generating materials), and the presets kept for its format (named, last used, and the one new files get without asking). Call before asset_import_source.",
        input_schema: r#"{"type":"object","properties":{"path":{"type":"string","description":"The source file, absolute or relative to the project."}},"required":["path"]}"#,
        annotations: Annotations::READ_ONLY,
        call: import_options,
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "asset_import_source",
        title: "Import a source file",
        description: "Import a source file of the project into native assets, as the import window does. `preset` or `last_used` takes the settings kept for its format (asset_import_options lists them); `options` and `companions` override them. Runs as an editor task: poll tasks_list with the returned id, and read its log with logs_query. Overwrites the assets an earlier import of the same source wrote; \"convert\" also moves the source to the project's trash.",
        input_schema: r#"{"type":"object","properties":{"path":{"type":"string","description":"The source file, absolute or relative to the project."},"mode":{"type":"string","enum":["link","convert"],"description":"link (default) keeps the source and reimports when it changes; convert replaces it."},"preset":{"type":"string","description":"A named preset of this format."},"last_used":{"type":"boolean","description":"The settings of the last import of this format from the import window."},"options":{"type":"object","description":"Option field key to value, over the preset or the defaults (asset_import_options)."},"companions":{"type":"array","items":{"type":"string"},"description":"Companion ids to run; omitted, those of the preset, or else the ones offered on by default; [] runs none."}},"required":["path"]}"#,
        annotations: Annotations::DESTRUCTIVE,
        call: import_source,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_are_checked_before_an_import_starts() {
        let fields = [ImportField {
            key: "scale".into(),
            label: "Scale".into(),
            doc: String::new(),
            group: "Size".into(),
            kind: FieldKind::Float {
                min: Some(0.0001),
                max: None,
                step: None,
            },
            default: json!(1.0),
        }];
        let choose = |given: Value| chosen_options(&fields, json!({"kept": true}), &given);
        assert_eq!(
            choose(json!({"scale": 2})),
            Ok(json!({"kept": true, "scale": 2.0}))
        );
        assert!(choose(json!({"scale": 0})).unwrap_err().contains("0.0001"));
        assert!(choose(json!({"up_axis": "Y"}))
            .unwrap_err()
            .contains("up_axis"));
        assert_eq!(describe(&fields[0])["kind"], "float");
    }

    #[test]
    fn a_call_takes_the_settings_kept_for_the_format() {
        let fields = [ImportField {
            key: "scale".into(),
            label: "Scale".into(),
            doc: String::new(),
            group: "Size".into(),
            kind: FieldKind::Float {
                min: Some(0.0001),
                max: None,
                step: None,
            },
            default: json!(1.0),
        }];
        let kept = |scale: f64| ImportSettings {
            options: [("scale".to_string(), json!(scale))].into_iter().collect(),
            companions: vec!["parts".into()],
        };
        let mut presets = FormatPresets::default();
        presets.named.insert("Props".into(), kept(0.01));

        let chosen = kept_settings(&presets, &json!({"preset": "Props"}));
        let chosen = chosen.unwrap().unwrap();
        assert_eq!(
            with_kept(&fields, json!({"kept": true, "scale": 5.0}), chosen),
            json!({"kept": true, "scale": 0.01})
        );
        assert_eq!(kept_settings(&presets, &json!({})), Ok(None));
        let refused = |arguments: Value| kept_settings(&presets, &arguments).unwrap_err();
        assert!(refused(json!({"preset": "props"})).contains("Props"));
        assert!(refused(json!({"preset": 1})).contains("name"));
        assert!(refused(json!({"last_used": true})).contains("yet"));
        assert!(refused(json!({"preset": "Props", "last_used": true})).contains("not both"));
        let listed = describe_presets(&presets, &fields);
        assert_eq!(listed["named"]["Props"]["options"]["scale"], 0.01);
        assert_eq!(listed["named"]["Props"]["companions"], json!(["parts"]));
        assert_eq!(listed["last_used"], Value::Null);
    }
}
