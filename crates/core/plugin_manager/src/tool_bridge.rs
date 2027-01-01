/// Bridge between plugin system and AI tool system.
///
/// The PluginToolBridge manages tool discovery and execution across all loaded plugins.
/// It provides a unified interface for the AI agent system to:
/// - Query which tools are available
/// - Get documentation for tools
/// - Execute tools with parameters
use crate::builtin::BuiltinEditorProvider;
use plugin_editor_api::*;
use std::collections::hash_map::Entry;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;
use tracing::debug;

type ToolExecFn =
    Arc<dyn Fn(&Path, serde_json::Value) -> Result<serde_json::Value, PluginError> + Send + Sync>;

/// Represents a tool available from a specific plugin
#[derive(Clone)]
pub struct AvailableTool {
    /// The tool definition
    pub definition: AiToolDefinition,

    /// The plugin ID that provides this tool
    pub plugin_id: PluginId,

    /// File types this tool applies to (empty = applies to all)
    pub file_types: Vec<String>,

    /// Optional direct execution closure captured at bridge build time.
    pub execute: Option<ToolExecFn>,
}

/// Say that `left_out`'s tool `name` cannot be used, because `kept` offers one
/// of that name. Once for each case: a bridge is built again for every request.
fn warn_taken(name: &str, kept: &PluginId, left_out: &PluginId) {
    static SAID: Mutex<BTreeSet<(String, String, String)>> = Mutex::new(BTreeSet::new());
    let case = (name.to_owned(), kept.to_string(), left_out.to_string());
    if SAID
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(case)
    {
        tracing::warn!(
            "Two editor tools are named `{name}`: the one of {kept} is used and the one of \
             {left_out} is left out. Give one of them another name."
        );
    }
}

/// The path a host passes to a tool when its caller named no file. It is inside
/// `project`, so that the bridge's file system check allows it, and no file is
/// made there: a tool that takes a path can tell it from a file that was named.
/// It is a full path also when the editor was given a relative one for
/// `project`, so nobody reads it as a path in the project. The path of a cloud
/// project is full as it is.
pub fn no_file_named(project: &Path) -> PathBuf {
    let path = project.join(".pulsar").join("mcp-call");
    if engine_fs::virtual_fs::is_cloud_path(project) {
        return path;
    }
    std::path::absolute(&path).unwrap_or(path)
}

/// Bridges between plugin system and AI tool system
pub struct PluginToolBridge {
    /// Cached tools from all plugins, by name. A name belongs to the first
    /// provider that offers it ([`Self::add`]).
    tools: HashMap<String, AvailableTool>,

    /// Optional filesystem access context for sandboxing AI tool execution.
    /// When set, every file access through the bridge is checked against this context.
    /// Note: This only applies to tools executed through the bridge API — native code
    /// plugins can still bypass this check by calling std::fs directly.
    fs_context: Option<FsContext>,
}

impl PluginToolBridge {
    /// Create a new, empty tool bridge
    pub fn new() -> Self {
        Self {
            tools: HashMap::new(),
            fs_context: None,
        }
    }

    /// Set the filesystem access context for sandboxing tool execution.
    pub fn set_fs_context(&mut self, context: FsContext) {
        self.fs_context = Some(context);
    }

    /// Get the current filesystem context, if any.
    pub fn fs_context(&self) -> Option<&FsContext> {
        self.fs_context.as_ref()
    }

    /// Offer `tool` under its name. The first provider of a name keeps it: a
    /// later one is left out, with a warning, so it never takes the place of
    /// a tool that is in use. `false` when it was left out.
    fn add(&mut self, tool: AvailableTool) -> bool {
        match self.tools.entry(tool.definition.name.clone()) {
            Entry::Vacant(free) => {
                free.insert(tool);
                true
            }
            Entry::Occupied(taken) => {
                warn_taken(taken.key(), &taken.get().plugin_id, &tool.plugin_id);
                false
            }
        }
    }

    /// Discover all tools from a specific plugin
    pub fn discover_plugin_tools(
        &mut self,
        plugin_id: PluginId,
        plugin: &'static dyn EditorPluginFull,
    ) {
        debug!(plugin_id = %plugin_id, "discover_plugin_tools start");
        let tool_defs = plugin.ai_tools();

        for tool_def in tool_defs {
            let tool_name_for_exec = tool_def.name.clone();
            let exec: ToolExecFn = Arc::new(move |file_path, tool_args| {
                plugin.execute_ai_tool(file_path, &tool_name_for_exec, tool_args)
            });

            let available_tool = AvailableTool {
                definition: tool_def,
                plugin_id: plugin_id.clone(),
                file_types: Vec::new(),
                execute: Some(exec),
            };

            self.add(available_tool);
        }
        debug!(plugin_id = %plugin_id, tool_count = self.tools.len(), "discover_plugin_tools end");
    }

    /// Discover tools from a built-in provider.
    pub fn discover_builtin_tools(
        &mut self,
        plugin_id: PluginId,
        provider: Arc<dyn BuiltinEditorProvider>,
    ) {
        debug!(plugin_id = %plugin_id, "discover_builtin_tools start");
        let tool_defs = provider.ai_tools();

        for tool_def in tool_defs {
            let tool_name_for_exec = tool_def.name.clone();
            let provider_for_exec = provider.clone();
            let exec: ToolExecFn = Arc::new(move |file_path, tool_args| {
                provider_for_exec.execute_ai_tool(file_path, &tool_name_for_exec, tool_args)
            });

            let available_tool = AvailableTool {
                definition: tool_def,
                plugin_id: plugin_id.clone(),
                file_types: Vec::new(),
                execute: Some(exec),
            };

            self.add(available_tool);
        }
        debug!(plugin_id = %plugin_id, tool_count = self.tools.len(), "discover_builtin_tools end");
    }

    /// Discover tools from a built-in provider for a specific file.
    pub fn discover_builtin_tools_for_file(
        &mut self,
        plugin_id: PluginId,
        provider: Arc<dyn BuiltinEditorProvider>,
        file_path: &Path,
    ) {
        debug!(plugin_id = %plugin_id, file = %file_path.display(), "discover_builtin_tools_for_file start");
        let capabilities = provider.capabilities_for_file(file_path);
        if capabilities.is_empty() {
            debug!(plugin_id = %plugin_id, file = %file_path.display(), "discover_builtin_tools_for_file skipped: no capabilities");
            return;
        }

        let tool_defs = provider.ai_tools();
        for tool_def in tool_defs {
            if capabilities.contains(&tool_def.name) {
                let tool_name_for_exec = tool_def.name.clone();
                let provider_for_exec = provider.clone();
                let exec: ToolExecFn = Arc::new(move |file_path, tool_args| {
                    provider_for_exec.execute_ai_tool(file_path, &tool_name_for_exec, tool_args)
                });

                self.add(AvailableTool {
                    definition: tool_def,
                    plugin_id: plugin_id.clone(),
                    file_types: vec![],
                    execute: Some(exec),
                });
            }
        }
        debug!(plugin_id = %plugin_id, file = %file_path.display(), tool_count = self.tools.len(), "discover_builtin_tools_for_file end");
    }

    /// Discover tools from a plugin for a specific file type
    pub fn discover_plugin_tools_for_file(
        &mut self,
        plugin_id: PluginId,
        plugin: &'static dyn EditorPluginFull,
        file_path: &Path,
    ) {
        // Get tools available for this file from the plugin
        debug!(plugin_id = %plugin_id, file = %file_path.display(), "discover_plugin_tools_for_file start");
        let capabilities = plugin.capabilities_for_file(file_path);

        if !capabilities.is_empty() {
            let tool_defs = plugin.ai_tools();

            for tool_def in tool_defs {
                if capabilities.contains(&tool_def.name) {
                    let tool_name_for_exec = tool_def.name.clone();
                    let exec: ToolExecFn = Arc::new(move |file_path, tool_args| {
                        plugin.execute_ai_tool(file_path, &tool_name_for_exec, tool_args)
                    });

                    self.add(AvailableTool {
                        definition: tool_def,
                        plugin_id: plugin_id.clone(),
                        file_types: vec![],
                        execute: Some(exec),
                    });
                }
            }
        }
        debug!(plugin_id = %plugin_id, file = %file_path.display(), tool_count = self.tools.len(), "discover_plugin_tools_for_file end");
    }

    /// Get all available tools
    pub fn all_tools(&self) -> Vec<AvailableTool> {
        self.tools.values().cloned().collect()
    }

    /// Get tools for a specific file
    pub fn tools_for_file(&self, file_path: &Path) -> Vec<AvailableTool> {
        self.tools
            .values()
            .filter(|tool| {
                // If no file types specified, tool applies to all files
                if tool.file_types.is_empty() {
                    return true;
                }

                // Check if file extension matches
                if let Some(ext) = file_path.extension() {
                    if let Some(ext_str) = ext.to_str() {
                        return tool.file_types.contains(&ext_str.to_string());
                    }
                }

                false
            })
            .cloned()
            .collect()
    }

    /// Get a specific tool by name
    pub fn tool(&self, tool_name: &str) -> Option<&AvailableTool> {
        self.tools.get(tool_name)
    }

    /// Get all tool names
    pub fn tool_names(&self) -> Vec<String> {
        self.tools.keys().cloned().collect()
    }

    /// Get the plugin ID for a specific tool
    pub fn plugin_for_tool(&self, tool_name: &str) -> Option<PluginId> {
        self.tools.get(tool_name).map(|tool| tool.plugin_id.clone())
    }

    /// Execute a tool (requires having a reference to the plugin)
    ///
    /// This method is low-level. In practice, call through PluginManager which
    /// has access to the actual plugin instances.
    pub fn execute_tool_with_plugin(
        &self,
        tool_name: &str,
        tool_args: serde_json::Value,
        plugin: &dyn EditorPluginFull,
        file_path: &Path,
    ) -> Result<serde_json::Value, PluginError> {
        plugin.execute_ai_tool(file_path, tool_name, tool_args)
    }

    /// Execute using the closure captured during discovery, if available.
    /// If an FsContext is set, the file path is checked for access permissions first,
    /// and the tool gets the path that was checked.
    pub fn execute_tool_direct(
        &self,
        tool_name: &str,
        file_path: &Path,
        tool_args: serde_json::Value,
    ) -> Option<Result<serde_json::Value, PluginError>> {
        let tool = self.tools.get(tool_name)?;
        let exec = tool.execute.as_ref()?;

        // Check filesystem access permissions if FsContext is set.
        let checked = match &self.fs_context {
            Some(ctx) => match ctx.checked(file_path) {
                Ok(checked) => checked,
                Err(why) => return Some(Err(PluginError::AccessDenied(why))),
            },
            None => file_path.to_path_buf(),
        };
        let file_path = checked.as_path();

        let started_at = Instant::now();
        debug!(tool = tool_name, plugin_id = %tool.plugin_id, file = %file_path.display(), "bridge direct execute start");
        let result = exec(file_path, tool_args);
        debug!(tool = tool_name, plugin_id = %tool.plugin_id, file = %file_path.display(), elapsed_ms = started_at.elapsed().as_millis() as u64, success = result.is_ok(), "bridge direct execute end");
        Some(result)
    }

    /// Clear all cached tools
    pub fn clear(&mut self) {
        self.tools.clear();
    }

    /// Refresh tools from a plugin
    pub fn refresh_plugin(&mut self, plugin_id: &PluginId, plugin: &'static dyn EditorPluginFull) {
        // Remove old tools from this plugin
        self.tools.retain(|_, tool| tool.plugin_id != *plugin_id);

        // Rediscover tools
        self.discover_plugin_tools(plugin_id.clone(), plugin);
    }
}

impl Default for PluginToolBridge {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(name: &str, plugin: &str) -> AvailableTool {
        AvailableTool {
            definition: AiToolDefinition::new(
                name,
                "A test tool",
                serde_json::json!({"type": "object", "properties": {}}),
            ),
            plugin_id: PluginId::new(plugin),
            file_types: vec![],
            execute: None,
        }
    }

    #[test]
    fn a_call_without_a_file_has_a_full_path_in_a_relative_project() {
        let relative = no_file_named(Path::new("demo"));
        assert!(relative.is_absolute());
        let full = std::env::current_dir().unwrap().join("demo");
        assert_eq!(relative, no_file_named(&full));
    }

    #[test]
    fn a_call_without_a_file_stays_in_a_cloud_project() {
        let project = Path::new("cloud+pulsar://host/workspace/environment");
        assert!(no_file_named(project).starts_with(project));
    }

    #[test]
    fn test_tool_storage() {
        let mut bridge = PluginToolBridge::new();
        assert!(bridge.add(tool("test_tool", "com.example.test")));

        assert_eq!(bridge.tool_names().len(), 1);
        assert!(bridge.tool("test_tool").is_some());
    }

    #[test]
    fn the_first_provider_of_a_name_keeps_it() {
        let mut bridge = PluginToolBridge::new();
        assert!(bridge.add(tool("paint", "com.example.first")));
        assert!(!bridge.add(tool("paint", "com.example.second")));
        assert!(bridge.add(tool("erase", "com.example.second")));

        assert_eq!(bridge.all_tools().len(), 2);
        // The plugin named for a tool is the one whose tool runs.
        for (name, plugin) in [
            ("paint", "com.example.first"),
            ("erase", "com.example.second"),
        ] {
            assert_eq!(bridge.plugin_for_tool(name), Some(PluginId::new(plugin)));
        }
    }
}
