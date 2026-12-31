//! The engine's MCP tool catalog as chat tools.
//!
//! [`pulsar_mcp::catalog`] is the engine's own list of every tool it exposes:
//! registrations from its crates and the enabled plugins, plus whatever runtime
//! providers the host added. This module wraps those entries as [`ChatTool`]s so
//! the agent chat can offer and call them beside its own tools — one definition
//! source for both, no tool named here.
//!
//! The catalog changes while the editor runs (plugins load and unload), but the
//! panel builds its registry once at construction. So the wrap happens per
//! request: [`refresh_catalog_tools`] runs on the chat worker (`ui_core`'s
//! agent-chat task) before a request's tool definitions are assembled. Tools
//! that appeared after the panel was built become
//! offered and callable without an editor restart; entries the catalog no longer
//! lists are dropped from the registry. Refreshing once per prompt — not per
//! keystroke — keeps what is offered and what is callable identical, because
//! definitions and dispatch read the same refreshed registry.
//!
//! Collisions: a name already taken by a chat-registered tool wins; the catalog
//! entry is skipped (logged once, unless the entry is the engine's own, which
//! offers some chat tools to MCP clients; never an error). Risk: catalog tools are
//! deliberately absent from the curated table in [`crate::policy`] — their
//! classification comes from their MCP annotations (`read_only` → ReadOnly,
//! everything else Mutating/asks), consulted by `risk_for` for every name the
//! table does not declare. Nothing dynamic runs without a declared risk.

use std::collections::BTreeSet;
use std::sync::Arc;

use anyhow::anyhow;
use parking_lot::Mutex;
use pulsar_mcp::{Annotations, Content, ToolInfo, ToolResult};
use serde_json::Value;
use tool_registry::{ChatTool, ToolContext, ToolRegistry};

use crate::policy::ToolRisk;

/// One catalog entry wrapped as a chat tool. The definition is frozen at wrap
/// time (the per-request refresh re-wraps when the catalog changes); execution
/// always goes through the live catalog, so a call resolves against whatever is
/// registered now even if this snapshot is older.
struct CatalogTool {
    info: ToolInfo,
}

impl ChatTool for CatalogTool {
    fn name(&self) -> &str {
        &self.info.name
    }

    fn description(&self) -> &str {
        if self.info.description.trim().is_empty() {
            &self.info.title
        } else {
            &self.info.description
        }
    }

    fn parameters_schema(&self) -> Value {
        self.info.input_schema.clone()
    }

    fn execute(&self, args: Value, _ctx: &ToolContext) -> anyhow::Result<Value> {
        // The catalog takes its arguments as JSON text, exactly like the MCP
        // server hands them over; chat tools run on worker-pool threads and the
        // server calls the same entry points from its own workers.
        let arguments = serde_json::to_string(&args)?;
        match pulsar_mcp::catalog::call(&self.info.name, &arguments) {
            None => Err(anyhow!(
                "the engine tool `{}` is not available right now (it may have been \
                 unloaded); check the current tool list before calling it again",
                self.info.name
            )),
            Some(result) if result.is_error => {
                Err(anyhow!("{}", error_text(&self.info.name, &result)))
            }
            Some(result) => Ok(result_to_value(&result)),
        }
    }
}

/// Convert a successful [`ToolResult`] to the JSON value chat tools return:
/// the text parts joined, plus the structured result when it parses. Images are
/// noted in the text and not carried — the chat has no image plumbing for tool
/// results, and saying so beats dropping them silently.
fn result_to_value(result: &ToolResult) -> Value {
    let mut texts = Vec::new();
    let mut images = 0usize;
    for part in &result.content {
        match part {
            Content::Text(text) if !text.trim().is_empty() => texts.push(text.clone()),
            Content::Text(_) => {}
            Content::Image { .. } => images += 1,
        }
    }
    let mut text = texts.join("\n");
    if images > 0 {
        let note =
            format!("[the tool also returned {images} image(s); images are not shown in chat]");
        if text.is_empty() {
            text = note;
        } else {
            text.push('\n');
            text.push_str(&note);
        }
    }
    let structured = result
        .structured
        .as_deref()
        .and_then(|text| serde_json::from_str::<Value>(text).ok());
    let mut out = serde_json::Map::new();
    out.insert("text".to_owned(), Value::String(text));
    if let Some(value) = structured {
        out.insert("result".to_owned(), value);
    }
    Value::Object(out)
}

/// The message for a failed call: the tool's own text (written to be acted on),
/// naming the tool, or a fallback when it said nothing.
fn error_text(name: &str, result: &ToolResult) -> String {
    let texts: Vec<String> = result
        .content
        .iter()
        .filter_map(|part| match part {
            Content::Text(text) if !text.trim().is_empty() => Some(text.clone()),
            _ => None,
        })
        .collect();
    if texts.is_empty() {
        format!("the engine tool `{name}` failed without details")
    } else {
        format!("engine tool `{name}`: {}", texts.join("\n"))
    }
}

/// The risk a catalog tool declares through its MCP annotations: `read_only` is
/// ReadOnly; everything else (writes, destructive, and any future shape) asks.
pub(crate) fn risk_from_annotations(annotations: Annotations) -> ToolRisk {
    if annotations.read_only {
        ToolRisk::ReadOnly
    } else {
        ToolRisk::Mutating
    }
}

/// The catalog as the last [`refresh_catalog_tools`] saw it, so the policy can
/// classify a catalog-backed name without re-listing (and re-parsing every
/// schema) per decision. `None` before the first refresh: callers then fall
/// through to their fail-safe default (Mutating/ask), never to "allow".
static LAST_CATALOG: Mutex<Option<Arc<Vec<ToolInfo>>>> = Mutex::new(None);

/// The risk of a name in the last refreshed catalog, from its annotations;
/// `None` when there is no snapshot or the name is not in it. Consulted by
/// [`crate::policy::risk_for`] for names the curated table does not declare.
pub(crate) fn catalog_risk(name: &str) -> Option<ToolRisk> {
    let catalog = LAST_CATALOG.lock().clone()?;
    catalog
        .iter()
        .find(|info| info.name == name)
        .map(|info| risk_from_annotations(info.annotations))
}

/// Whether the last refreshed catalog marks `name` read-only and the tool is the
/// engine's own. A plugin's annotation (or one guessed from its tool's verb) is
/// not trusted for this; see [`crate::policy::is_read_only`].
pub(crate) fn catalog_is_read_only(name: &str) -> bool {
    LAST_CATALOG.lock().clone().is_some_and(|catalog| {
        catalog
            .iter()
            .any(|info| info.name == name && marked_read_only(info))
    })
}

fn marked_read_only(info: &ToolInfo) -> bool {
    info.source == "engine" && info.annotations.read_only
}

/// Names this bridge has registered into chat registries, so a later refresh can
/// drop entries the catalog no longer lists. Global because every chat registry
/// derives from the same default one and is refreshed the same way; whether a
/// name gets (re)registered always depends on the registry being synced, never
/// on this set alone.
static BRIDGE_NAMES: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

fn warn_once(message: String) {
    static SEEN: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    if SEEN.lock().insert(message.clone()) {
        tracing::warn!("{message}");
    }
}

/// Bring `registry` in step with the engine's MCP tool catalog: register every
/// catalog tool the registry does not have yet, drop bridge entries the catalog
/// no longer lists, and skip names a chat-registered tool already owns (the
/// chat's own tools win; see "Collisions" above).
pub fn refresh_catalog_tools(registry: &mut ToolRegistry) {
    let catalog: Arc<Vec<ToolInfo>> = Arc::new(pulsar_mcp::catalog::list());
    *LAST_CATALOG.lock() = Some(Arc::clone(&catalog));
    sync_with(registry, &catalog, &mut BRIDGE_NAMES.lock());
}

/// The body of [`refresh_catalog_tools`], split out so tests drive it with a
/// catalog and an owned-name set they control (the production set is global;
/// sharing it across concurrently running tests would race).
fn sync_with(registry: &mut ToolRegistry, catalog: &[ToolInfo], owned: &mut BTreeSet<String>) {
    // Drop bridge entries the catalog no longer has. A name this registry never
    // held makes `unregister` a no-op; removing it from the tracked set is what
    // lets it be bridged again if it comes back.
    let live: BTreeSet<&str> = catalog.iter().map(|info| info.name.as_str()).collect();
    let stale: Vec<String> = owned
        .iter()
        .filter(|name| !live.contains(name.as_str()))
        .cloned()
        .collect();
    for name in stale {
        registry.unregister(&name);
        owned.remove(&name);
    }

    for info in catalog {
        if registry.contains(&info.name) {
            // Present already: either this bridge's own entry from an earlier
            // sync of this registry, or a chat-registered tool — which wins.
            // The editor offers some of the chat's tools to MCP clients under the
            // same name: a clash with the engine's own is meant, and not logged.
            if !owned.contains(&info.name) && info.source != "engine" {
                warn_once(format!(
                    "[agent_chat] chat tool `{}` keeps its name; the engine catalog \
                     entry was skipped",
                    info.name
                ));
            }
            continue;
        }
        registry.register(Arc::new(CatalogTool { info: info.clone() }));
        owned.insert(info.name.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulsar_mcp::{ToolProvider, ToolResult};
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn info(name: &str, annotations: Annotations) -> ToolInfo {
        ToolInfo {
            name: name.to_owned(),
            title: format!("{name} title"),
            description: format!("{name} description"),
            input_schema: json!({ "type": "object", "properties": {} }),
            annotations,
            source: "test".to_owned(),
        }
    }

    /// A chat-side tool that must survive a catalog entry with the same name.
    struct MarkerTool;

    impl ChatTool for MarkerTool {
        fn name(&self) -> &str {
            "bridge_test_dup"
        }
        fn description(&self) -> &str {
            "chat-owned marker"
        }
        fn parameters_schema(&self) -> Value {
            json!({ "type": "object", "properties": {} })
        }
        fn execute(&self, _args: Value, _ctx: &ToolContext) -> anyhow::Result<Value> {
            Ok(json!({ "owner": "chat" }))
        }
    }

    #[test]
    fn chat_tools_win_name_collisions() {
        let mut registry = ToolRegistry::new();
        registry.register(Arc::new(MarkerTool));
        let mut owned = BTreeSet::new();
        sync_with(
            &mut registry,
            &[
                info("bridge_test_dup", Annotations::READ_ONLY),
                info("bridge_test_new", Annotations::WRITES),
            ],
            &mut owned,
        );
        // The catalog entry for a taken name is skipped; the chat tool still runs.
        let value = registry
            .execute("bridge_test_dup", json!({}), &ToolContext::default())
            .unwrap();
        assert_eq!(value["owner"], "chat");
        // A free name is bridged.
        assert!(registry.contains("bridge_test_new"));
    }

    #[test]
    fn stale_bridge_entries_are_dropped() {
        let mut registry = ToolRegistry::new();
        let mut owned = BTreeSet::new();
        sync_with(
            &mut registry,
            &[info("bridge_test_gone", Annotations::READ_ONLY)],
            &mut owned,
        );
        assert!(registry.contains("bridge_test_gone"));
        // The catalog no longer lists it: the bridge entry leaves the registry.
        sync_with(&mut registry, &[], &mut owned);
        assert!(!registry.contains("bridge_test_gone"));
    }

    #[test]
    fn result_conversion_keeps_text_and_structured() {
        let value = result_to_value(&ToolResult::json(&json!({ "a": 1 })));
        assert_eq!(value["result"]["a"], 1);
        assert!(value["text"].as_str().unwrap().contains("\"a\""));

        // Text-only results carry no empty "result" key.
        let value = result_to_value(&ToolResult::text("done"));
        assert_eq!(value["text"], "done");
        assert!(value.get("result").is_none());

        // Images degrade to a note in the text, never an error.
        let value = result_to_value(&ToolResult::text("here").with_image("image/png", b"\x01"));
        let text = value["text"].as_str().unwrap();
        assert!(text.starts_with("here"));
        assert!(text.contains("1 image(s)"));
    }

    #[test]
    fn error_results_become_actionable_errors() {
        let message = error_text(
            "some_tool",
            &ToolResult::error("pass a project path instead"),
        );
        assert!(message.contains("some_tool"));
        assert!(message.contains("pass a project path instead"));
        // A failed call that said nothing still names the tool.
        let silent = ToolResult {
            content: Vec::new(),
            structured: None,
            is_error: true,
        };
        assert!(error_text("some_tool", &silent).contains("some_tool"));
    }

    #[test]
    fn only_engine_tools_annotated_read_only_count_as_read_only() {
        let from = |source: &str, annotations| ToolInfo {
            source: source.to_owned(),
            ..info("bridge_test_mark", annotations)
        };
        assert!(marked_read_only(&from("engine", Annotations::READ_ONLY)));
        assert!(!marked_read_only(&from("engine", Annotations::WRITES)));
        assert!(!marked_read_only(&from(
            "pulsar.some_plugin",
            Annotations::READ_ONLY
        )));
    }

    #[test]
    fn annotations_map_to_risk() {
        assert_eq!(
            risk_from_annotations(Annotations::READ_ONLY),
            ToolRisk::ReadOnly
        );
        assert_eq!(
            risk_from_annotations(Annotations::WRITES),
            ToolRisk::Mutating
        );
        assert_eq!(
            risk_from_annotations(Annotations::DESTRUCTIVE),
            ToolRisk::Mutating
        );
    }

    /// A runtime provider standing in for a plugin that loaded after the panel
    /// was built: its tools must become callable through a refresh alone.
    struct LatePluginProvider {
        calls: AtomicUsize,
    }

    impl ToolProvider for LatePluginProvider {
        fn name(&self) -> &str {
            "bridge-test-provider"
        }
        fn list(&self) -> Vec<ToolInfo> {
            vec![
                info("bridge_test_live", Annotations::READ_ONLY),
                info("bridge_test_write", Annotations::WRITES),
            ]
        }
        fn call(&self, tool: &str, arguments: &str) -> Option<ToolResult> {
            match tool {
                "bridge_test_live" => {
                    self.calls.fetch_add(1, Ordering::SeqCst);
                    Some(ToolResult::json(
                        &serde_json::from_str::<Value>(arguments).unwrap_or_default(),
                    ))
                }
                "bridge_test_write" => Some(ToolResult::error("nope")),
                _ => None,
            }
        }
    }

    #[test]
    fn catalog_tools_become_callable_and_classified() {
        pulsar_mcp::catalog::add_provider(Arc::new(LatePluginProvider {
            calls: AtomicUsize::new(0),
        }));
        let mut registry = ToolRegistry::new();
        refresh_catalog_tools(&mut registry);

        // The definition comes from the catalog entry.
        let def = registry
            .definitions()
            .into_iter()
            .find(|def| def.name == "bridge_test_live")
            .expect("the catalog tool is offered");
        assert_eq!(def.description, "bridge_test_live description");

        // Execution goes through the live catalog and converts the result.
        let value = registry
            .execute(
                "bridge_test_live",
                json!({ "x": 1 }),
                &ToolContext::default(),
            )
            .unwrap();
        assert_eq!(value["result"]["x"], 1);

        // A failed call surfaces as an error the model can act on.
        let err = registry
            .execute("bridge_test_write", json!({}), &ToolContext::default())
            .unwrap_err()
            .to_string();
        assert!(err.contains("nope"));

        // The policy classifies catalog tools from their annotations: reads run,
        // everything else asks.
        assert_eq!(
            crate::policy::risk_for("bridge_test_live"),
            ToolRisk::ReadOnly
        );
        assert_eq!(
            crate::policy::risk_for("bridge_test_write"),
            ToolRisk::Mutating
        );

        pulsar_mcp::catalog::remove_provider("bridge-test-provider");
    }
}
