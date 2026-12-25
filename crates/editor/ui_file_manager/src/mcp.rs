//! Asset import as MCP tools: `asset_import_options` and `asset_import_source`.
//!
//! They act through the seams the import configurator window uses: the
//! format's importer (`asset_import::importer_for`), the companions plugins
//! offer (`asset_import::offers_for`) and the import service, which runs the
//! conversion as an editor task. Neither needs the UI thread.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use asset_import::{ImportMode, Importer};
use parking_lot::Mutex;
use pulsar_mcp::{Annotations, McpToolRegistration, ToolResult};
use pulsar_reflection::RUNTIME_TYPE_REGISTRY;
use serde_json::{json, Value};

/// What a call names: the project, the source file in it and its importer.
struct Source {
    project: PathBuf,
    path: PathBuf,
    ext: String,
    importer: &'static dyn Importer,
}

fn source_of(arguments: &Value) -> Result<Source, String> {
    let given = arguments
        .get("path")
        .and_then(Value::as_str)
        .ok_or("`path` is required: a source file in the project")?;
    let project = engine_state::get_project_path()
        .map(PathBuf::from)
        .ok_or("no project is open")?;
    // `join` keeps an absolute path as it is.
    let path = project.join(given);
    if !path.starts_with(&project) {
        return Err(format!(
            "{} is outside the project; copy it into {} first",
            path.display(),
            project.display()
        ));
    }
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

fn offers(source: &Source) -> Vec<asset_import::CompanionOffer> {
    asset_import::offers_for(source.importer.id(), std::slice::from_ref(&source.path))
}

fn parse(arguments: &str) -> Value {
    serde_json::from_str(arguments).unwrap_or_else(|_| json!({}))
}

fn import_options(arguments: &str) -> ToolResult {
    let source = match source_of(&parse(arguments)) {
        Ok(source) => source,
        Err(message) => return ToolResult::error(message),
    };
    let fields: Vec<Value> = source
        .importer
        .options_schema(&source.ext)
        .map(|schema| {
            schema
                .fields
                .iter()
                .map(|field| {
                    json!({
                        "key": field.key,
                        "label": field.label,
                        "doc": field.doc,
                        "default": RUNTIME_TYPE_REGISTRY
                            .serialize_json_for_any(field.default.as_ref())
                            .ok(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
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
        "fields": fields,
        "current": default_options(&source),
        "companions": companions,
    }))
}

fn import_source(arguments: &str) -> ToolResult {
    let arguments = parse(arguments);
    let source = match source_of(&arguments) {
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
    let mut chosen = default_options(&source);
    if let Some(given) = arguments.get("options") {
        let (Some(given), Some(chosen)) = (given.as_object(), chosen.as_object_mut()) else {
            return ToolResult::error("`options` is an object of field key to value");
        };
        let known = source.importer.options_schema(&source.ext);
        for (key, value) in given {
            if !known
                .as_ref()
                .is_some_and(|schema| schema.fields.iter().any(|field| field.key == *key))
            {
                return ToolResult::error(format!(
                    "no import option `{key}`; asset_import_options lists them"
                ));
            }
            chosen.insert(key.clone(), value.clone());
        }
    }
    let offered = offers(&source);
    let companions: Vec<String> = match arguments.get("companions") {
        None => offered
            .into_iter()
            .filter(|offer| offer.offer.default_enabled)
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
    let dir: &Path = source.path.parent().unwrap_or(&source.project);
    let asset = source.importer.asset_path(dir, &source.path);
    let options = source
        .importer
        .stored_options(&asset, &source.ext, Some(&chosen));
    let tasks = asset_import::submit_import_with_companions(
        source.project.clone(),
        vec![source.path.clone()],
        mode,
        Arc::new(Mutex::new(options)),
        companions.clone(),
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
        description: "For a source file in the project (a model such as .gltf or .fbx): which importer takes it, its option fields with their defaults, the values it would use now, and the companions plugins offer (such as generating materials). Call before asset_import_source.",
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
        description: "Import a source file of the project into native assets, as the import window's Import and link (or Convert in place) button does. Runs as an editor task: poll tasks_list with the returned id, and read its log with logs_query. Overwrites the assets an earlier import of the same source wrote; \"convert\" also moves the source to the project's trash.",
        input_schema: r#"{"type":"object","properties":{"path":{"type":"string","description":"The source file, absolute or relative to the project."},"mode":{"type":"string","enum":["link","convert"],"description":"link (default) keeps the source and reimports when it changes; convert replaces it."},"options":{"type":"object","description":"Option field key to value, over the defaults (asset_import_options)."},"companions":{"type":"array","items":{"type":"string"},"description":"Companion ids to run; omitted, the ones offered on by default; [] runs none."}},"required":["path"]}"#,
        annotations: Annotations::DESTRUCTIVE,
        call: import_source,
    }
}
