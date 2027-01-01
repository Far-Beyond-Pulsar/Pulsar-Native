//! The level editor's tools: what each declares, and that the chat panel decides
//! about them as it did when their effects were guessed.

use std::sync::Arc;

use agent_chat_tools::policy::{ToolRisk, is_read_only, risk_for};
use plugin_editor_api::{AiToolDefinition, ToolEffect};
use pulsar_mcp::{ToolInfo, ToolProvider, ToolResult};
use tool_registry::ToolRegistry;
use ui_level_editor::ai_tools::ai_tools;

use super::annotations_of;

const READ: &[&str] = &[
    "level_editor_describe_component_class",
    "level_editor_get_camera",
    "level_editor_get_class_instance",
    "level_editor_get_components",
    "level_editor_get_hierarchy",
    "level_editor_get_object",
    "level_editor_list_classes",
    "level_editor_list_component_classes",
    "level_editor_list_objects",
    "level_editor_query_scene",
];
/// Delete or overwrite work, or stop a run. Undo and redo can take
/// objects out of the level.
const DESTROY: &[&str] = &[
    "level_editor_delete_objects",
    "level_editor_play_control",
    "level_editor_redo",
    "level_editor_remove_component",
    "level_editor_save_scene",
    "level_editor_undo",
];
const UNDECLARED: &[&str] = &["level_editor_collab_status"];

#[test]
fn every_level_tool_declares_what_it_does() {
    // No plugin is linked into this test program: these are the editor's own.
    let tools = ai_tools();
    assert_eq!(tools.len(), 42, "a tool was added or removed");
    for name in READ.iter().chain(DESTROY).chain(UNDECLARED) {
        assert!(
            tools.iter().any(|tool| tool.name == *name),
            "no tool {name}"
        );
    }
    for tool in &tools {
        let name = tool.name.as_str();
        let expected = if UNDECLARED.contains(&name) {
            None
        } else if READ.contains(&name) {
            Some(ToolEffect::ReadOnly)
        } else if DESTROY.contains(&name) {
            Some(ToolEffect::Destructive)
        } else {
            Some(ToolEffect::Writes)
        };
        assert_eq!(tool.effect, expected, "{name}");
    }
}

/// The tools with their MCP labels, as the chat panel's catalogue has them.
struct Labelled(Vec<AiToolDefinition>);

impl ToolProvider for Labelled {
    fn name(&self) -> &str {
        "level-tool-effects"
    }
    fn list(&self) -> Vec<ToolInfo> {
        self.0
            .iter()
            .map(|tool| ToolInfo {
                name: tool.name.clone(),
                title: tool.name.clone(),
                description: tool.description.clone(),
                input_schema: tool.parameters_json_schema.clone(),
                annotations: annotations_of(tool),
                source: "level-editor".to_owned(),
            })
            .collect()
    }
    fn call(&self, _tool: &str, _arguments: &str) -> Option<ToolResult> {
        None
    }
}

/// For each tool: whether it asks, and whether Plan mode offers it.
fn chat_decisions(tools: Vec<AiToolDefinition>) -> Vec<(String, ToolRisk, bool)> {
    let names: Vec<String> = tools.iter().map(|tool| tool.name.clone()).collect();
    pulsar_mcp::catalog::add_provider(Arc::new(Labelled(tools)));
    agent_chat_tools::refresh_catalog_tools(&mut ToolRegistry::new());
    names
        .into_iter()
        .map(|name| {
            let (risk, read_only) = (risk_for(&name), is_read_only(&name));
            (name, risk, read_only)
        })
        .collect()
}

/// The chat panel's own table decides first, so this can only fail for a tool
/// the table does not list, which is where a declared effect changes anything.
#[test]
fn the_chat_decides_about_the_level_tools_as_before() {
    let declared = ai_tools();
    let mut undeclared = declared.clone();
    for tool in &mut undeclared {
        tool.effect = None;
    }
    let before = chat_decisions(undeclared);
    let after = chat_decisions(declared);
    assert_eq!(before, after);
    // An undoable edit runs without asking, and Plan mode withholds it.
    let edit = (
        "level_editor_spawn_object".to_owned(),
        ToolRisk::ReadOnly,
        false,
    );
    assert!(after.contains(&edit), "{after:?}");
}
