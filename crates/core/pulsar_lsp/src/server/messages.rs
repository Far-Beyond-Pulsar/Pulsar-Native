//! What the entity does with what its thread tells it, and on each tick.

use serde_json::json;

use crate::diagnostics::DiagnosticSource;
use crate::edit::{apply_workspace_edit_in_app, WorkspaceEdit};

use super::*;

impl LanguageServer {
    pub(super) fn on_tick(&mut self, generation: u64, cx: &mut Context<Self>) {
        if generation != self.generation {
            return;
        }
        let mut events = self.session.tick(Instant::now());
        if matches!(self.session.status(), ServerStatus::Starting) {
            if let Some(started) = self.started_at {
                if started.elapsed() > START_CAP {
                    self.kill_process();
                    events.extend(self.session.failed(format!(
                        "{} did not start within {} seconds",
                        self.spec.display_name,
                        START_CAP.as_secs()
                    )));
                }
            }
        }
        if !events.is_empty() {
            self.emit_all(events, cx);
        }
    }

    pub(super) fn on_message(&mut self, generation: u64, message: Msg, cx: &mut Context<Self>) {
        if generation != self.generation {
            return;
        }
        let now = Instant::now();
        match message {
            Msg::ConfigChanged => self.config_changed = true,
            Msg::Detail(text) => {
                self.detail = text.clone();
                let events = self.session.starting_detail(&text);
                self.emit_all(events, cx);
            }
            Msg::Spawned(connection) => {
                connection.set_trace(self.settings.trace);
                self.connection = Some(connection);
            }
            Msg::Initialized { capabilities } => {
                self.triggers = capabilities
                    .pointer("/completionProvider/triggerCharacters")
                    .and_then(Value::as_array)
                    .map(|chars| {
                        chars
                            .iter()
                            .filter_map(|c| c.as_str()?.chars().next())
                            .collect()
                    })
                    .unwrap_or_default();
                self.capabilities = capabilities;
                let events = self.session.initialized(now);
                // The session is initialized now: announce what editors
                // opened while it started.
                let flushed = self
                    .documents
                    .lock()
                    .map(|mut docs| docs.flush())
                    .unwrap_or_default();
                self.send_all(flushed);
                if self.settings.trace != TraceLevel::Off {
                    let _ = self.notify(
                        "$/setTrace",
                        json!({ "value": self.settings.trace.as_str() }),
                    );
                }
                self.emit_all(events, cx);
            }
            Msg::Failed(error) => {
                self.kill_process();
                let events = self.session.failed(error);
                self.emit_all(events, cx);
            }
            Msg::Missing(message) => {
                self.kill_process();
                let events = self.session.missing(message);
                self.emit_all(events, cx);
            }
            Msg::Progress {
                token,
                kind,
                title,
                message,
                percentage,
            } => {
                let events = self.session.progress(
                    &token,
                    kind,
                    title.as_deref(),
                    message.as_deref(),
                    percentage,
                    now,
                );
                self.emit_all(events, cx);
            }
            Msg::Signal(signal) => {
                let events = self.session.signal(signal);
                self.emit_all(events, cx);
            }
            Msg::Diagnostics { path, diagnostics } => {
                let source = DiagnosticSource::Server(self.id.clone());
                self.diagnostics
                    .update(cx, |store, cx| store.set(source, &path, diagnostics, cx));
            }
            Msg::ApplyEdit { id, params } => {
                let outcome = match params
                    .get("edit")
                    .ok_or_else(|| "workspace/applyEdit without an edit".to_string())
                    .and_then(WorkspaceEdit::from_value)
                    .and_then(|edit| apply_workspace_edit_in_app(&edit, cx))
                {
                    Ok(_) => json!({ "applied": true }),
                    Err(reason) => {
                        tracing::warn!(
                            "[{}] workspace/applyEdit refused: {reason}",
                            self.id.server
                        );
                        json!({ "applied": false, "failureReason": reason })
                    }
                };
                if let Some(connection) = &self.connection {
                    let _ = connection.respond(&id, Ok(outcome));
                }
            }
            Msg::Exited(how) => {
                self.child.lock().ok().and_then(|mut slot| slot.take());
                self.connection = None;
                if self.session.status().is_running() {
                    let was_serving = self.is_initialized();
                    let events = self.session.exited(&how);
                    self.emit_all(events, cx);
                    // One that never got through its handshake would only
                    // fail the same way again.
                    if was_serving {
                        self.restart_after_crash(now, cx);
                    }
                }
            }
        }
    }

    fn restart_after_crash(&mut self, now: Instant, cx: &mut Context<Self>) {
        self.crashes
            .retain(|crash| now.duration_since(*crash) < CRASH_WINDOW);
        self.crashes.push(now);
        if self.crashes.len() > MAX_RESTARTS {
            return;
        }
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RESTART_DELAY).await;
            let _ = this.update(cx, |this, cx| {
                // Unless someone stopped or started it meanwhile.
                if this.generation == generation {
                    this.start(cx);
                }
            });
        })
        .detach();
    }
}
