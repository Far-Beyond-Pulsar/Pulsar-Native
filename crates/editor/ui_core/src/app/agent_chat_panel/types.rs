use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProviderState {
    Ready,
    Unconfigured,
    Disabled,
    /// A provider template (`ProviderEntry::template`): selecting it starts
    /// the config flow for a new named connection instead of using it.
    Template,
}

/// A single tool call within a `DisplayItem::ToolCallGroup`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolCallDisplay {
    pub id: String,
    pub name: String,
    /// Pre-formatted JSON for display (truncated to ~300 chars).
    pub args_preview: String,
    /// Full, untruncated args payload for copy/export.
    #[serde(default)]
    pub args_full: String,
    /// `None` while the tool is still running.
    pub result_preview: Option<String>,
    /// Full, untruncated result payload for copy/export.
    #[serde(default)]
    pub result_full: Option<String>,
    pub is_error: bool,
    /// Unix-epoch milliseconds when this tool call was dispatched.
    #[serde(default)]
    pub started_at_ms: u64,
    /// Unix-epoch milliseconds when the result arrived. `None` while running.
    #[serde(default)]
    pub finished_at_ms: Option<u64>,
    /// Set while the call waits on its approval card; the row then reads
    /// "waiting for approval" instead of "running".
    #[serde(default)]
    pub awaiting_approval: bool,
}

/// The user's decision on a tool approval. Persisted so a reopened transcript
/// keeps showing what happened to each gated call.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolApprovalDecision {
    Approved,
    AlwaysAllowed,
    Denied,
}

/// A single step/invocation within a `DisplayItem::SubagentInvocation`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SubagentStepDisplay {
    pub id: String,
    pub description: String,
    /// The reasoning or execution details (may be empty if still running).
    pub details: String,
    pub status: SubagentStepStatus,
    /// Unix-epoch milliseconds when this step started.
    #[serde(default)]
    pub started_at_ms: u64,
    /// Unix-epoch milliseconds when this step completed. `None` while running.
    #[serde(default)]
    pub finished_at_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum SubagentStepStatus {
    Pending,
    Running,
    Success,
    Error,
}

/// Flat items rendered in the chat virtual list.
/// System and raw Tool-role messages are never added here.
///
/// `is_streaming` is always written as `false` to disk — it is purely runtime
/// state and should never be restored from a saved file.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum DisplayItem {
    UserMessage {
        content: String,
        /// Index into `AgentChatPanel::messages` — used by rollback/fork.
        message_index: usize,
    },
    AssistantMessage {
        content: String,
        message_index: usize,
        /// Always `false` when loaded from disk.
        #[serde(default)]
        is_streaming: bool,
    },
    /// Collapsed tool-use block rendered between assistant messages.
    ToolCallGroup {
        calls: Vec<ToolCallDisplay>,
        is_expanded: bool,
        #[serde(default)]
        started_at_ms: u64,
        /// Set when the last call in the group finishes.
        #[serde(default)]
        finished_at_ms: Option<u64>,
    },
    /// A mutating tool call waiting for the user's approval before it runs.
    /// `decision` is `None` while pending; a card loaded from disk with no
    /// decision and no request in flight renders as "no longer waiting" rather
    /// than offering dead buttons.
    AssistantImage { image: agent_chat_core::ChatImage },
    ToolApproval {
        id: String,
        name: String,
        args_preview: String,
        risk_label: String,
        #[serde(default)]
        decision: Option<ToolApprovalDecision>,
        started_at_ms: u64,
    },
    /// Shown when old messages were dropped to fit the context window.
    CompactionSummary {
        summary: String,
        is_expanded: bool,
        #[serde(default)]
        started_at_ms: u64,
        #[serde(default)]
        finished_at_ms: Option<u64>,
    },
    /// Collapsed thinking/reasoning block rendered before the assistant's reply.
    ThinkingBlock {
        content: String,
        is_expanded: bool,
        /// `false` only during live generation; always `true` on disk.
        #[serde(default = "bool_true")]
        is_done: bool,
        #[serde(default)]
        started_at_ms: u64,
        /// Set when `</think>` is seen.
        #[serde(default)]
        finished_at_ms: Option<u64>,
    },
    /// Collapsed subagent invocation block — rendered when an agent spawns a subagent.
    /// Contains the subagent name, status, and nested steps showing the subagent's work.
    SubagentInvocation {
        /// Stable ID returned by the subagent tools layer.
        #[serde(default)]
        subagent_id: String,
        /// Display name of the subagent (e.g., "Search Agent" or "Code Analyzer").
        name: String,
        /// Brief description of what the subagent was asked to do.
        task: String,
        /// The nested steps/reasoning from the subagent.
        steps: Vec<SubagentStepDisplay>,
        /// Whether the subagent details are expanded for viewing.
        is_expanded: bool,
        /// Overall status of the subagent invocation.
        status: SubagentStepStatus,
        #[serde(default)]
        started_at_ms: u64,
        /// Set when the subagent returns a result.
        #[serde(default)]
        finished_at_ms: Option<u64>,
    },
    /// The system prompt card — always first in the list, never sent to the AI,
    /// reconstructed from `messages[0]` on load so it is not persisted in
    /// `display_items`.
    #[serde(skip)]
    SystemPrompt {
        content: String,
        is_expanded: bool,
        is_outdated: bool,
    },
}

fn bool_true() -> bool {
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderKind {
    Cloud,
    Local,
}

#[derive(Clone, Debug)]
pub struct ModelDefinition {
    pub id: &'static str,
    pub label: &'static str,
    pub supports_tools: bool,
    /// Maximum context window in tokens. 0 means unknown.
    pub context_tokens: u32,
    /// Cheaper model in the same provider used for context compaction summaries.
    /// `None` → use the current model.
    pub compact_model: Option<&'static str>,
}

#[derive(Clone, Debug)]
pub struct ProviderDefinition {
    pub(super) logo: Option<Arc<gpui::Image>>,
    pub id: &'static str,
    pub label: &'static str,
    pub kind: ProviderKind,
    pub models: Arc<Vec<ModelDefinition>>,
    /// A saved connection made from a template; the list offers Delete.
    pub deletable: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PersistedChatMessage {
    pub role: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<agent_chat_core::ChatImage>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChatSessionFile {
    pub id: String,
    pub title: String,
    pub created_at: u64,
    pub updated_at: u64,
    /// Provider history — sent to the AI on every turn.
    pub messages: Vec<PersistedChatMessage>,
    /// UI display items: tool call cards, thinking blocks, and message bubbles.
    /// Not sent to the AI. Absent in files written before this field was added
    /// (falls back to reconstructing from `messages`).
    #[serde(default)]
    pub display_items: Vec<DisplayItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub next_steps: Vec<String>,
    #[serde(default, skip_serializing_if = "std::collections::HashMap::is_empty")]
    pub reply_info: std::collections::HashMap<usize, ReplyInfo>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReplyInfo {
    pub model: String,
    pub elapsed_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ChatHistoryEntry {
    pub id: String,
    pub title: String,
    pub updated_at: u64,
}
