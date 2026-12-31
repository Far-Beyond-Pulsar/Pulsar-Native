//! The chat's tool registry: workspace file tools, editor and plugin tools, subagents and the task list.

#![cfg_attr(test, expect(clippy::disallowed_methods))]

/// Listing the registered file types and creating a file of one: what the chat's
/// tools and the editor's MCP tools of the same names both run.
pub mod file_types;

/// The workspace file tools (`cd`, `list_files`, `tree`, ...): the chat's view of
/// the project through `engine_fs::virtual_fs`.
pub mod fs_tools;

/// The chat agent's git tools (`git_status`, `git_diff`, `git_log`, `git_commit`,
/// `git_restore`): structured `git2` operations over the workspace repository — the
/// agent's checkpoint backbone, with no shell access.
pub mod git_tools;

/// The engine's MCP tool catalog (`pulsar_mcp::catalog`) wrapped as chat tools,
/// refreshed per request so plugins loaded after the panel was built are callable.
pub mod mcp_bridge;

/// The chat agent's package tools (`packages_list`, `packages_search`, `packages_plan`,
/// `packages_apply`) over `package_manager`.
pub mod package_tools;

/// Tool risk policy and per-tool approval rules (`.pulsar/agent_permissions.json`).
pub mod policy;

mod chat_files;
mod plugin_tools;
mod subagent_tools;
mod subagents;
mod task_manifest;
mod tool_context;
mod workspace_paths;

pub use chat_files::ChatFiles;
pub use git_tools::commit_preview as git_commit_preview;
pub use mcp_bridge::refresh_catalog_tools;
pub use package_tools::apply_preview as packages_apply_preview;
pub use plugin_tools::*;
pub use policy::{
    add_allow_rule, always_asks, decide_for, effective_tool, is_read_only, risk_for,
    PermissionRules, PolicyDecision, ToolRisk,
};
pub use subagent_tools::*;
pub use subagents::*;
pub use task_manifest::*;
pub use tool_context::*;

pub use tool_registry::{ChatTool, PluginToolRegistry, ToolContext, ToolRegistry};

pub fn build_default_registry() -> ToolRegistry {
    let mut registry = ToolRegistry::new();
    crate::fs_tools::register_tools(&mut registry);
    crate::git_tools::register_tools(&mut registry);
    crate::package_tools::register_tools(&mut registry);
    chat_files::register(&mut registry);
    register_pulsar_tools(&mut registry);
    tool_registry_builtin::register_builtins(&mut registry);
    registry
}

pub fn register_pulsar_tools(registry: &mut ToolRegistry) {
    registry.merge_plugin(&PluginToolRegistry::from_namespace(module_path!()));
}
