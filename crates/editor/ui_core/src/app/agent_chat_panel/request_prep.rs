//! Builds the `ChatRequest` for a provider call on an editor task worker.
//!
//! Owns history trimming (budget + AI summary of dropped messages), the live
//! orchestration-state system message, and tool-schema validation, all
//! returned as a plain [`PreparedRequest`]. Entry point:
//! `RequestInputs::prepare`. The pure helpers
//! ([`build_live_state_message`], [`insert_compaction_summary`],
//! [`insert_system_message`]) are unit tested without any UI.

use super::{
    afk::{self, ChatMode},
    *,
};
use agent_chat_core::{ChatRequest, ToolDefinition};
use serde_json::Value;

/// Everything the worker needs to start talking to the provider.
pub(super) struct PreparedRequest {
    /// The first request of the agent loop (history, tools, sampling params).
    pub(super) request: ChatRequest,
    /// Character budget for history; reused for in-loop compaction.
    pub(super) history_budget: usize,
    /// Model used to summarise dropped messages.
    pub(super) compact_model: String,
    /// Auth token for the provider (empty when none is configured).
    pub(super) token: String,
    /// Summary produced when the history had to be compacted up front.
    pub(super) compaction_summary: Option<String>,
}

/// Insert a system message after the leading system messages. When there is
/// no dialog message yet it goes at the end (`fallback_to_end`) or the start.
fn insert_system_message(messages: &mut Vec<ChatMessage>, content: String, fallback_to_end: bool) {
    let fallback = if fallback_to_end { messages.len() } else { 0 };
    let insert_at = messages
        .iter()
        .position(|m| m.role != ChatRole::System)
        .unwrap_or(fallback);
    messages.insert(
        insert_at,
        ChatMessage {
            role: ChatRole::System,
            content,
            images: Vec::new(),
            tool_call_id: None,
            tool_calls: vec![],
        },
    );
}

/// Insert the AI-written summary of dropped messages before the kept dialog.
pub(super) fn insert_compaction_summary(messages: &mut Vec<ChatMessage>, summary: &str) {
    insert_system_message(
        messages,
        format!("Conversation summary (auto-compacted):\n{summary}"),
        false,
    );
}

/// Format the "Live Agent State" system message from the task manifest and the
/// active sub-agents, or `None` when both are empty.
pub(super) fn build_live_state_message(tasks: &[Value], active_subs: &[Value]) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();

    if !tasks.is_empty() {
        let lines: Vec<String> = tasks
            .iter()
            .map(|t| {
                let status = t.get("status").and_then(|v| v.as_str()).unwrap_or("?");
                let title = t.get("title").and_then(|v| v.as_str()).unwrap_or("?");
                let notes = t.get("notes").and_then(|v| v.as_str()).unwrap_or("");
                if notes.is_empty() {
                    format!("  [{status}] {title}")
                } else {
                    format!("  [{status}] {title} — {notes}")
                }
            })
            .collect();
        parts.push(format!("## Task List\n{}", lines.join("\n")));
    }

    if !active_subs.is_empty() {
        let lines: Vec<String> = active_subs
            .iter()
            .map(|a| {
                let name = a.get("name").and_then(|v| v.as_str()).unwrap_or("?");
                let status = a.get("status").and_then(|v| v.as_str()).unwrap_or("?");
                let id = a.get("id").and_then(|v| v.as_str()).unwrap_or("?");
                let task = a.get("task").and_then(|v| v.as_str()).unwrap_or("");
                format!("  - {name} ({status}, id={id}): {task}")
            })
            .collect();
        parts.push(format!("## Active Sub-Agents\n{}", lines.join("\n")));
    }

    if parts.is_empty() {
        return None;
    }
    Some(format!(
        "## Live Agent State\n_{note}_\n\n{body}",
        note = "Rebuilt each turn — always current",
        body = parts.join("\n\n"),
    ))
}

/// Whether `name` stays in the offered tool list under `plan_mode`. The single
/// source of truth for the filter, so the test exercises the real predicate rather
/// than a copy of it.
fn plan_mode_keeps(name: &str, plan_mode: bool) -> bool {
    !plan_mode || agent_chat_tools::is_read_only(name)
}

/// The git-checkpoint instruction block (see `docs/public/docs/engine-dev/editor/agent-chat-permissions.md`):
/// the agent owns its commits. Kept to a few lines — it rides on every request.
const GIT_CHECKPOINT_INSTRUCTIONS: &str = "\
## Git checkpoints
The project's file state is versioned with git. When you finish a coherent unit of \
file work, commit it with `git_commit` using a descriptive message naming what changed \
(scope it with `paths` to your own changes). It asks the user first. Use `git_status` and \
`git_diff` to see the current state; use `git_log` to find earlier points. To undo your \
own edits, restore files with `git_restore` to the commit before them — it asks the user \
first because it discards working-tree changes. If a git tool reports that the project is \
not a repository, stop using them.";

/// Convert one registry tool to a provider tool definition, or `None` (after
/// logging) when its parameter schema is not a JSON object schema.
fn to_provider_tool(name: String, description: String, params: Value) -> Option<ToolDefinition> {
    if params.get("type").and_then(|v| v.as_str()) != Some("object") {
        tracing::error!(
            "[agent_chat] WARNING: Tool {} has invalid parameters schema, skipping",
            name
        );
        return None;
    }

    Some(ToolDefinition {
        name,
        description: Some(description),
        parameters_json_schema: params,
    })
}

pub(super) struct RequestInputs {
    pub(super) model: String,
    pub(super) history_budget: usize,
    pub(super) compact_model: String,
    pub(super) messages: Vec<ChatMessage>,
    pub(super) temperature: f32,
    pub(super) output_tokens: u32,
    /// Plan mode restricts the offered tools to read-only ones and tells the model
    /// to plan rather than change anything.
    pub(super) mode: ChatMode,
}

impl RequestInputs {
    pub(super) fn prepare(
        self,
        provider: &Arc<dyn ChatProvider>,
        tool_registry: &ToolRegistry,
        task: &editor_task_queue::TaskContext,
    ) -> PreparedRequest {
        let Self {
            model,
            history_budget,
            compact_model,
            messages,
            temperature,
            output_tokens,
            mode,
        } = self;
        let token = String::new();
        let provider_id = provider.id();
        let (mut provider_messages, dropped_opt) = super::prompt_ranking::compact_messages(
            messages,
            history_budget,
            AgentChatPanel::COMPACTION_SUMMARY_CHAR_BUDGET,
        );

        // If messages were dropped, call the compact model to produce a real summary.
        let compaction_summary: Option<String> = if let Some(dropped) = dropped_opt {
            task.set_phase("Summarizing chat history");
            let summary =
                AgentChatPanel::ai_summarize_dropped(&dropped, provider, &compact_model, &token);
            insert_compaction_summary(&mut provider_messages, &summary);
            Some(summary)
        } else {
            None
        };

        // Inject live orchestration context — task manifest and active sub-agents.
        // This survives compaction because it is rebuilt fresh on every request,
        // so the agent is always oriented even after context shrinks.
        let tasks = agent_chat_tools::get_task_manifest_snapshot();
        let active_subs = agent_chat_tools::get_active_subagents_snapshot();
        if let Some(content) = build_live_state_message(&tasks, &active_subs) {
            insert_system_message(&mut provider_messages, content, true);
        }

        // Git checkpoint guidance. Skipped in plan mode: planning changes nothing,
        // so there is no completed unit of work to commit yet.
        if mode != ChatMode::Plan {
            insert_system_message(
                &mut provider_messages,
                GIT_CHECKPOINT_INSTRUCTIONS.to_string(),
                true,
            );
        }

        // Validate and convert tool schemas. In plan mode only read-only tools are
        // offered: the model can still investigate thoroughly, but nothing it calls
        // can change the project, so a plan is all it can produce.
        let mut tools: Vec<ToolDefinition> = tool_registry
            .definitions()
            .into_iter()
            .filter(|def| plan_mode_keeps(&def.name, mode == ChatMode::Plan))
            .filter_map(|def| to_provider_tool(def.name, def.description, def.parameters_schema))
            .collect();

        if mode == ChatMode::Afk {
            tools.push(afk::completion_tool());
            insert_system_message(&mut provider_messages, afk::INSTRUCTIONS.into(), true);
        }

        if mode == ChatMode::Plan {
            let content = "## Plan mode\nThe user has asked for a plan, not changes. Only \
                           read-only tools are available: investigate, read files and query the \
                           editor as deeply as you need, then write out the plan — steps, files \
                           involved, risks and anything you could not verify. Do not propose tool \
                           calls that would change anything; describe them in the plan instead."
                .to_string();
            insert_system_message(&mut provider_messages, content, true);
        }

        tracing::error!(
            "[agent_chat] Validated {} tools for sending to provider",
            tools.len()
        );

        let request = ChatRequest {
            model,
            messages: provider_messages,
            // Enable tool calls for agentic loop
            enable_tool_calls: !tools.is_empty(),
            tools,
            temperature: Some(temperature),
            top_p: Some(1.0),
            max_tokens: Some(output_tokens),
        };
        tracing::error!(
            "[agent_chat] start provider={} model={} messages={} compacted={}",
            provider_id,
            request.model,
            request.messages.len(),
            compaction_summary.is_some()
        );

        PreparedRequest {
            request,
            history_budget,
            compact_model,
            token,
            compaction_summary,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        build_live_state_message, insert_compaction_summary, insert_system_message,
        plan_mode_keeps, to_provider_tool,
    };
    use agent_chat_core::{ChatMessage, ChatRole};
    use serde_json::json;

    fn msg(role: ChatRole, content: &str) -> ChatMessage {
        ChatMessage {
            role,
            content: content.to_string(),
            images: Vec::new(),
            tool_call_id: None,
            tool_calls: vec![],
        }
    }

    #[test]
    fn tool_schema_must_be_object() {
        let ok = to_provider_tool("t".into(), "d".into(), json!({"type": "object"})).unwrap();
        assert_eq!(ok.name, "t");
        assert_eq!(ok.description.as_deref(), Some("d"));
        assert!(to_provider_tool("t".into(), "d".into(), json!({"type": "string"})).is_none());
        assert!(to_provider_tool("t".into(), "d".into(), json!({})).is_none());
    }

    #[test]
    fn plan_mode_filter_keeps_reads_and_drops_mutations() {
        // Exercises the production predicate.
        assert!(plan_mode_keeps("list_files", true), "reads stay available");
        for name in [
            "level_editor_save_scene",
            "git_commit",
            "level_editor_spawn_object",
            "level_editor_move_objects",
            "call_plugin_tool",
            "some_plugin_tool",
        ] {
            assert!(!plan_mode_keeps(name, true), "{name} is withheld");
            assert!(plan_mode_keeps(name, false), "{name} outside plan mode");
        }
    }

    #[test]
    fn live_state_is_none_when_nothing_is_active() {
        assert_eq!(build_live_state_message(&[], &[]), None);
    }

    #[test]
    fn live_state_lists_tasks_and_subagents() {
        let tasks = vec![
            json!({"status": "done", "title": "A"}),
            json!({"status": "todo", "title": "B", "notes": "later"}),
        ];
        let subs = vec![json!({"name": "n", "status": "running", "id": "7", "task": "t"})];
        let text = build_live_state_message(&tasks, &subs).unwrap();
        assert!(text.starts_with("## Live Agent State\n_Rebuilt each turn"));
        assert!(text.contains("## Task List\n  [done] A\n  [todo] B — later"));
        assert!(text.contains("## Active Sub-Agents\n  - n (running, id=7): t"));
    }

    #[test]
    fn live_state_uses_placeholders_for_missing_fields() {
        let text = build_live_state_message(&[json!({})], &[]).unwrap();
        assert!(text.contains("  [?] ?"));
    }

    #[test]
    fn system_message_goes_after_leading_system_messages() {
        let mut msgs = vec![msg(ChatRole::System, "sys"), msg(ChatRole::User, "hi")];
        insert_system_message(&mut msgs, "live".into(), true);
        let contents: Vec<_> = msgs.iter().map(|m| m.content.as_str()).collect();
        assert_eq!(contents, ["sys", "live", "hi"]);
    }

    #[test]
    fn system_message_fallback_differs_when_no_dialog() {
        let mut only_system = vec![msg(ChatRole::System, "sys")];
        insert_system_message(&mut only_system, "end".into(), true);
        assert_eq!(only_system[1].content, "end");

        let mut only_system = vec![msg(ChatRole::System, "sys")];
        insert_system_message(&mut only_system, "front".into(), false);
        assert_eq!(only_system[0].content, "front");
    }

    #[test]
    fn compaction_summary_is_prefixed_and_placed_before_dialog() {
        let mut msgs = vec![msg(ChatRole::System, "sys"), msg(ChatRole::User, "hi")];
        insert_compaction_summary(&mut msgs, "earlier stuff");
        assert_eq!(msgs[1].role, ChatRole::System);
        assert_eq!(
            msgs[1].content,
            "Conversation summary (auto-compacted):\nearlier stuff"
        );
        assert_eq!(msgs[2].content, "hi");
    }
}
