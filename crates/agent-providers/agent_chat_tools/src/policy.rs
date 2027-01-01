//! Tool risk policy and per-tool approval rules for the agent chat.
//!
//! The chat agent has no general filesystem or shell access: every capability
//! is a tool call, and file mutations end in an inline review (see
//! `docs/public/docs/engine-dev/editor/code-editor-ai.md`). This module decides which of those calls may
//! run on their own and which must wait for the user's approval.
//!
//! The model, agreed with the project owner:
//! - Two risk classes: [`ToolRisk::ReadOnly`] runs automatically;
//!   [`ToolRisk::Mutating`] asks unless an allow rule says otherwise.
//! - Tools with no declared classification are treated as Mutating (ask).
//! - Approval rules are remembered per tool name in
//!   `.pulsar/agent_permissions.json` (`{ "allow": [...], "deny": [...] }`).
//! - Router tools (`call_plugin_tool`, `execute_plugin_tool`) are classified by
//!   the plugin tool they route to, so approving one review-gated edit does not
//!   blanket-approve every plugin capability.
//! - "Runs without approval" is not "changes nothing". Plan mode and subagents
//!   use [`is_read_only`], a separate positive mark, never [`ToolRisk`].
//! - A few tools ([`always_asks`]) ask every time; no allow rule covers them.
//!
//! Classification principles (every entry in [`curated_risk`] follows one):
//! 1. Pure reads, queries and engine bookkeeping are ReadOnly.
//! 2. Mutations with a built-in user decision point before they take effect —
//!    code editor proposals land in Mockaco's inline review — are ReadOnly at
//!    the tool level: asking twice would be friction without safety.
//! 3. Session-scoped scene edits that undo/redo covers and that nothing
//!    persists until an explicit save are ReadOnly; the tools that persist,
//!    delete, or start disruptive modes (play control) ask. Graph editors get
//!    no such guarantee here, so their mutations ask.
//! 4. Writing to the repository asks. `git_commit` asks every time (without
//!    `paths` it takes the user's half-finished work along), and so does
//!    anything that rewrites working-tree state (`git_restore` asks unless
//!    the user allowed it).
//! 5. Everything else — unknown names, plugin-routed tools without a
//!    resolvable target — is Mutating.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

/// Whether a tool call may run on its own or must ask the user first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolRisk {
    /// Runs without approval: reads, queries, bookkeeping, navigation, and
    /// mutations that already have a user decision point (inline review) or are
    /// fully session-scoped and undoable.
    ReadOnly,
    /// Asks the user before running unless an allow rule covers it.
    Mutating,
}

impl ToolRisk {
    pub fn label(self) -> &'static str {
        match self {
            ToolRisk::ReadOnly => "read-only",
            ToolRisk::Mutating => "mutating",
        }
    }
}

/// The curated tools that change nothing: no file, repository, scene, asset or
/// editor setting. This is the positive mark [`is_read_only`] looks for, so a
/// tool left out here is withheld from Plan mode and subagents. Running without
/// approval (`curated_risk`) does not put a tool on this list.
const CHANGES_NOTHING: &[&str] = &[
    // Chat bookkeeping, project views, navigation, web and git reads.
    "cd",
    "list_files",
    "list_chat_files",
    "read_chat_file",
    "show_chat_image",
    "tree",
    "task_list_read",
    "task_list_update",
    "spawn_subagent",
    "query_running_subagents",
    "get_subagent_result",
    "open_file_in_default_editor",
    "query_open_editors",
    "activate_open_editor",
    "query_available_file_types",
    "query_file_editors",
    "query_plugin_tools",
    "query_tools_for_plugin",
    "web_search",
    "fetch_url",
    "git_status",
    "git_diff",
    "git_log",
    // `packages_plan` and `packages_search` download into the user's cache, so
    // they are not here.
    "packages_list",
    // Code editor reads. Proposals are edits, review or not.
    "code_editor_list_open_files",
    "code_editor_read",
    "code_editor_get_selection",
    "code_editor_get_diagnostics",
    "code_editor_go_to",
    // Level editor queries.
    "level_editor_query_scene",
    "level_editor_list_objects",
    "level_editor_get_object",
    "level_editor_get_hierarchy",
    "level_editor_get_camera",
    "level_editor_find_surface",
    "level_editor_list_component_classes",
    "level_editor_describe_component_class",
    "level_editor_get_components",
    "level_editor_list_classes",
    "level_editor_get_class_instance",
    "level_editor_list_splines",
    // Graph queries.
    "blueprint_query_graph",
    "blueprint_search_node_definitions",
    "blueprint_list_nodes",
    "blueprint_get_node",
    "blueprint_list_comments",
    "blueprint_nodes_in_comment",
    "blueprint_list_connections",
    "blueprint_get_subgraph",
    "material_graph_query_graph",
    "material_graph_search_node_definitions",
    "material_graph_list_nodes",
    "material_graph_get_node",
    "material_graph_list_comments",
    "material_graph_nodes_in_comment",
    "material_graph_list_connections",
    "material_graph_get_subgraph",
];

/// Whether `name` is positively marked as changing nothing: a curated name on
/// [`CHANGES_NOTHING`], or an engine catalog tool annotated `read_only`.
/// Everything else is not, including routers, unmarked names and every plugin
/// tool from the catalog, whatever its annotation says.
pub fn is_read_only(name: &str) -> bool {
    if curated_risk(name).is_some() {
        CHANGES_NOTHING.contains(&name)
    } else {
        crate::mcp_bridge::catalog_is_read_only(name)
    }
}

/// Tools that ask on every call, in every mode. No allow rule, old or new,
/// covers them; a deny rule still refuses them.
pub fn always_asks(name: &str) -> bool {
    // A package change brings in (or takes out) what someone else wrote; an
    // approval covers the changes on that one card.
    matches!(name, "git_commit" | "packages_apply")
}

/// The curated classification of every tool the engine registers itself.
/// Names not listed here are Mutating (ask) — see [`risk_for`]. Router tools
/// (`call_plugin_tool`, `execute_plugin_tool`) are deliberately absent: their
/// risk is resolved through [`effective_tool`] before this table is consulted.
fn curated_risk(name: &str) -> Option<ToolRisk> {
    let read_only = |names: &[&str]| names.contains(&name).then_some(ToolRisk::ReadOnly);

    // Principle 1 — filesystem views, bookkeeping, queries, navigation, web reads.
    if read_only(&[
        "cd",
        "list_files",
        "list_chat_files",
        "read_chat_file",
        "show_chat_image",
        "tree",
        "task_list_read",
        "task_list_update",
        "spawn_subagent",
        "query_running_subagents",
        "get_subagent_result",
        "open_file_in_default_editor",
        "query_open_editors",
        "activate_open_editor",
        "query_available_file_types",
        "query_file_editors",
        "query_plugin_tools",
        "query_tools_for_plugin",
        "web_search",
        "fetch_url",
        // Git reads (`git_tools`): plain queries over the workspace repository.
        "git_status",
        "git_diff",
        "git_log",
        // Package reads (`package_tools`): a plan and a search write only the
        // user's cache.
        "packages_list",
        "packages_plan",
        "packages_search",
    ])
    .is_some()
    {
        return Some(ToolRisk::ReadOnly);
    }

    // Principle 2 — code editor: reads, and proposals whose inline review is
    // the approval (nothing is written until the user accepts a hunk).
    if read_only(&[
        "code_editor_list_open_files",
        "code_editor_read",
        "code_editor_get_selection",
        "code_editor_get_diagnostics",
        "code_editor_propose_edit",
        "code_editor_replace_file",
        "code_editor_go_to",
    ])
    .is_some()
    {
        return Some(ToolRisk::ReadOnly);
    }

    // Principle 3 — level editor: queries plus session-scoped, undoable edits.
    // Nothing persists until `level_editor_save_scene`, which asks (below).
    if read_only(&[
        "level_editor_query_scene",
        "level_editor_undo",
        "level_editor_redo",
        "level_editor_list_objects",
        "level_editor_get_object",
        "level_editor_get_hierarchy",
        "level_editor_spawn_object",
        "level_editor_spawn_objects",
        "level_editor_set_transform",
        "level_editor_move_objects",
        "level_editor_rename_object",
        "level_editor_set_object_flags",
        "level_editor_duplicate_object",
        "level_editor_select_object",
        "level_editor_reparent_object",
        "level_editor_reorder_object",
        "level_editor_set_camera",
        "level_editor_get_camera",
        "level_editor_find_surface",
        "level_editor_set_view_options",
        "level_editor_set_debug_view",
        "level_editor_set_keep_rendering",
        "level_editor_set_session_setting",
        "level_editor_list_component_classes",
        "level_editor_describe_component_class",
        "level_editor_get_components",
        "level_editor_add_component",
        "level_editor_set_component_properties",
        "level_editor_revert_component_property",
        "level_editor_set_component_enabled",
        "level_editor_duplicate_component",
        "level_editor_move_component",
        "level_editor_list_classes",
        "level_editor_place_class",
        "level_editor_get_class_instance",
        "level_editor_set_class_variable",
        "level_editor_revert_class_slot",
        "level_editor_move_class_override",
        "level_editor_list_splines",
        "level_editor_create_spline",
        "level_editor_edit_spline",
    ])
    .is_some()
    {
        return Some(ToolRisk::ReadOnly);
    }

    // Principle 3 — graph editors: queries are reads; their mutations ask (no
    // verified undo guarantee here, and graphs are authored assets).
    if read_only(&[
        "blueprint_query_graph",
        "blueprint_search_node_definitions",
        "blueprint_list_nodes",
        "blueprint_get_node",
        "blueprint_list_comments",
        "blueprint_nodes_in_comment",
        "blueprint_list_connections",
        "blueprint_get_subgraph",
        "material_graph_query_graph",
        "material_graph_search_node_definitions",
        "material_graph_list_nodes",
        "material_graph_get_node",
        "material_graph_list_comments",
        "material_graph_nodes_in_comment",
        "material_graph_list_connections",
        "material_graph_get_subgraph",
    ])
    .is_some()
    {
        return Some(ToolRisk::ReadOnly);
    }

    // Principle 3 exceptions — persisting, deleting, or disruptive: ask.
    // `cancel_subagent` destroys in-flight work with no undo and no user
    // decision point, so it asks too. `write_chat_file` persists to disk at
    // once (the chat's scratch folder, or the durable project AI memories),
    // which is outside every guarantee above. So is `create_file_of_type`: it
    // writes a new file or folder asset into the project at once, with no
    // undo and no review (it takes a free name, so it overwrites nothing).
    if [
        "cancel_subagent",
        "write_chat_file",
        "create_file_of_type",
        // Writes to the repository; also on `always_asks`.
        "git_commit",
        // Changes the project's packages; also on `always_asks`.
        "packages_apply",
        // `git_restore` overwrites working-tree content with an older revision and
        // deletes files added since — destructive by design, so it asks.
        "git_restore",
        "level_editor_save_scene",
        "level_editor_delete_objects",
        "level_editor_remove_component",
        "level_editor_play_control",
        "blueprint_save",
        "blueprint_add_node",
        "blueprint_update_node",
        "blueprint_remove_node",
        "blueprint_add_comment",
        "blueprint_remove_comment",
        "blueprint_add_connection",
        "blueprint_remove_connection",
        "material_graph_add_node",
        "material_graph_update_node",
        "material_graph_remove_node",
        "material_graph_add_comment",
        "material_graph_remove_comment",
        "material_graph_add_connection",
        "material_graph_remove_connection",
    ]
    .contains(&name)
    {
        return Some(ToolRisk::Mutating);
    }

    None
}

/// The risk of `tool_name`: the curated classification; for a name the table
/// does not declare, the engine MCP catalog's annotation when it is a catalog
/// tool (`read_only` → ReadOnly, everything else Mutating — see
/// [`crate::mcp_bridge`]); otherwise Mutating (ask). Unknown tools and future
/// additions fail safe.
pub fn risk_for(tool_name: &str) -> ToolRisk {
    if let Some(risk) = curated_risk(tool_name) {
        return risk;
    }
    crate::mcp_bridge::catalog_risk(tool_name).unwrap_or(ToolRisk::Mutating)
}

/// The tool the policy actually judges. Router tools carry the real capability
/// in their arguments; judging the router instead would make one approval cover
/// every plugin tool, so the routed name replaces it. A router call with no
/// resolvable target keeps its own name and therefore asks (unknown ⇒ Mutating).
pub fn effective_tool(name: &str, args: &Value) -> String {
    if matches!(name, "call_plugin_tool" | "execute_plugin_tool") {
        if let Some(target) = args
            .get("tool_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|target| !target.is_empty())
        {
            return target.to_owned();
        }
    }
    name.to_owned()
}

/// What the gate does with a tool call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolicyDecision {
    /// Run it now.
    Allow,
    /// Ask the user first (an approval card in the chat).
    Ask,
    /// Refuse without running; an explicit deny rule wins over everything.
    Deny,
}

/// The persisted per-tool approval rules below `<project>/.pulsar/`. Declared
/// in `engine_fs::disk_budget::locations` as a setting rewritten in place.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionRules {
    #[serde(default)]
    pub allow: Vec<String>,
    #[serde(default)]
    pub deny: Vec<String>,
}

fn store_path() -> Option<PathBuf> {
    engine_state::get_project_path().map(|project| {
        PathBuf::from(project)
            .join(".pulsar")
            .join("agent_permissions.json")
    })
}

/// Reads the rules. A missing file means "no rules" (every mutating tool asks —
/// the safe direction); a corrupt or unreadable one is treated the same way and
/// logged, never guessed at.
pub fn load_rules() -> PermissionRules {
    let Some(path) = store_path() else {
        return PermissionRules::default();
    };
    if !engine_fs::virtual_fs::is_file(&path) {
        return PermissionRules::default();
    }
    match engine_fs::virtual_fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_else(|error| {
            tracing::warn!(
                "[agent_chat] {} is corrupt ({error}); treating it as empty.",
                path.display()
            );
            PermissionRules::default()
        }),
        Err(error) => {
            tracing::warn!("[agent_chat] could not read {}: {error}", path.display());
            PermissionRules::default()
        }
    }
}

/// Remembers `tool_name` as always-allowed, superseding any stale deny rule for
/// it (the latest explicit intent wins). Without an open project the rule
/// cannot be persisted; that is logged and the tool simply asks again next time.
pub fn add_allow_rule(tool_name: &str) {
    if always_asks(tool_name) {
        return;
    }
    let Some(path) = store_path() else {
        tracing::warn!(
            "[agent_chat] no open project; the allow rule for {tool_name} was not persisted."
        );
        return;
    };
    let mut rules = load_rules();
    if !rules.allow.iter().any(|name| name == tool_name) {
        rules.allow.push(tool_name.to_owned());
    }
    rules.deny.retain(|name| name != tool_name);
    match serde_json::to_string_pretty(&rules) {
        Ok(text) => {
            if let Some(parent) = path.parent() {
                let _ = engine_fs::virtual_fs::create_dir_all(parent);
            }
            if let Err(error) = engine_fs::virtual_fs::write_file(&path, text.as_bytes()) {
                tracing::warn!("[agent_chat] could not write {}: {error}", path.display());
            }
        }
        Err(error) => {
            tracing::warn!("[agent_chat] could not serialize rules: {error}");
        }
    }
}

/// The pure decision core, so tests exercise the policy without touching disk.
fn decide_with(rules: &PermissionRules, tool_name: &str) -> PolicyDecision {
    if rules.deny.iter().any(|name| name == tool_name) {
        return PolicyDecision::Deny;
    }
    if always_asks(tool_name) {
        return PolicyDecision::Ask;
    }
    if risk_for(tool_name) == ToolRisk::ReadOnly || rules.allow.iter().any(|name| name == tool_name)
    {
        PolicyDecision::Allow
    } else {
        PolicyDecision::Ask
    }
}

/// Decides `tool_name` against the persisted rules. Callers resolve routers
/// first with [`effective_tool`].
pub fn decide_for(tool_name: &str) -> PolicyDecision {
    decide_with(&load_rules(), tool_name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unknown_tools_ask() {
        assert_eq!(risk_for("some_future_tool"), ToolRisk::Mutating);
        let rules = PermissionRules::default();
        assert_eq!(decide_with(&rules, "some_future_tool"), PolicyDecision::Ask);
    }

    #[test]
    fn curated_samples_classify_as_documented() {
        assert_eq!(risk_for("list_files"), ToolRisk::ReadOnly);
        assert_eq!(risk_for("code_editor_propose_edit"), ToolRisk::ReadOnly); // review is the approval
        assert_eq!(risk_for("level_editor_spawn_object"), ToolRisk::ReadOnly); // session-scoped, undoable
        assert_eq!(risk_for("level_editor_save_scene"), ToolRisk::Mutating); // persists
        assert_eq!(risk_for("level_editor_delete_objects"), ToolRisk::Mutating); // deletes
        assert_eq!(risk_for("blueprint_add_node"), ToolRisk::Mutating); // no verified undo here
        assert_eq!(risk_for("web_search"), ToolRisk::ReadOnly);
        assert_eq!(risk_for("create_file_of_type"), ToolRisk::Mutating); // writes to the project
        assert_eq!(risk_for("git_commit"), ToolRisk::Mutating); // writes to the repository
        assert_eq!(risk_for("git_restore"), ToolRisk::Mutating); // overwrites working-tree state
    }

    #[test]
    fn git_commit_asks_even_with_an_allow_rule() {
        let mut rules = PermissionRules::default();
        assert_eq!(decide_with(&rules, "git_commit"), PolicyDecision::Ask);
        // A rule saved by an earlier "Always allow", or written by hand.
        rules.allow.push("git_commit".into());
        assert_eq!(decide_with(&rules, "git_commit"), PolicyDecision::Ask);
        rules.deny.push("git_commit".into());
        assert_eq!(decide_with(&rules, "git_commit"), PolicyDecision::Deny);
    }

    #[test]
    fn package_changes_ask_every_time() {
        let mut rules = PermissionRules::default();
        rules.allow.push("packages_apply".into());
        assert_eq!(decide_with(&rules, "packages_apply"), PolicyDecision::Ask);
        assert!(is_read_only("packages_list"));
        assert_eq!(risk_for("packages_plan"), ToolRisk::ReadOnly);
        assert!(!is_read_only("packages_plan"));
        assert_eq!(risk_for("packages_search"), ToolRisk::ReadOnly);
        assert!(!is_read_only("packages_search"));
        assert!(!is_read_only("packages_apply"));
    }

    #[test]
    fn read_only_is_a_positive_mark_and_not_the_risk_class() {
        for name in [
            "list_files",
            "git_diff",
            "level_editor_list_objects",
            "code_editor_read",
        ] {
            assert!(is_read_only(name), "{name}");
        }
        // These run without approval in Agent mode, and still change things.
        for name in [
            "level_editor_spawn_object",
            "level_editor_move_objects",
            "level_editor_set_transform",
            "level_editor_undo",
            "code_editor_propose_edit",
        ] {
            assert_eq!(risk_for(name), ToolRisk::ReadOnly, "{name}");
            assert!(!is_read_only(name), "{name}");
        }
        // Unmarked, unknown and routers are denied by default.
        for name in [
            "git_commit",
            "some_plugin_tool",
            "call_plugin_tool",
            "execute_plugin_tool",
        ] {
            assert!(!is_read_only(name), "{name}");
        }
        // Whatever is marked must be a curated tool that runs without approval.
        for name in CHANGES_NOTHING {
            assert_eq!(curated_risk(name), Some(ToolRisk::ReadOnly), "{name}");
        }
    }

    #[test]
    fn routers_are_judged_by_their_target() {
        let args = json!({ "tool_name": "code_editor_propose_edit", "file_path": "a.rs" });
        assert_eq!(
            effective_tool("call_plugin_tool", &args),
            "code_editor_propose_edit"
        );
        // A review-gated edit routed through the plugin bridge runs without a
        // second approval; an unknown routed tool still asks.
        let rules = PermissionRules::default();
        assert_eq!(
            decide_with(&rules, "code_editor_propose_edit"),
            PolicyDecision::Allow
        );
        assert_eq!(decide_with(&rules, "some_plugin_tool"), PolicyDecision::Ask);
        // No resolvable target: the router itself is unknown ⇒ ask.
        let bare = json!({});
        assert_eq!(
            effective_tool("call_plugin_tool", &bare),
            "call_plugin_tool"
        );
        assert_eq!(decide_with(&rules, "call_plugin_tool"), PolicyDecision::Ask);
    }

    #[test]
    fn allow_rules_lift_mutating_tools_and_deny_wins() {
        let mut rules = PermissionRules::default();
        assert_eq!(
            decide_with(&rules, "level_editor_save_scene"),
            PolicyDecision::Ask
        );
        rules.allow.push("level_editor_save_scene".into());
        assert_eq!(
            decide_with(&rules, "level_editor_save_scene"),
            PolicyDecision::Allow
        );
        // An explicit deny beats both the risk class and an allow rule.
        rules.deny.push("list_files".into());
        assert_eq!(decide_with(&rules, "list_files"), PolicyDecision::Deny);
    }

    #[test]
    fn rules_round_trip_through_json() {
        let rules = PermissionRules {
            allow: vec!["a_tool".into()],
            deny: vec!["b_tool".into()],
        };
        let text = serde_json::to_string_pretty(&rules).unwrap();
        let parsed: PermissionRules = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed, rules);
        // An empty or partial file still parses (missing fields default).
        let parsed: PermissionRules = serde_json::from_str("{}").unwrap();
        assert_eq!(parsed, PermissionRules::default());
    }

    /// Every tool the engine registers itself must be explicitly classified —
    /// a new builtin that forgets its risk fails this test instead of silently
    /// defaulting. Router tools are exempt: their risk is resolved through
    /// [`effective_tool`] before the table is consulted. Catalog-backed tools
    /// (`mcp_bridge`) are exempt by design and never appear here: they are not
    /// in the static registry, and `risk_for` classifies them from their MCP
    /// annotations at decision time — a catalog tool with no resolvable
    /// annotation still falls through to Mutating (ask), so nothing dynamic
    /// runs without a declared risk.
    #[test]
    fn every_registered_builtin_is_classified() {
        let registry = crate::build_default_registry();
        let unclassified: Vec<String> = registry
            .definitions()
            .into_iter()
            .map(|def| def.name)
            .filter(|name| !matches!(name.as_str(), "call_plugin_tool" | "execute_plugin_tool"))
            .filter(|name| curated_risk(name).is_none())
            .collect();
        assert!(
            unclassified.is_empty(),
            "tools without a declared risk (classify them in curated_risk): {unclassified:?}"
        );
    }
}
