//! Plugin AI tools: building tool bridges and running a plugin's tool.
//!
//! Entry points: [`PluginManager::build_tool_bridge`],
//! [`PluginManager::build_tool_bridge_for_file`],
//! [`PluginManager::get_plugin_ai_tools`] and
//! [`PluginManager::execute_plugin_ai_tool`]. The bridge type itself lives in
//! `tool_bridge.rs`.

use crate::{LoadedPlugin, PluginManager, PluginManagerError, PluginToolBridge};
use plugin_editor_api::*;
use std::path::{Path, PathBuf};

impl PluginManager {
    /// The loaded plugins by id. The first provider of a tool name keeps it, so
    /// the order must not change from one bridge to the next.
    fn plugins_in_order(&self) -> Vec<(&PluginId, &LoadedPlugin)> {
        let mut plugins: Vec<_> = self.plugins.iter().collect();
        plugins.sort_unstable_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
        plugins
    }

    /// Keep the bridge's calls inside the project. `project_root` is only set
    /// once an editor opens for a file, so before that the open project counts.
    fn keep_in_project(&self, bridge: &mut PluginToolBridge) {
        let open = || engine_state::get_project_path().map(PathBuf::from);
        if let Some(root) = self.project_root.clone().or_else(open) {
            bridge.set_fs_context(FsContext::unrestricted(root));
        }
    }

    /// Build a snapshot bridge containing AI tools exposed by all loaded plugins.
    /// The editor's own come first: no plugin's tool takes the name of one.
    pub fn build_tool_bridge(&self) -> PluginToolBridge {
        tracing::debug!(
            plugin_count = self.plugins.len(),
            builtin_count = self.builtin_registry.providers().len(),
            "build_tool_bridge start"
        );
        let mut bridge = PluginToolBridge::new();
        for provider in self.builtin_registry.providers() {
            bridge.discover_builtin_tools(PluginId::new(provider.provider_id()), provider.clone());
        }

        for (plugin_id, loaded_plugin) in self.plugins_in_order() {
            bridge.discover_plugin_tools(plugin_id.clone(), loaded_plugin.plugin);
        }

        self.keep_in_project(&mut bridge);

        tracing::debug!(
            tool_count = bridge.tool_names().len(),
            "build_tool_bridge end"
        );
        bridge
    }

    /// Build a snapshot bridge containing AI tools applicable to a specific file.
    pub fn build_tool_bridge_for_file(&self, file_path: &Path) -> PluginToolBridge {
        tracing::debug!(file = %file_path.display(), plugin_count = self.plugins.len(), builtin_count = self.builtin_registry.providers().len(), "build_tool_bridge_for_file start");
        let mut bridge = PluginToolBridge::new();
        for provider in self.builtin_registry.providers() {
            bridge.discover_builtin_tools_for_file(
                PluginId::new(provider.provider_id()),
                provider.clone(),
                file_path,
            );
        }

        for (plugin_id, loaded_plugin) in self.plugins_in_order() {
            bridge.discover_plugin_tools_for_file(
                plugin_id.clone(),
                loaded_plugin.plugin,
                file_path,
            );
        }

        self.keep_in_project(&mut bridge);

        tracing::debug!(file = %file_path.display(), tool_count = bridge.tool_names().len(), "build_tool_bridge_for_file end");
        bridge
    }

    /// Get AI tools exposed by a specific plugin or built-in provider.
    pub fn get_plugin_ai_tools(
        &self,
        plugin_id: &PluginId,
    ) -> Result<Vec<AiToolDefinition>, PluginManagerError> {
        if let Some(loaded_plugin) = self.plugins.get(plugin_id) {
            return Ok(loaded_plugin.plugin.ai_tools());
        }

        if let Some(provider) = self.builtin_registry.provider_by_id(plugin_id.as_str()) {
            return Ok(provider.ai_tools());
        }

        Err(PluginManagerError::PluginNotFound {
            plugin_id: plugin_id.clone(),
        })
    }

    /// Execute an AI tool against a specific plugin or built-in provider.
    pub fn execute_plugin_ai_tool(
        &self,
        plugin_id: &PluginId,
        file_path: &Path,
        tool_name: &str,
        tool_args: JsonValue,
    ) -> Result<JsonValue, PluginManagerError> {
        if let Some(loaded_plugin) = self.plugins.get(plugin_id) {
            return loaded_plugin
                .plugin
                .execute_ai_tool(file_path, tool_name, tool_args)
                .map_err(|error| PluginManagerError::PluginError {
                    plugin_id: plugin_id.clone(),
                    error,
                });
        }

        if let Some(provider) = self.builtin_registry.provider_by_id(plugin_id.as_str()) {
            return provider
                .execute_ai_tool(file_path, tool_name, tool_args)
                .map_err(|error| PluginManagerError::PluginError {
                    plugin_id: plugin_id.clone(),
                    error,
                });
        }

        Err(PluginManagerError::PluginNotFound {
            plugin_id: plugin_id.clone(),
        })
    }
}
