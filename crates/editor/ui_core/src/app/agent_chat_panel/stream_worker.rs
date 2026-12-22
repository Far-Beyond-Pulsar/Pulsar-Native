//! The agentic loop that runs on the provider worker thread.
//!
//! Owns [`WorkerContext`] (everything the thread needs, passed explicitly
//! instead of captured by a giant closure) and [`run_agent_loop`]. Agent and
//! Plan have a round limit. AFK re-prompts until the completion tool runs. Events go to the UI through the channel in the
//! context; the terminal `Finished` event is sent exactly once via
//! [`send_finished_once`], using a completion flag that the UI also sets on timeout.
//! Entry point: [`run_agent_loop`], called by a blocking editor task.

use super::afk;
use super::request_prep::insert_compaction_summary;
use super::stream_event::StreamEvent;
use super::stream_tools::{execute_tool_calls, make_agent_tool_context};
use super::think_parser::{ThinkEvent, ThinkParser};
use super::*;
use agent_chat_core::{ChatRequest, ChatResponse};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};

/// Hard cap on provider round-trips for a single user prompt.
pub(super) const MAX_ITERATIONS: u32 = 50;

impl From<ThinkEvent> for StreamEvent {
    fn from(event: ThinkEvent) -> Self {
        match event {
            ThinkEvent::Chunk(text) => StreamEvent::Chunk(text),
            ThinkEvent::ThinkingStarted => StreamEvent::ThinkingStarted,
            ThinkEvent::ThinkingChunk(text) => StreamEvent::ThinkingChunk(text),
            ThinkEvent::ThinkingDone => StreamEvent::ThinkingDone,
        }
    }
}

/// Everything the worker thread needs; moved into the thread as one value.
pub(super) struct WorkerContext {
    pub(super) provider: Arc<dyn ChatProvider>,
    /// The first request; later iterations reuse its model, tools and sampling.
    pub(super) request: ChatRequest,
    pub(super) token: String,
    pub(super) compact_model: String,
    /// Character budget that triggers in-loop compaction.
    pub(super) context_budget: usize,
    pub(super) tool_registry: ToolRegistry,
    pub(super) plugin_bridge: Option<Arc<RwLock<plugin_manager::PluginToolBridge>>>,
    pub(super) project: Option<PathBuf>,
    pub(super) chat_id: String,
    pub(super) mode: afk::ChatMode,
    pub(super) images_shown: Arc<std::sync::atomic::AtomicUsize>,
    pub(super) tx: smol::channel::Sender<StreamEvent>,
    /// The UI sends `()` here to abort the request.
    pub(super) cancel_rx: smol::channel::Receiver<()>,
    /// Set by whoever sends `Finished` first (worker or watchdog).
    pub(super) completion_sent: Arc<AtomicBool>,
}

/// Send `StreamEvent::Finished(result)` unless a `Finished` was already sent.
/// The atomic swap makes this exactly-once across the worker and the watchdog.
/// Returns whether this call sent the event.
pub(super) fn send_finished_once(
    completion_sent: &AtomicBool,
    tx: &smol::channel::Sender<StreamEvent>,
    result: Result<ChatResponse, String>,
) -> bool {
    if !completion_sent.swap(true, Ordering::SeqCst) {
        let _ = tx.try_send(StreamEvent::Finished(result));
        true
    } else {
        false
    }
}

/// Decide whether the loop must stop before starting iteration number
/// `iteration` (0-based count of rounds already started). Returns the error
/// text for `Finished` when it must: cancellation wins over the iteration cap.
pub(super) fn loop_stop_reason(
    cancel_rx: &smol::channel::Receiver<()>,
    iteration: u32,
) -> Option<String> {
    // Check for user cancellation between iterations.
    if cancel_rx.try_recv().is_ok() || cancel_rx.is_closed() {
        return Some("Request cancelled.".to_string());
    }

    if iteration >= MAX_ITERATIONS {
        tracing::error!("[agent_chat] max iterations ({MAX_ITERATIONS}) reached");
        // Treat hitting the limit as a clean finish so the UI isn't left hanging.
        return Some(format!("Reached the {MAX_ITERATIONS}-iteration limit."));
    }
    None
}

/// Run the agent loop to completion on the editor worker.
pub(super) fn run_agent_loop(
    ctx: WorkerContext,
    task: &editor_task_queue::TaskContext,
) -> Result<(), String> {
    let afk = ctx.mode == afk::ChatMode::Afk;
    let mut current_messages = ctx.request.messages.clone();
    let mut iteration = 0u32;
    let mut reprompt = false;
    let mut retries = 0u64;

    loop {
        if ctx.completion_sent.load(Ordering::SeqCst) || ctx.tx.is_closed() {
            return Err("Chat request ended before the provider finished.".to_string());
        }
        if afk && engine_state::get_project_path().map(PathBuf::from) != ctx.project {
            let reason = "The project changed while AFK was running.".to_string();
            send_finished_once(&ctx.completion_sent, &ctx.tx, Err(reason.clone()));
            return Err(reason);
        }
        let capped_iteration = if afk { 0 } else { iteration };
        if let Some(reason) = loop_stop_reason(&ctx.cancel_rx, capped_iteration).or_else(|| {
            task.is_cancelled()
                .then(|| "Request cancelled.".to_string())
        }) {
            if capped_iteration < MAX_ITERATIONS {
                task.mark_cancelled();
            }
            send_finished_once(&ctx.completion_sent, &ctx.tx, Err(reason.clone()));
            return Err(reason);
        }
        iteration = iteration.saturating_add(1);
        let mut messages = current_messages.clone();
        if std::mem::take(&mut reprompt) {
            messages.push(text_message(ChatRole::User, afk::REPROMPT.into()));
        }

        let current_request = ChatRequest {
            model: ctx.request.model.clone(),
            messages,
            enable_tool_calls: ctx.request.enable_tool_calls,
            tools: ctx.request.tools.clone(),
            temperature: ctx.request.temperature,
            top_p: ctx.request.top_p,
            max_tokens: ctx.request.max_tokens,
        };

        task.set_phase("Streaming provider response");
        let result = stream_one_response(&ctx, current_request);
        if ctx.completion_sent.load(Ordering::SeqCst) || ctx.tx.is_closed() {
            return Err("Chat request ended before the provider finished.".to_string());
        }

        if afk && engine_state::get_project_path().map(PathBuf::from) != ctx.project {
            let reason = "The project changed while AFK was running.".to_string();
            send_finished_once(&ctx.completion_sent, &ctx.tx, Err(reason.clone()));
            return Err(reason);
        }
        if let Some(reason) = loop_stop_reason(&ctx.cancel_rx, 0).or_else(|| {
            task.is_cancelled()
                .then(|| "Request cancelled.".to_string())
        }) {
            send_finished_once(&ctx.completion_sent, &ctx.tx, Err(reason.clone()));
            return Err(reason);
        }
        match result {
            Ok(response) => {
                if !response.tool_calls.is_empty() {
                    task.set_phase("Running chat tools");
                    if let Some(summary) =
                        run_tool_round(&ctx, &mut current_messages, &response, &ctx.request.model)
                    {
                        let _ = ctx.tx.try_send(StreamEvent::Chunk(summary));
                        send_finished_once(&ctx.completion_sent, &ctx.tx, Ok(response));
                        return Ok(());
                    }
                    task.set_phase("Checking chat context budget");
                    compact_if_over_budget(&ctx, &mut current_messages);
                } else if afk {
                    if let Some(text) = response
                        .assistant_message
                        .filter(|text| !text.trim().is_empty())
                    {
                        current_messages.push(text_message(ChatRole::Assistant, text));
                    }
                    retries = retries.saturating_add(1);
                    let _ = ctx.tx.try_send(StreamEvent::AfkRetry(retries));
                    reprompt = true;
                    task.set_phase("Waiting to re-prompt in AFK mode");
                    let cancelled = smol::block_on(smol::future::or(
                        async {
                            let _ = ctx.cancel_rx.recv().await;
                            true
                        },
                        async {
                            smol::Timer::after(std::time::Duration::from_millis(1800)).await;
                            false
                        },
                    ));
                    if cancelled {
                        task.mark_cancelled();
                        let reason = "Request cancelled.".to_string();
                        send_finished_once(&ctx.completion_sent, &ctx.tx, Err(reason.clone()));
                        return Err(reason);
                    }
                    compact_if_over_budget(&ctx, &mut current_messages);
                } else {
                    send_finished_once(&ctx.completion_sent, &ctx.tx, Ok(response));
                    return Ok(());
                }
            }
            Err(err) => {
                tracing::error!("[agent_chat] provider error (iter {iteration}): {err}");
                send_finished_once(&ctx.completion_sent, &ctx.tx, Err(err.clone()));
                return Err(err);
            }
        }
    }
}

fn text_message(role: ChatRole, content: String) -> ChatMessage {
    ChatMessage {
        role,
        content,
        images: Vec::new(),
        tool_call_id: None,
        tool_calls: vec![],
    }
}

/// Stream one provider response, forwarding parsed prose/thinking events to
/// the UI as they arrive and flushing buffered text when the stream ends.
fn stream_one_response(ctx: &WorkerContext, request: ChatRequest) -> Result<ChatResponse, String> {
    let mut parser = ThinkParser::new(Instant::now());
    let mut forward = |event: ThinkEvent| {
        let _ = ctx.tx.try_send(event.into());
    };

    let result = ctx
        .provider
        .chat_streaming(request, &mut |chunk: String| {
            parser.push_chunk(&chunk, Instant::now(), &mut forward)
        })
        .map_err(|err| err.to_string());

    parser.finish(&mut forward);
    result
}

/// Handle a response that requested tools: record the assistant turn, tell the
/// UI, run the tools concurrently and append their results to the history.
fn run_tool_round(
    ctx: &WorkerContext,
    current_messages: &mut Vec<ChatMessage>,
    response: &ChatResponse,
    model: &str,
) -> Option<String> {
    let assistant_text = response.assistant_message.clone().unwrap_or_default();
    current_messages.push(ChatMessage {
        role: ChatRole::Assistant,
        content: assistant_text,
        images: Vec::new(),
        tool_call_id: None,
        tool_calls: response.tool_calls.clone(),
    });

    // Tell the UI to render a collapsed tool-call block.
    let _ = ctx
        .tx
        .try_send(StreamEvent::ToolCallGroup(response.tool_calls.clone()));

    // Create tool context for execution
    let mut tool_context = if response
        .tool_calls
        .iter()
        .all(|call| call.name == afk::COMPLETE_TASK)
    {
        agent_chat_tools::ToolContext::new()
    } else {
        make_agent_tool_context(
            &ctx.tx,
            &ctx.tool_registry,
            ctx.plugin_bridge.clone(),
            ctx.project.clone().unwrap_or_else(|| PathBuf::from(".")),
            &ctx.provider,
            model.to_string(),
        )
    };

    if let Some(project) = &ctx.project {
        let tx = ctx.tx.clone();
        let images_shown = ctx.images_shown.clone();
        agent_chat_tools::ChatFiles {
            project: project.clone(),
            chat: ctx.chat_id.clone(),
            show_image: Arc::new(move |image| {
                if images_shown.fetch_add(1, Ordering::Relaxed)
                    >= agent_chat_core::ChatImage::MAX_PER_MESSAGE
                {
                    return Err("A reply can contain up to four images.".into());
                }
                tx.try_send(StreamEvent::AssistantImage(image))
                    .map_err(|error| error.to_string())
            }),
        }
        .attach(&mut tool_context);
    }

    let all_results = execute_tool_calls(
        &ctx.tool_registry,
        &tool_context,
        &ctx.tx,
        &response.tool_calls,
        ctx.mode,
    );

    let mut completion = None;
    for (tool_call_id, tool_name, tool_result) in all_results {
        if ctx.mode == afk::ChatMode::Afk && tool_name == afk::COMPLETE_TASK {
            if let Ok(result) = serde_json::from_str::<serde_json::Value>(&tool_result) {
                completion = result
                    .get("completed")
                    .and_then(|value| value.as_str())
                    .map(str::to_owned);
            }
        }
        current_messages.push(ChatMessage {
            role: ChatRole::Tool,
            content: tool_result,
            images: Vec::new(),
            tool_call_id: Some(tool_call_id),
            tool_calls: vec![],
        });
    }
    completion
}

/// Compact `current_messages` if tool results pushed us over budget.
fn compact_if_over_budget(ctx: &WorkerContext, current_messages: &mut Vec<ChatMessage>) {
    let total_chars: usize = current_messages.iter().map(|m| m.content.len()).sum();
    if total_chars > ctx.context_budget {
        let (mut compacted, dropped_opt) = super::prompt_ranking::compact_messages(
            std::mem::take(current_messages),
            ctx.context_budget,
            AgentChatPanel::COMPACTION_SUMMARY_CHAR_BUDGET,
        );
        if let Some(dropped) = dropped_opt {
            let summary = AgentChatPanel::ai_summarize_dropped(
                &dropped,
                &ctx.provider,
                &ctx.compact_model,
                &ctx.token,
            );
            insert_compaction_summary(&mut compacted, &summary);
            let _ = ctx.tx.try_send(StreamEvent::ContextCompacted(summary));
        }
        *current_messages = compacted;
    }
}

#[cfg(test)]
mod tests {
    use super::{loop_stop_reason, send_finished_once, StreamEvent, ThinkEvent, MAX_ITERATIONS};
    use std::sync::atomic::AtomicBool;

    fn finished_count(rx: &smol::channel::Receiver<StreamEvent>) -> usize {
        let mut n = 0;
        while let Ok(event) = rx.try_recv() {
            if matches!(event, StreamEvent::Finished(_)) {
                n += 1;
            }
        }
        n
    }

    #[test]
    fn finished_is_sent_exactly_once() {
        let (tx, rx) = smol::channel::unbounded::<StreamEvent>();
        let flag = AtomicBool::new(false);
        assert!(send_finished_once(&flag, &tx, Err("first".into())));
        assert!(!send_finished_once(&flag, &tx, Err("second".into())));
        assert!(!send_finished_once(&flag, &tx, Err("third".into())));
        match rx.try_recv() {
            Ok(StreamEvent::Finished(Err(msg))) => assert_eq!(msg, "first"),
            _ => panic!("expected the first Finished event"),
        }
        assert_eq!(finished_count(&rx), 0);
    }

    #[test]
    fn finished_is_not_sent_if_flag_already_set() {
        let (tx, rx) = smol::channel::unbounded::<StreamEvent>();
        let flag = AtomicBool::new(true);
        assert!(!send_finished_once(&flag, &tx, Err("late".into())));
        assert_eq!(finished_count(&rx), 0);
    }

    #[test]
    fn loop_continues_without_cancel_below_limit() {
        let (_cancel_tx, cancel_rx) = smol::channel::bounded::<()>(1);
        assert_eq!(loop_stop_reason(&cancel_rx, 0), None);
        assert_eq!(loop_stop_reason(&cancel_rx, MAX_ITERATIONS - 1), None);
    }

    #[test]
    fn loop_stops_at_iteration_limit() {
        let (_cancel_tx, cancel_rx) = smol::channel::bounded::<()>(1);
        assert_eq!(
            loop_stop_reason(&cancel_rx, MAX_ITERATIONS).as_deref(),
            Some("Reached the 50-iteration limit.")
        );
    }

    #[test]
    fn cancel_is_consumed_and_wins_over_limit() {
        let (cancel_tx, cancel_rx) = smol::channel::bounded::<()>(1);
        cancel_tx.try_send(()).unwrap();
        assert_eq!(
            loop_stop_reason(&cancel_rx, MAX_ITERATIONS).as_deref(),
            Some("Request cancelled.")
        );
        // The signal was consumed, so a later check no longer reports it.
        assert_eq!(loop_stop_reason(&cancel_rx, 0), None);
    }

    #[test]
    fn afk_reprompts_after_plain_text_and_only_finishes_on_completion_tool() {
        use super::{afk, run_agent_loop, ChatRequest, ChatResponse, ChatRole, WorkerContext};
        use agent_chat_core::{ChatProvider, ModelDescriptor, ToolCall};
        use editor_task_queue::TaskDescription;
        use std::sync::{Arc, Mutex};

        #[derive(Default)]
        struct ScriptedProvider(Mutex<Vec<ChatRequest>>);

        impl ChatProvider for ScriptedProvider {
            fn id(&self) -> &str {
                "afk-test"
            }
            fn display_name(&self) -> &str {
                "AFK test provider"
            }
            fn models(&self) -> anyhow::Result<Vec<ModelDescriptor>> {
                Ok(vec![])
            }
            fn chat(&self, request: ChatRequest) -> anyhow::Result<ChatResponse> {
                let mut requests = self.0.lock().unwrap();
                requests.push(request);
                let first = requests.len() == 1;
                Ok(ChatResponse {
                    assistant_message: first.then(|| "I have more to do.".into()),
                    streamed_text_chunks: Vec::new(),
                    tool_calls: if first {
                        vec![]
                    } else {
                        vec![ToolCall {
                            id: "done".into(),
                            name: afk::COMPLETE_TASK.into(),
                            arguments_json: serde_json::json!({"summary": "Work verified.", "verified": true}),
                        }]
                    },
                    finish_reason: None,
                    raw_response: serde_json::Value::Null,
                })
            }
        }

        // The run stops if the open project changes under it.
        let _globals = crate::app::engine_globals();
        let provider = Arc::new(ScriptedProvider::default());
        let (tx, rx) = smol::channel::unbounded();
        let (_cancel_tx, cancel_rx) = smol::channel::bounded(1);
        let ctx = WorkerContext {
            provider: provider.clone(),
            request: ChatRequest {
                model: "test".into(),
                messages: vec![super::text_message(ChatRole::User, "Do the work.".into())],
                enable_tool_calls: true,
                tools: vec![afk::completion_tool()],
                temperature: None,
                top_p: None,
                max_tokens: None,
            },
            token: String::new(),
            compact_model: String::new(),
            context_budget: usize::MAX,
            tool_registry: agent_chat_tools::ToolRegistry::new(),
            plugin_bridge: None,
            project: engine_state::get_project_path().map(std::path::PathBuf::from),
            chat_id: "afk-test".into(),
            mode: afk::ChatMode::Afk,
            images_shown: Default::default(),
            tx,
            cancel_rx,
            completion_sent: Default::default(),
        };
        editor_task_queue::blocking_scope(
            TaskDescription::foreground("Test AFK request", "AI chat"),
            |task| run_agent_loop(ctx, task),
        )
        .unwrap();

        let requests = provider.0.lock().unwrap();
        assert_eq!(requests.len(), 2);
        let reprompt = requests[1].messages.last().unwrap();
        assert_eq!(reprompt.role, ChatRole::User);
        assert_eq!(reprompt.content, afk::REPROMPT);
        let events: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert!(events
            .iter()
            .any(|event| matches!(event, StreamEvent::AfkRetry(1))));
        assert!(events.iter().any(|event| matches!(
            event,
            StreamEvent::ToolCallResult {
                is_error: false,
                ..
            }
        )));
        assert!(matches!(events.last(), Some(StreamEvent::Finished(Ok(_)))));
    }

    #[test]
    fn think_events_map_to_stream_events() {
        assert!(matches!(
            StreamEvent::from(ThinkEvent::Chunk("x".into())),
            StreamEvent::Chunk(t) if t == "x"
        ));
        assert!(matches!(
            StreamEvent::from(ThinkEvent::ThinkingStarted),
            StreamEvent::ThinkingStarted
        ));
        assert!(matches!(
            StreamEvent::from(ThinkEvent::ThinkingChunk("y".into())),
            StreamEvent::ThinkingChunk(t) if t == "y"
        ));
        assert!(matches!(
            StreamEvent::from(ThinkEvent::ThinkingDone),
            StreamEvent::ThinkingDone
        ));
    }
}
