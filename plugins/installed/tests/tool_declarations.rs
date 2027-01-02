//! Every tool the editor offers over MCP and in the chat panel: the
//! registrations (`McpToolRegistration`) and the tools of the AI tool bridge,
//! with every plugin linked. Each has a name of its own, a description for
//! itself and for each argument, a schema that is an object, and a declared
//! effect. The chat panel's questions do not depend on a tool's name.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use agent_chat_tools::policy::{ToolRisk, is_read_only, risk_for};
use plugin_editor_api::AiToolDefinition;
use pulsar_mcp::{Annotations, McpToolRegistration, ToolInfo, ToolProvider, ToolResult};
use serde_json::Value;
use tool_registry::ToolRegistry;

// The engine's crates that submit tools: linked so that their tools are read.
use project_session as _;
use ui_build as _;
use ui_core as _;
use ui_file_manager as _;
use ui_flamegraph as _;
use ui_log_viewer as _;
use ui_mcp::annotations_of;

use installed_plugins as _;

/// The tools of the AI tool bridge, from the editor providers: the level
/// editor's (`ui_core` registers it, with every plugin's namespaces) and every
/// plugin's.
fn bridge_tools() -> Vec<AiToolDefinition> {
    pulsar_plugins::registered::<plugin_manager::PluginEditorProvider>()
        .flat_map(|registration| (registration.create)().ai_tools())
        .collect()
}

fn registrations() -> Vec<&'static McpToolRegistration> {
    pulsar_plugins::registered::<McpToolRegistration>().collect()
}

/// What is wrong with a tool's description and schema.
fn faults(name: &str, description: &str, schema: &Value) -> Vec<String> {
    let mut faults = Vec::new();
    if description.trim().is_empty() {
        faults.push(format!("{name}: no description"));
    }
    if schema["type"] != "object" {
        faults.push(format!("{name}: the schema is not an object"));
    }
    for (argument, property) in schema["properties"].as_object().into_iter().flatten() {
        let described = property["description"]
            .as_str()
            .is_some_and(|text| !text.trim().is_empty());
        if !described {
            faults.push(format!("{name}: no description for `{argument}`"));
        }
    }
    faults
}

#[test]
fn every_tool_is_named_described_and_declares_its_effect() {
    let bridge = bridge_tools();
    let registered = registrations();
    // A source that stops being linked would leave its tools unchecked.
    for prefix in [
        "level_editor_",
        "blueprint_",
        "material_graph_",
        "code_editor_",
        "npc_",
    ] {
        assert!(
            bridge.iter().any(|tool| tool.name.starts_with(prefix)),
            "no bridge tool {prefix}*"
        );
    }
    for name in [
        "build_start",
        "editor_open_file",
        "asset_import_source",
        "logs_query",
        "profile_start",
        "session_status",
        "plugins_list",
        "viewport_screenshot",
        "sequencer_list",
        "widget_inspect",
        "mesh_asset",
        "clade_rebuild",
    ] {
        assert!(
            registered.iter().any(|tool| tool.name == name),
            "no registered tool {name}"
        );
    }

    let mut wrong = Vec::new();
    let mut names = BTreeSet::new();
    for tool in &bridge {
        if !names.insert(tool.name.as_str()) {
            wrong.push(format!("{}: a second tool of this name", tool.name));
        }
        if tool.effect.is_none() {
            wrong.push(format!("{}: declares no effect", tool.name));
        }
        // The bridge completes a schema without a type, as `ui_mcp` does.
        let mut schema = tool.parameters_json_schema.clone();
        if schema.get("type").is_none() && schema.is_object() {
            schema["type"] = "object".into();
        }
        wrong.extend(faults(&tool.name, &tool.description, &schema));
    }
    // A registration cannot be without annotations, so it declares its effect.
    for tool in &registered {
        if !names.insert(tool.name) {
            wrong.push(format!("{}: a second tool of this name", tool.name));
        }
        match serde_json::from_str::<Value>(tool.input_schema) {
            Ok(schema) => wrong.extend(faults(tool.name, tool.description, &schema)),
            Err(error) => wrong.push(format!("{}: the schema is not JSON: {error}", tool.name)),
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The bridge's tools with labels, as the chat panel's catalogue has them.
struct Labelled(Vec<(AiToolDefinition, Annotations)>);

impl ToolProvider for Labelled {
    fn name(&self) -> &str {
        "tool-declarations"
    }
    fn list(&self) -> Vec<ToolInfo> {
        self.0
            .iter()
            .map(|(tool, annotations)| ToolInfo {
                name: tool.name.clone(),
                title: tool.name.clone(),
                description: tool.description.clone(),
                input_schema: tool.parameters_json_schema.clone(),
                annotations: *annotations,
                source: "plugin".to_owned(),
            })
            .collect()
    }
    fn call(&self, _tool: &str, _arguments: &str) -> Option<ToolResult> {
        None
    }
}

/// For each tool: whether it asks, and whether Plan mode offers it.
fn chat_decisions(
    tools: &[AiToolDefinition],
    label: impl Fn(&AiToolDefinition) -> Annotations,
) -> BTreeMap<String, (ToolRisk, bool)> {
    let labelled = tools.iter().map(|tool| (tool.clone(), label(tool)));
    pulsar_mcp::catalog::add_provider(Arc::new(Labelled(labelled.collect())));
    agent_chat_tools::refresh_catalog_tools(&mut ToolRegistry::new());
    let decisions = tools
        .iter()
        .map(|tool| {
            let name = tool.name.clone();
            let decision = (risk_for(&name), is_read_only(&name));
            (name, decision)
        })
        .collect();
    pulsar_mcp::catalog::remove_provider("tool-declarations");
    decisions
}

/// A tool that the chat panel's table does not list runs without asking only
/// if it declares that it reads. These do; a tool is added here only after a
/// look at what it does.
#[test]
fn a_declaration_takes_no_question_from_the_chat() {
    let tools = bridge_tools();
    let asking = chat_decisions(&tools, |_| Annotations::DESTRUCTIVE);
    let declared = chat_decisions(&tools, annotations_of);
    let unasked: Vec<&str> = declared
        .iter()
        .filter(|(name, decision)| asking[*name] != **decision)
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(
        unasked,
        [
            "behavior_read",
            "behavior_task_read",
            "blueprint_debug_state",
            "blueprint_find_uses",
            "blueprint_inspect",
            "level_editor_get_geometry",
            "level_editor_list_geometry",
            "material_graph_compile",
            "npc_list",
        ]
    );
}
