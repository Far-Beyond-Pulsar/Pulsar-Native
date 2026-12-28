//! Tool execution support for the agent loop.
//!
//! Owns building the `ToolContext` handed to tools (including the callbacks
//! that route open-file / activate-editor requests to the UI thread and the
//! sub-agent executor) and running one round of tool calls concurrently.
//! Entry points: [`make_agent_tool_context`] and [`execute_tool_calls`], both
//! called from `stream_worker.rs` on the worker thread.

use super::stream_event::{StartedSubagent, StreamEvent};
use super::*;
use agent_chat_core::{ChatRequest, ToolCall};
use std::sync::{Condvar, Mutex};

/// Build the tool context for one tool round. `default_subagent_model` is used
/// by sub-agents that do not request a specific model.
pub(super) fn make_agent_tool_context(
    tx: &smol::channel::Sender<StreamEvent>,
    tool_registry: &ToolRegistry,
    plugin_bridge: Option<Arc<RwLock<plugin_manager::PluginToolBridge>>>,
    workspace_root: PathBuf,
    provider: &Arc<dyn ChatProvider>,
    default_subagent_model: String,
) -> agent_chat_tools::ToolContext {
    agent_chat_tools::make_tool_context(
        workspace_root,
        None,
        agent_chat_tools::PulsarToolExtras {
            plugin_bridge,
            open_file_request: Some(open_file_request(tx)),
            query_open_editors: Some(Arc::new(|| Ok(crate::app::open_editors::snapshot_json()))),
            activate_open_editor_request: Some(activate_open_editor_request(tx)),
            subagent_executor: Some(subagent_executor(
                tool_registry.clone(),
                provider.clone(),
                default_subagent_model,
            )),
        },
    )
}

/// Callback that asks the UI thread to open a file and blocks until it answers.
fn open_file_request(tx: &smol::channel::Sender<StreamEvent>) -> agent_chat_tools::OpenFileRequest {
    let tx_for_open = tx.clone();
    Arc::new(move |path: PathBuf| {
        let waiter = Arc::new((Mutex::new(None), Condvar::new()));

        tx_for_open
            .try_send(StreamEvent::OpenFile(path, waiter.clone()))
            .map_err(|err| format!("Failed to dispatch open-file request to UI thread: {}", err))?;

        wait_for_editor(&tx_for_open, &waiter)
    })
}

/// Callback that asks the UI thread to focus an open editor tab and blocks
/// until it answers.
fn activate_open_editor_request(
    tx: &smol::channel::Sender<StreamEvent>,
) -> agent_chat_tools::ActivateOpenEditorRequest {
    let tx_for_activate = tx.clone();
    Arc::new(move |index: usize| {
        let before = crate::app::open_editors::snapshot_json();
        let open_count = before
            .get("open_count")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as usize;
        if index >= open_count {
            let active_before = before
                .get("active_index")
                .and_then(|v| v.as_u64())
                .map(|v| v as usize);
            return Err(format!(
                "ActivateOpenEditor index {} is out of range (open_count={}, active_before={:?}).",
                index, open_count, active_before
            ));
        }

        let waiter = Arc::new((Mutex::new(None), Condvar::new()));

        tx_for_activate
            .try_send(StreamEvent::ActivateOpenEditor(index, waiter.clone()))
            .map_err(|err| {
                format!(
                    "Failed to dispatch activate-open-editor request to UI thread: {}",
                    err
                )
            })?;

        wait_for_editor(&tx_for_activate, &waiter)
    })
}

fn wait_for_editor(
    tx: &smol::channel::Sender<StreamEvent>,
    waiter: &super::stream_event::UiWaiter,
) -> Result<(), String> {
    let (lock, cvar) = &**waiter;
    let mut result = lock
        .lock()
        .map_err(|_| "Editor reply lock poisoned".to_string())?;
    loop {
        if let Some(result) = result.take() {
            return result;
        }
        if tx.is_closed() {
            return Err("Chat ended while the tool was waiting for the editor.".into());
        }
        (result, _) = cvar
            .wait_timeout(result, std::time::Duration::from_millis(250))
            .map_err(|_| "Editor reply lock poisoned".to_string())?;
    }
}

/// Executor used by the `spawn_subagent` tool: runs a bounded tool-calling loop
/// against `provider` with a filtered tool set and returns its transcript.
fn subagent_executor(
    registry: ToolRegistry,
    provider_for_subagent: Arc<dyn ChatProvider>,
    default_subagent_model: String,
) -> agent_chat_tools::SubagentExecutorRequest {
    Arc::new(
        move |req: agent_chat_tools::SubagentLlmRequest,
              on_progress: &dyn Fn(agent_chat_tools::SubagentProgress)| {
            let model_used = req
                .model
                .clone()
                .filter(|m| !m.trim().is_empty())
                .unwrap_or_else(|| default_subagent_model.clone());

            let instructions = req.instructions.unwrap_or_default();

            // Build tool list for sub-agent. A subagent runs on a worker thread with
            // no UI, so it cannot show approval cards: only tools marked read-only
            // are offered to it (as in plan mode), minus the recursive and UI-only
            // tools it must never have. This keeps `spawn_subagent` from
            // becoming a back door around the permission layer — anything gated stays
            // with the main agent, which can ask the user.
            let sub_tools: Vec<agent_chat_core::ToolDefinition> = registry
            .definitions()
            .into_iter()
            .filter(|def| {
                !matches!(
                    def.name.as_str(),
                    "spawn_subagent"
                        | "query_running_subagents"
                        | "open_file_in_default_editor"
                        | "activate_open_editor"
                        | "query_open_editors"
                )
                    // Read-only by policy AND not denied by the project's rules: a
                    // deny rule must reach subagents too, or it would be bypassable.
                    && agent_chat_tools::is_read_only(&def.name)
                    &&agent_chat_tools::decide_for(&def.name) != agent_chat_tools::PolicyDecision::Deny
            })
            .filter_map(|def| {
                let params = def.parameters_schema;
                if params.get("type").and_then(|v| v.as_str()) != Some("object") {
                    return None;
                }
                Some(agent_chat_core::ToolDefinition {
                    name: def.name,
                    description: Some(def.description),
                    parameters_json_schema: params,
                })
            })
            .collect();

            let enable_tools = !sub_tools.is_empty();

            let sub_tool_context = agent_chat_tools::make_tool_context(
                req.workspace_root.clone(),
                None,
                agent_chat_tools::PulsarToolExtras {
                    plugin_bridge: None,
                    open_file_request: None,
                    query_open_editors: None,
                    activate_open_editor_request: None,
                    subagent_executor: None,
                },
            );

            let mut current_messages = vec![
            ChatMessage {
                role: ChatRole::System,
                content: format!(
                    "You are an AI assistant completing a specific task.\n\
                                         \n\
                                         TASK NAME: {name}\n\
                                         \n\
                                         TASK: {task}\n\
                                         \n\
                                         INSTRUCTIONS: {instructions}\n\
                                         \n\
                                         WORKSPACE: {workspace}\n\
                                         \n\
                                         Use the available tools to read files, search the codebase, and gather evidence.\n\
                                         Include file paths, line numbers, and direct quotes in your answer.\n\
                                         When you have enough information, write your final answer and stop calling tools.",
                    name = req.name,
                    task = req.task,
                    instructions = instructions,
                    workspace = req.workspace_root.display(),
                ),
                images: Vec::new(),
                tool_call_id: None,
                tool_calls: vec![],
            },
            ChatMessage {
                role: ChatRole::User,
                content: "Complete the task.".to_string(),
                images: Vec::new(),
                tool_call_id: None,
                tool_calls: vec![],
            },
        ];

            let mut all_chunks: Vec<String> = Vec::new();
            let mut last_raw_response = serde_json::Value::Null;
            // Adaptive cap: a generous ceiling, but the loop also stops early when the
            // transcript grows past a character budget so one runaway subagent cannot
            // consume unbounded context or wall-clock time.
            const MAX_SUB_ITERATIONS: u32 = 24;
            const SUBAGENT_CHAR_BUDGET: usize = 120_000;

            for sub_iter in 1..=MAX_SUB_ITERATIONS {
                on_progress(agent_chat_tools::SubagentProgress {
                    iteration: sub_iter,
                    phase: format!("Thinking (iteration {sub_iter})"),
                });

                let sub_request = ChatRequest {
                    model: model_used.clone(),
                    messages: current_messages.clone(),
                    enable_tool_calls: enable_tools,
                    tools: sub_tools.clone(),
                    temperature: Some(0.2),
                    top_p: Some(1.0),
                    max_tokens: Some(4096),
                };

                let mut iter_chunks: Vec<String> = Vec::new();
                let response = provider_for_subagent
                    .chat_streaming(sub_request, &mut |chunk| iter_chunks.push(chunk))
                    .map_err(|e| format!("Sub-agent provider error: {e}"))?;

                all_chunks.extend(iter_chunks.clone());
                last_raw_response = response.raw_response.clone();

                let assistant_text = response
                    .assistant_message
                    .clone()
                    .or_else(|| {
                        if iter_chunks.is_empty() {
                            None
                        } else {
                            Some(iter_chunks.join(""))
                        }
                    })
                    .unwrap_or_default();

                if response.tool_calls.is_empty() {
                    current_messages.push(ChatMessage {
                        role: ChatRole::Assistant,
                        content: assistant_text,
                        images: Vec::new(),
                        tool_call_id: None,
                        tool_calls: vec![],
                    });
                    break;
                }

                // Assistant turn with tool calls
                current_messages.push(ChatMessage {
                    role: ChatRole::Assistant,
                    content: assistant_text,
                    images: Vec::new(),
                    tool_call_id: None,
                    tool_calls: response.tool_calls.clone(),
                });

                let tool_names: Vec<String> =
                    response.tool_calls.iter().map(|c| c.name.clone()).collect();
                on_progress(agent_chat_tools::SubagentProgress {
                    iteration: sub_iter,
                    phase: format!(
                        "Running {} tool(s): {}",
                        tool_names.len(),
                        tool_names.join(", ")
                    ),
                });

                // Execute tools in parallel (sub-agent context), preserving call order.
                // No approval gate applies here, so a call to anything that was not
                // offered is refused rather than run.
                let handles: Vec<_> = response
                    .tool_calls
                    .iter()
                    .map(|call| {
                        let registry = registry.clone();
                        let ctx = sub_tool_context.clone();
                        let name = call.name.clone();
                        let args = call.arguments_json.clone();
                        let offered = sub_tools.iter().any(|tool| tool.name == name);
                        let spec = editor_task_queue::ThreadSpec::new(
                            format!("Subagent tool {name}"),
                            editor_task_queue::ThreadRole::Other,
                        )
                        .owner("agent chat");
                        editor_task_queue::spawn_named(spec, move || {
                            if !offered {
                                return format!(
                                    "Tool error: `{name}` is not available to subagents."
                                );
                            }
                            registry
                                .execute(&name, args, &ctx)
                                .map(|v| v.to_string())
                                .unwrap_or_else(|e| format!("Tool error: {e}"))
                        })
                    })
                    .collect();

                for (call, handle) in response.tool_calls.iter().zip(handles) {
                    let result = handle
                        .join()
                        .unwrap_or_else(|_| "Tool task panicked.".to_string());
                    current_messages.push(ChatMessage {
                        role: ChatRole::Tool,
                        content: result,
                        images: Vec::new(),
                        tool_call_id: Some(call.id.clone()),
                        tool_calls: vec![],
                    });
                }

                // Adaptive stop: once the transcript is large enough that another
                // round would bloat context, finish with what we have rather than
                // burning iterations on diminishing returns.
                let total_chars: usize = current_messages.iter().map(|m| m.content.len()).sum();
                if total_chars > SUBAGENT_CHAR_BUDGET {
                    on_progress(agent_chat_tools::SubagentProgress {
                        iteration: sub_iter,
                        phase: "Context budget reached; finishing with current findings"
                            .to_string(),
                    });
                    break;
                }
            }

            // Extract the final assistant response from the transcript
            let assistant_message = current_messages
                .iter()
                .rev()
                .find(|m| m.role == ChatRole::Assistant && !m.content.is_empty())
                .map(|m| m.content.clone())
                .unwrap_or_default();

            let child_transcript = current_messages
                .iter()
                .map(|m| {
                    let role = match m.role {
                        ChatRole::System => "system",
                        ChatRole::User => "user",
                        ChatRole::Assistant => "assistant",
                        ChatRole::Tool => "tool",
                        ChatRole::AgentEvent => "agent_event",
                    };
                    serde_json::json!({
                        "role": role,
                        "content": m.content,
                    })
                })
                .collect();

            Ok(agent_chat_tools::SubagentLlmResponse {
                provider_id: provider_for_subagent.id().to_string(),
                model_used,
                assistant_message,
                streamed_chunks: all_chunks,
                raw_response: last_raw_response,
                child_transcript,
            })
        },
    )
}

/// A truncated, single-line preview of a call's arguments for the approval card.
fn preview_args(args: &serde_json::Value) -> String {
    let raw = serde_json::to_string(args).unwrap_or_default();
    if raw.chars().count() > 160 {
        format!("{}…", raw.chars().take(160).collect::<String>())
    } else {
        raw
    }
}

/// Block until the UI resolves an approval card. If the chat ends first, deny:
/// a tool nobody can approve must not run.
fn wait_for_approval(
    tx: &smol::channel::Sender<StreamEvent>,
    waiter: &super::stream_event::ApprovalWaiter,
) -> super::stream_event::ApprovalDecision {
    use super::stream_event::ApprovalDecision;
    let (lock, cvar) = &**waiter;
    let Ok(mut guard) = lock.lock() else {
        return ApprovalDecision::Deny;
    };
    loop {
        if let Some(decision) = guard.take() {
            return decision;
        }
        if tx.is_closed() {
            return ApprovalDecision::Deny;
        }
        match cvar.wait_timeout(guard, std::time::Duration::from_millis(250)) {
            Ok((next, _)) => guard = next,
            Err(_) => return ApprovalDecision::Deny,
        }
    }
}

/// Execute tools in parallel and return results in the original call order.
/// Each result is also sent to the UI as it lands.
///
/// The permission gate runs before dispatch: read-only tools go straight out;
/// mutating tools without an allow rule wait for the user's approval card (the
/// worker blocks here while the UI pumps events); denied tools never run and
/// hand the model an error result so it can adapt. The policy judges the real
/// capability — router tools carry it in their arguments (`effective_tool`).
pub(super) fn execute_tool_calls(
    tool_registry: &ToolRegistry,
    tool_context: &agent_chat_tools::ToolContext,
    tx: &smol::channel::Sender<StreamEvent>,
    tool_calls: &[ToolCall],
    mode: super::afk::ChatMode,
) -> Vec<(String, String, String)> {
    use agent_chat_tools::{decide_for, effective_tool, risk_for, PolicyDecision};
    use editor_task_queue::{TaskDescription, TaskDuration};
    use std::sync::{Arc, Condvar, Mutex};

    // Dispatch one approved call on the short pool; its result also goes to the UI.
    let submit = |call: &ToolCall| -> smol::channel::Receiver<String> {
        let name = call.name.clone();
        let id = call.id.clone();
        let args = call.arguments_json.clone();
        let registry = tool_registry.clone();
        let ctx = tool_context.clone();
        let tx = tx.clone();
        let (done, result) = smol::channel::bounded(1);
        let event_id = id.clone();
        let event_name = name.clone();
        // The request runs on the long pool. Use the separate short pool so
        // requests waiting for tools cannot occupy the workers their tools need.
        editor_task_queue::global().submit(
            TaskDescription::new(
                format!("Run chat tool: {name}"),
                "AI chat",
                TaskDuration::Short,
            ),
            move |task| {
                task.set_phase("Executing chat tool");
                if tx.is_closed() {
                    return Err("Chat request ended before the tool started.".into());
                }
                let result = registry
                    .execute(&event_name, args, &ctx)
                    .map_err(|error| error.to_string());
                let subagent = match &result {
                    Ok(value) if event_name == "spawn_subagent" => started_subagent(value),
                    _ => None,
                };
                let tool_result = match &result {
                    Ok(value) => value.to_string(),
                    Err(error) => format!("Tool error: {error}"),
                };
                let result_preview =
                    AgentChatPanel::format_tool_result_preview(&event_name, &tool_result);
                let _ = tx.try_send(StreamEvent::ToolCallResult {
                    id: event_id,
                    subagent,
                    result_preview,
                    result_full: tool_result.clone(),
                    is_error: result.is_err(),
                });
                let _ = done.try_send(tool_result);
                result.map(|_| ())
            },
        );
        result
    };

    /// Where a call ended up before collection: either an immediate outcome or
    /// the receiver of its dispatched task.
    enum Slot {
        Immediate(String),
        Pending(smol::channel::Receiver<String>),
    }

    // Record a call that will not run (denied by rule or by the user) so its
    // card shows the outcome and the model gets an error result.
    let refuse = |call: &ToolCall, message: String| {
        let _ = tx.try_send(StreamEvent::ToolCallResult {
            id: call.id.clone(),
            subagent: None,
            result_preview: message.clone(),
            result_full: message.clone(),
            is_error: true,
        });
        (call.id.clone(), call.name.clone(), Slot::Immediate(message))
    };

    let mut slots: Vec<(String, String, Slot)> = Vec::with_capacity(tool_calls.len());
    for call in tool_calls {
        if tx.is_closed() {
            break;
        }
        if call.name == super::afk::COMPLETE_TASK {
            let outcome = if mode == super::afk::ChatMode::Afk {
                super::afk::completion_summary(call, tool_calls.len())
            } else {
                Err("complete_task is only available in AFK mode.")
            };
            match outcome {
                Ok(summary) => {
                    let result = serde_json::json!({"completed": summary}).to_string();
                    let _ = tx.try_send(StreamEvent::ToolCallResult {
                        id: call.id.clone(),
                        subagent: None,
                        result_preview: summary.into(),
                        result_full: result.clone(),
                        is_error: false,
                    });
                    slots.push((call.id.clone(), call.name.clone(), Slot::Immediate(result)));
                }
                Err(error) => slots.push(refuse(call, error.into())),
            }
            continue;
        }
        let effective = effective_tool(&call.name, &call.arguments_json);
        // Judged by the called name, as the offered list is: a router is not
        // offered in plan mode, whatever it would route to.
        if mode == super::afk::ChatMode::Plan && !agent_chat_tools::is_read_only(&call.name) {
            slots.push(refuse(
                call,
                "Plan mode only permits read-only tools.".into(),
            ));
            continue;
        }
        match decide_for(&effective) {
            PolicyDecision::Deny => {
                slots.push(refuse(
                    call,
                    format!(
                        "Tool `{}` is denied by the project's permission rules; it did not run.",
                        call.name
                    ),
                ));
            }
            PolicyDecision::Ask => {
                let waiter: super::stream_event::ApprovalWaiter =
                    Arc::new((Mutex::new(None), Condvar::new()));
                let sent = tx.try_send(StreamEvent::ToolApprovalRequest {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    args_preview: match call.name.as_str() {
                        "git_commit" => agent_chat_tools::git_commit_preview(&call.arguments_json),
                        "packages_apply" => {
                            agent_chat_tools::packages_apply_preview(&call.arguments_json)
                        }
                        _ => preview_args(&call.arguments_json),
                    },
                    risk_label: risk_for(&effective).label().to_owned(),
                    waiter: waiter.clone(),
                });
                if sent.is_err() {
                    slots.push(refuse(
                        call,
                        "Chat ended while the tool was waiting for approval.".to_string(),
                    ));
                    continue;
                }
                match wait_for_approval(tx, &waiter) {
                    super::stream_event::ApprovalDecision::Deny => {
                        slots.push(refuse(
                            call,
                            format!(
                                "User denied this call to `{}`. Do not retry it; adapt your \
                                 approach or ask the user.",
                                call.name
                            ),
                        ));
                    }
                    decision => {
                        if decision == super::stream_event::ApprovalDecision::AlwaysAllow {
                            // Remember per tool so its next call runs without asking.
                            agent_chat_tools::add_allow_rule(&effective);
                        }
                        slots.push((
                            call.id.clone(),
                            call.name.clone(),
                            Slot::Pending(submit(call)),
                        ));
                    }
                }
            }
            PolicyDecision::Allow => {
                slots.push((
                    call.id.clone(),
                    call.name.clone(),
                    Slot::Pending(submit(call)),
                ));
            }
        }
    }

    slots
        .into_iter()
        .map(|(id, name, slot)| {
            let tool_result = match slot {
                Slot::Immediate(text) => text,
                Slot::Pending(receiver) => receiver.recv_blocking().unwrap_or_else(|_| {
                    let error = "Tool task ended before returning a result.".to_string();
                    let _ = tx.try_send(StreamEvent::ToolCallResult {
                        id: id.clone(),
                        subagent: None,
                        result_preview: error.clone(),
                        result_full: error.clone(),
                        is_error: true,
                    });
                    error
                }),
            };
            (id, name, tool_result)
        })
        .collect()
}

fn started_subagent(value: &serde_json::Value) -> Option<StartedSubagent> {
    let id = value.get("subagent_id")?.as_str()?.to_string();
    if id.is_empty() {
        return None;
    }
    Some(StartedSubagent {
        id,
        name: value
            .get("name")
            .and_then(|name| name.as_str())
            .unwrap_or("Subagent")
            .to_string(),
        task: value
            .get("task")
            .and_then(|task| task.as_str())
            .unwrap_or("Subagent task")
            .to_string(),
        created_at_ms: value.get("created_at_ms").and_then(|time| time.as_u64()),
    })
}

#[cfg(test)]
mod tests {
    use super::super::afk::ChatMode;
    use super::super::stream_event::{ApprovalDecision, StreamEvent};
    use super::execute_tool_calls;
    use agent_chat_core::ToolCall;

    fn call(name: &str, args: serde_json::Value) -> ToolCall {
        ToolCall {
            id: name.to_string(),
            name: name.to_string(),
            arguments_json: args,
        }
    }

    #[test]
    fn plan_mode_refuses_calls_that_were_not_offered() {
        let (tx, _rx) = smol::channel::unbounded();
        let calls = [
            call("git_commit", serde_json::json!({"message": "m"})),
            call("level_editor_spawn_object", serde_json::json!({})),
            call(
                "call_plugin_tool",
                serde_json::json!({"tool_name": "level_editor_list_objects"}),
            ),
        ];
        let results = execute_tool_calls(
            &agent_chat_tools::build_default_registry(),
            &agent_chat_tools::ToolContext::default(),
            &tx,
            &calls,
            ChatMode::Plan,
        );
        assert_eq!(results.len(), 3);
        for (_, name, result) in results {
            assert_eq!(result, "Plan mode only permits read-only tools.", "{name}");
        }
    }

    #[test]
    fn git_commit_asks_in_agent_and_afk_modes() {
        for mode in [ChatMode::Agent, ChatMode::Afk] {
            let (tx, rx) = smol::channel::unbounded();
            let user = std::thread::spawn(move || loop {
                let event = rx.recv_blocking().expect("an approval request");
                if let StreamEvent::ToolApprovalRequest { name, waiter, .. } = event {
                    let (lock, cvar) = &*waiter;
                    *lock.lock().unwrap() = Some(ApprovalDecision::Deny);
                    cvar.notify_all();
                    return name;
                }
            });
            let results = execute_tool_calls(
                &agent_chat_tools::build_default_registry(),
                &agent_chat_tools::ToolContext::default(),
                &tx,
                &[call("git_commit", serde_json::json!({"message": "m"}))],
                mode,
            );
            assert_eq!(user.join().unwrap(), "git_commit");
            assert!(results[0].2.contains("User denied"), "{}", results[0].2);
        }
    }
}
