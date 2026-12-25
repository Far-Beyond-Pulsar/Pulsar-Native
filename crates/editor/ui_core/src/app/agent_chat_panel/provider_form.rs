use super::*;
use agent_chat_core::ConfigField;
use editor_task_queue::{TaskDescription, TaskDuration};
use ui::input::InputState;

pub(super) struct ProviderForm {
    pub(super) id: String,
    pub(super) busy: bool,
    fields: Vec<(ConfigField, Entity<InputState>)>,
    error: Option<String>,
}

impl ProviderForm {
    pub(super) fn new(panel: &AgentChatPanel, id: &str, window: &mut Window, cx: &mut App) -> Self {
        let instance = panel
            .provider_instances
            .iter()
            .find(|instance| instance.id == id);
        let mut error = None;
        let values = match instance {
            Some(instance) => panel.saved_instance_values(instance),
            None if panel.provider_states.get(id) == Some(&ProviderState::Template) => {
                Ok(HashMap::new())
            }
            None => crate::custom_providers::load_credentials(id),
        }
        .unwrap_or_else(|failure| {
            error = Some(failure.to_string());
            HashMap::new()
        });
        let fields = panel
            .config_fields_for(id)
            .into_iter()
            .map(|field| {
                let value = if field.key == super::custom_provider_wizard::CONNECTION_NAME_KEY {
                    instance.map(|saved| saved.name.clone())
                } else {
                    values.get(field.key).cloned()
                }
                .unwrap_or_default();
                let input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .masked(field.sensitive)
                        .placeholder(field.placeholder.unwrap_or(""))
                        .default_value(value)
                });
                (field, input)
            })
            .collect();
        Self {
            id: id.to_owned(),
            busy: false,
            fields,
            error,
        }
    }
}

impl super::configuration::AiConnections {
    pub(super) fn submit_provider_form(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.setup.as_mut() else {
            return;
        };
        if form.busy {
            return;
        }
        let Some(panel) = self.panel.as_ref().and_then(WeakEntity::upgrade) else {
            return;
        };
        let values = form
            .fields
            .iter()
            .map(|(field, input)| (field.key.to_owned(), input.read(cx).text().to_string()))
            .collect::<HashMap<_, _>>();
        if let Some((field, _)) = form
            .fields
            .iter()
            .find(|(field, _)| field.required && values[field.key].trim().is_empty())
        {
            form.error = Some(format!(
                "Enter {}.",
                pulsar_plugins::translated(field.label)
            ));
            cx.notify();
            return;
        }
        let prepared = match panel.read(cx).prepare_connection(&form.id, values) {
            Ok(prepared) => prepared,
            Err(error) => {
                form.error = Some(error.to_string());
                cx.notify();
                return;
            }
        };
        form.busy = true;
        form.error = None;
        let (tx, rx) = smol::channel::bounded(1);
        editor_task_queue::global().submit(
            TaskDescription::new(
                "Test AI provider connection",
                "AI chat",
                TaskDuration::Short,
            ),
            move |_| {
                let result = prepared
                    .provider
                    .validate_config()
                    .map(|_| prepared)
                    .map_err(|error| error.to_string());
                let outcome = result.as_ref().map(|_| ()).map_err(Clone::clone);
                let _ = tx.try_send(result);
                outcome
            },
        );
        cx.spawn(async move |view, cx| {
            let result = rx
                .recv()
                .await
                .unwrap_or_else(|_| Err("Connection test was interrupted.".into()));
            let _ = cx.update(|cx| {
                let result = result.and_then(|ready| {
                    panel
                        .update(cx, |panel, cx| panel.commit_connection(ready, cx))
                        .map_err(|error| error.to_string())
                });
                view.update(cx, |this, cx| {
                    match result {
                        Ok(id) => {
                            this.view = super::configuration::ProviderView::Connected;
                            this.inspected = Some(id);
                            this.setup = None;
                        }
                        Err(error) => {
                            if let Some(form) = this.setup.as_mut() {
                                form.busy = false;
                                form.error = Some(error);
                            }
                        }
                    }
                    cx.notify();
                })
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn render_provider_form(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let form = self.setup.as_ref()?;
        let theme = cx.theme().clone();
        Some(
            v_flex()
                .w_full()
                .min_w_0()
                .gap_3()
                .p_3()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border)
                .child(div().font_semibold().child("Connection setup"))
                .children(form.fields.iter().map(|(field, input)| {
                    v_flex()
                        .w_full()
                        .gap_1()
                        .child(div().text_sm().child(if field.required {
                            pulsar_plugins::translated(field.label)
                        } else {
                            format!("{} (optional)", pulsar_plugins::translated(field.label))
                        }))
                        .child(TextInput::new(input).w_full().disabled(form.busy))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(pulsar_plugins::translated(field.description)),
                        )
                }))
                .children(form.error.as_ref().map(|error| {
                    div()
                        .text_sm()
                        .text_color(theme.danger)
                        .whitespace_normal()
                        .child(error.clone())
                }))
                .child(
                    h_flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("ai-cancel-setup")
                                .label("Cancel")
                                .disabled(form.busy)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.setup = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("ai-save-connection")
                                .primary()
                                .label(if form.busy {
                                    "Testing…"
                                } else {
                                    "Test and save"
                                })
                                .disabled(form.busy)
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.submit_provider_form(cx)),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }
}
