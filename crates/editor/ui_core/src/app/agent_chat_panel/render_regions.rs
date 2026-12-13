//! Region-level render helpers for `AgentChatPanel`.
//!
//! `Render::render` (in `mod.rs`) composes the panel from three regions built
//! here: the top bar (`render_top_bar`: header + config overlay), the scrolling
//! message list (`render_messages_area`, which dispatches each row through
//! `render_display_row` to the per-variant renderers in `render_items.rs`) and
//! the prompt input area (`render_input_area`).

use super::*;

impl AgentChatPanel {
    /// Header row (provider/model pickers, actions) plus the provider config overlay.
    pub(super) fn render_top_bar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .w_full()
            .debug_selector(|| "agent-chat-toolbar".into())
            .px_4()
            .py(px(11.5))
            .border_b_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().tab_bar)
            .child(self.render_header(cx))
    }

    /// Virtualised message list with scrollbar, viewport measurement and the
    /// jump-to-bottom button.
    pub(super) fn render_messages_area(
        &mut self,
        display_item_sizes: Rc<Vec<gpui::Size<Pixels>>>,
        display_count: usize,
        render_now_ms: u64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !self.show_system_prompt
            && !self.display_items.iter().any(|item| {
                matches!(
                    item,
                    DisplayItem::UserMessage { .. } | DisplayItem::AssistantMessage { .. }
                )
            })
        {
            return v_flex()
                .flex_1()
                .w_full()
                .justify_center()
                .items_center()
                .gap_2()
                .p_6()
                .child(Icon::new(IconName::Bot).size(px(28.)))
                .child(
                    div()
                        .text_size(px(22.))
                        .font_semibold()
                        .child("Start a conversation"),
                )
                .child(
                    div()
                        .text_color(cx.theme().muted_foreground)
                        .text_center()
                        .child("Try a prompt, compare a model, or fork a conversation."),
                )
                .into_any_element();
        }
        div()
            .id("agent-chat-scroll-area")
            .relative()
            .flex_1()
            .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, _, cx| {
                let scrolled_up = match event.delta {
                    ScrollDelta::Pixels(p) => p.y < px(0.0),
                    ScrollDelta::Lines(l) => l.y < 0.0,
                };
                if scrolled_up && this.auto_scroll {
                    this.auto_scroll = false;
                    cx.notify();
                }
            }))
            .child(
                v_virtual_list(
                    cx.entity().clone(),
                    "agent-chat-messages-virtual-list",
                    display_item_sizes,
                    move |this, range: std::ops::Range<usize>, window, cx: &mut Context<Self>| {
                        range
                            .map(|ix| {
                                this.render_display_row(
                                    ix,
                                    display_count,
                                    render_now_ms,
                                    window,
                                    cx,
                                )
                            })
                            .collect::<Vec<_>>()
                    },
                )
                .track_scroll(&self.messages_scroll_handle)
                .size_full(),
            )
            .child(div().absolute().inset_0().child(Scrollbar::vertical(
                &self.messages_scroll_state,
                &self.messages_scroll_handle,
            )))
            .child(
                canvas(
                    {
                        let panel = cx.entity().clone();
                        move |bounds, _, cx| {
                            let h = bounds.size.height;
                            panel.update(cx, |p, cx| {
                                if p.chat_viewport_height != h {
                                    p.chat_viewport_height = h;
                                    cx.notify();
                                }
                            });
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .when(self.render_auto_scroll_safety_net(), |el| {
                el.child(
                    div().absolute().bottom(px(16.0)).right(px(28.0)).child(
                        Button::new("agent-chat-jump-bottom")
                            .icon(IconName::ArrowDown)
                            .xsmall()
                            .primary()
                            .tooltip("Jump to bottom (re-enable auto-scroll)")
                            .on_click(cx.listener(|this, _, _, _cx| {
                                this.jump_to_bottom();
                            })),
                    ),
                )
            })
            .into_any_element()
    }

    /// Render one row of the virtual list; `ix == display_count` is the trailing spacer.
    fn render_display_row(
        &self,
        ix: usize,
        display_count: usize,
        render_now_ms: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if ix == display_count {
            return div().h(px(24.0)).into_any_element();
        }

        let Some(item) = self.display_items.get(ix) else {
            return div().h(px(52.0)).into_any_element();
        };
        if self.hide_display_item(item) {
            return div().h(px(0.)).into_any_element();
        }

        let panel = cx.entity().clone();

        let row = match item {
            DisplayItem::ToolCallGroup {
                calls,
                is_expanded,
                started_at_ms,
                finished_at_ms,
            } => Self::render_tool_call_group_item(
                ix,
                calls,
                *is_expanded,
                *started_at_ms,
                *finished_at_ms,
                render_now_ms,
                panel,
                cx,
            ),
            DisplayItem::CompactionSummary {
                summary,
                is_expanded,
                started_at_ms,
                finished_at_ms,
            } => Self::render_compaction_summary_item(
                ix,
                summary,
                *is_expanded,
                *started_at_ms,
                *finished_at_ms,
                render_now_ms,
                panel,
                cx,
            ),
            DisplayItem::SystemPrompt {
                content,
                is_expanded,
                is_outdated,
            } => {
                Self::render_system_prompt_item(ix, content, *is_expanded, *is_outdated, panel, cx)
            }
            DisplayItem::ThinkingBlock {
                content,
                is_expanded,
                is_done,
                started_at_ms,
                finished_at_ms,
            } => Self::render_thinking_block_item(
                ix,
                content,
                *is_expanded,
                *is_done,
                *started_at_ms,
                *finished_at_ms,
                render_now_ms,
                panel,
                cx,
            ),
            DisplayItem::SubagentInvocation {
                subagent_id: _,
                name,
                task,
                steps,
                is_expanded,
                status,
                started_at_ms,
                finished_at_ms,
            } => Self::render_subagent_invocation_item(
                ix,
                name,
                task,
                steps,
                *is_expanded,
                *status,
                *started_at_ms,
                *finished_at_ms,
                render_now_ms,
                panel,
                cx,
            ),
            DisplayItem::UserMessage {
                content,
                message_index,
            }
            | DisplayItem::AssistantMessage {
                content,
                message_index,
                ..
            } => {
                let is_user = matches!(item, DisplayItem::UserMessage { .. });
                let is_streaming = matches!(
                    item,
                    DisplayItem::AssistantMessage {
                        is_streaming: true,
                        ..
                    }
                );
                self.render_message_item(
                    ix,
                    display_count,
                    is_user,
                    is_streaming,
                    content,
                    *message_index,
                    panel,
                    window,
                    cx,
                )
            }
        };
        let is_message = matches!(
            item,
            DisplayItem::UserMessage { .. } | DisplayItem::AssistantMessage { .. }
        );
        div()
            .w_full()
            .px(px(if self.panel_width < px(492.) {
                12.
            } else {
                24.
            }))
            .when(ix == self.first_visible_item(), |el| el.pt(px(30.)))
            .child(
                div()
                    .w_full()
                    .max_w(px(692.))
                    .mx_auto()
                    .when(!is_message, |el| el.pl(px(42.)))
                    .child(row),
            )
            .into_any_element()
    }

    /// Prompt text input with send/stop buttons and the queued-subagent indicator.
    pub(super) fn render_input_area(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let queued = self.pending_subagent_events.len();
        let compact = self.panel_width < px(492.);
        let in_flight = self.is_request_in_flight;
        let model_status = self.saved_chat_model_status();
        let focused = self
            .prompt_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let empty = self
            .prompt_input
            .read(cx)
            .text()
            .to_string()
            .trim()
            .is_empty();
        v_flex()
            .w_full()
            .flex_none()
            .items_center()
            .px(px(if compact { 12. } else { 24. }))
            .pt(px(12.))
            .pb(px(14.))
            .bg(theme.background)
            .border_t_1()
            .border_color(theme.border)
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(692.))
                    .gap(px(7.))
                    .child(
                        v_flex()
                            .id("agent-chat-composer")
                            .debug_selector(|| "agent-chat-composer".into())
                            .w_full()
                            .rounded(theme.radius_lg)
                            .border_1()
                            .border_color(if focused { theme.ring } else { theme.input })
                            .child(
                                TextInput::new(&self.prompt_input)
                                    .w_full()
                                    .min_h(px(61.))
                                    .appearance(false)
                                    .bordered(false)
                                    .focus_bordered(false),
                            )
                            .child(
                                h_flex()
                                    .w_full()
                                    .gap_2()
                                    .px_2()
                                    .pb_2()
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child("Shift+Enter for a new line"),
                                    )
                                    .when(in_flight, |el| {
                                        el.child(
                                            Button::new("agent-chat-stop")
                                                .label("Stop")
                                                .tooltip("Stop generation")
                                                .on_click(cx.listener(|this, _, _, _cx| {
                                                    if let Some(tx) = this.cancel_tx.take() {
                                                        let _ = tx.try_send(());
                                                    }
                                                })),
                                        )
                                    })
                                    .child(
                                        Button::new("agent-chat-send")
                                            .primary()
                                            .icon(IconName::Send)
                                            .label("Send")
                                            .disabled(in_flight || empty || model_status.is_some())
                                            .tooltip("Send message (Enter)")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.send_prompt(window, cx)
                                            })),
                                    ),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .gap_2()
                            .justify_between()
                            .child(div().text_xs().text_color(theme.muted_foreground).child(
                                if queued > 0 {
                                    format!("{queued} subagents queued")
                                } else if in_flight {
                                    "Generating…".into()
                                } else {
                                    model_status.unwrap_or("Ready").into()
                                },
                            ))
                            .child(
                                Button::new("agent-chat-export")
                                    .small()
                                    .label("Export thread")
                                    .on_click(
                                        cx.listener(|this, _, _, _| this.export_current_chat()),
                                    ),
                            ),
                    ),
            )
    }
}
