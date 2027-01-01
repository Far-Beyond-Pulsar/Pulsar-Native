//! The editor's existing AI tools, through the protocol, unchanged.
//!
//! The chat panel's tools are the plugin manager's: every loaded plugin's
//! `ai_tools()` and every built-in provider's (the level editor's scene tools, the
//! Blueprint editor's). [`PluginToolBridge`](plugin_manager::tool_bridge::PluginToolBridge)
//! lists them with their JSON schemas and runs them against a file context. This
//! provider lists that same set (rebuilt on each `tools/list`, so a plugin that
//! loads later appears) and runs a call through the bridge, so the chat panel and an
//! external client use one set of tools with one behaviour.
//!
//! The bridge runs a tool against a file: the level or asset it acts on. A call
//! may pass `file_path` for that (a relative one is a file in the open project);
//! without it the tool acts on the editor that is
//! open (the level editor picks its only open level), which is what a call that
//! names no file means in the chat panel too.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use plugin_editor_api::{AiToolDefinition, ToolEffect};
use plugin_manager::tool_bridge::no_file_named;
use pulsar_mcp::{Annotations, ToolInfo, ToolProvider, ToolResult};
use serde_json::{Value, json};

struct AiTools;

/// The MCP label of a tool: what it declares it does, and for a tool that
/// declares nothing what its name says.
fn annotations_of(tool: &AiToolDefinition) -> Annotations {
    match tool.effect {
        Some(ToolEffect::ReadOnly) => Annotations::READ_ONLY,
        Some(ToolEffect::Writes) => Annotations::WRITES,
        Some(ToolEffect::WritesIdempotent) => Annotations {
            idempotent: true,
            ..Annotations::WRITES
        },
        Some(ToolEffect::Destructive) => Annotations::DESTRUCTIVE,
        None => annotations_for(&tool.name),
    }
}

/// What a tool name says about its effects, for a tool that declares none: a
/// conservative reading of the verb, where an unknown verb is a write.
fn annotations_for(name: &str) -> Annotations {
    let words: Vec<&str> = name.split('_').collect();
    let has = |verbs: &[&str]| words.iter().any(|word| verbs.contains(word));
    if has(&["delete", "remove", "destroy", "overwrite", "save", "clear"]) {
        Annotations::DESTRUCTIVE
    } else if has(&[
        "list", "get", "query", "describe", "find", "read", "search", "inspect",
    ]) {
        Annotations::READ_ONLY
    } else {
        Annotations::WRITES
    }
}

fn file_context() -> PathBuf {
    // The caller named no file: the tool picks the open editor.
    engine_state::get_project_path()
        .map(|root| no_file_named(Path::new(&root)))
        .unwrap_or_default()
}

/// The file a call's `file_path` names: a relative path is one in the open
/// project, as the chat panel reads it, and it must exist there. A mistyped one
/// is refused here, before a tool that falls back to what is open can take it.
/// The bridge's file-system check still refuses a path that leaves the project.
fn named_file(path: &str, project: Option<&Path>) -> Result<PathBuf, String> {
    match project {
        // An empty path names no file.
        Some(root) if !path.is_empty() && Path::new(path).is_relative() => {
            let file = root.join(path);
            // A full path: the bridge would join a relative one to the project again.
            let file = std::path::absolute(&file).unwrap_or(file);
            if engine_fs::virtual_fs::exists(&file).unwrap_or(false) {
                Ok(file)
            } else {
                Err(format!("'{path}' is not in the project"))
            }
        }
        _ => Ok(PathBuf::from(path)),
    }
}

impl ToolProvider for AiTools {
    fn name(&self) -> &str {
        "ai-tools"
    }

    fn list(&self) -> Vec<ToolInfo> {
        let Some(manager) = plugin_manager::global() else {
            return Vec::new();
        };
        let bridge = manager.read().build_tool_bridge();
        bridge
            .all_tools()
            .into_iter()
            .map(|tool| {
                let mut schema = tool.definition.parameters_json_schema.clone();
                if !schema.is_object() {
                    schema = json!({ "type": "object", "properties": {} });
                }
                if schema.get("type").is_none() {
                    schema["type"] = json!("object");
                }
                // The file the tool acts on, when the tool does not name its own.
                let properties = schema
                    .as_object_mut()
                    .map(|object| {
                        object
                            .entry("properties")
                            .or_insert_with(|| json!({}))
                    })
                    .and_then(Value::as_object_mut);
                if let Some(properties) = properties {
                    properties.entry("file_path").or_insert_with(|| {
                        json!({
                            "type": "string",
                            "description": "Optional: the level or asset file this call is for (to pick one of several open editors), as a full path or one relative to the project. Omit to act on the open editor."
                        })
                    });
                }
                ToolInfo {
                    annotations: annotations_of(&tool.definition),
                    title: tool.definition.name.clone(),
                    description: tool.definition.description.clone(),
                    input_schema: schema,
                    source: tool.plugin_id.to_string(),
                    name: tool.definition.name,
                }
            })
            .collect()
    }

    fn call(&self, tool: &str, arguments: &str) -> Option<ToolResult> {
        let manager = plugin_manager::global()?;
        let bridge = manager.read().build_tool_bridge();
        bridge
            .all_tools()
            .iter()
            .find(|t| t.definition.name == tool)?;
        let mut arguments: Value = serde_json::from_str(arguments).unwrap_or_else(|_| json!({}));
        // `file_path` is ours unless the tool's own schema declares it.
        let declared = bridge
            .all_tools()
            .iter()
            .find(|t| t.definition.name == tool)
            .is_some_and(|t| {
                t.definition.parameters_json_schema["properties"]
                    .get("file_path")
                    .is_some()
            });
        let file = match arguments.get("file_path").and_then(Value::as_str) {
            Some(path) if !declared => {
                let project = engine_state::get_project_path().map(PathBuf::from);
                let path = match named_file(path, project.as_deref()) {
                    Ok(path) => path,
                    Err(error) => return Some(ToolResult::error(error)),
                };
                if let Some(object) = arguments.as_object_mut() {
                    object.remove("file_path");
                }
                path
            }
            _ => file_context(),
        };
        let outcome = bridge.execute_tool_direct(tool, &file, arguments)?;
        Some(match outcome {
            Ok(value) => {
                let mut result = ToolResult::json(&value);
                if !value.is_object() {
                    // Structured content is an object; a bare value is text only.
                    result.structured = None;
                }
                result
            }
            Err(error) => ToolResult::error(error.to_string()),
        })
    }
}

pub(crate) fn install() {
    pulsar_mcp::add_provider(Arc::new(AiTools));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_relative_file_path_is_in_the_project() {
        let project = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        assert_eq!(
            named_file("src/lib.rs", Some(project)),
            Ok(project.join("src/lib.rs"))
        );
        assert!(named_file("src/lbi.rs", Some(project)).is_err());
        let full = std::env::temp_dir().join("elsewhere.level");
        assert_eq!(
            named_file(full.to_str().expect("a UTF-8 temp dir"), Some(project)),
            Ok(full)
        );
        assert_eq!(named_file("", Some(project)), Ok(PathBuf::new()));
        assert_eq!(
            named_file("town.level", None),
            Ok(PathBuf::from("town.level"))
        );
    }

    #[test]
    fn a_declared_effect_is_the_label_whatever_the_name_says() {
        let tool = |effect| {
            let tool = AiToolDefinition::new("level_editor_delete_objects", "", json!({}));
            annotations_of(&match effect {
                Some(effect) => tool.with_effect(effect),
                None => tool,
            })
        };
        assert_eq!(tool(Some(ToolEffect::ReadOnly)), Annotations::READ_ONLY);
        assert_eq!(tool(Some(ToolEffect::Writes)), Annotations::WRITES);
        assert_eq!(
            tool(Some(ToolEffect::WritesIdempotent)),
            Annotations {
                idempotent: true,
                ..Annotations::WRITES
            }
        );
        assert_eq!(
            tool(Some(ToolEffect::Destructive)),
            Annotations::DESTRUCTIVE
        );
        // Nothing declared: the name decides, as before.
        assert_eq!(tool(None), Annotations::DESTRUCTIVE);
    }

    #[test]
    fn effects_are_read_from_the_verb() {
        assert_eq!(
            annotations_for("level_editor_list_objects"),
            Annotations::READ_ONLY
        );
        assert_eq!(
            annotations_for("level_editor_delete_objects"),
            Annotations::DESTRUCTIVE
        );
        assert_eq!(
            annotations_for("level_editor_save_scene"),
            Annotations::DESTRUCTIVE
        );
        assert_eq!(
            annotations_for("level_editor_spawn_object"),
            Annotations::WRITES
        );
        assert_eq!(
            annotations_for("level_editor_set_transform"),
            Annotations::WRITES
        );
    }
}

#[cfg(test)]
mod level_tool_tests;
