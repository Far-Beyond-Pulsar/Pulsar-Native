//! Region-level render helpers for `AgentChatPanel`.
//!
//! `Render::render` (in `mod.rs`) composes the panel from three regions built
//! here: the top bar (`render_top_bar`: header + config overlay), the scrolling
//! message list (`render_messages_area`, which dispatches each row through
//! `render_display_row` to the per-variant renderers in `render_items.rs`) and
//! the prompt input area (`render_input_area`).

use super::{afk::ChatMode, *};
use rust_i18n::t;
use ui::menu::popup_menu::PopupMenuExt;
use ui::scroll::ScrollHandleOffsetable;
use ui_common::tokens;

impl AgentChatPanel {
    /// Header row (provider/model pickers, actions) plus the provider config overlay.
    pub(super) fn render_top_bar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .w_full()
            .debug_selector(|| "agent-chat-toolbar".into())
            .flex_none()
            .h(px(34.5))
            .px_2()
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
                .child(Icon::new(IconName::Bot).size(tokens::ICON_LARGE))
                .child(
                    div()
                        .text_lg()
                        .font_semibold()
                        .child(t!("AgentChat.StartConversation").to_string()),
                )
                .child(
                    div()
                        .text_color(cx.theme().muted_foreground)
                        .text_center()
                        .child(t!("AgentChat.StartHint").to_string()),
                )
                .into_any_element();
        }
        div()
            .id("agent-chat-scroll-area")
            .relative()
            .flex_1()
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
                .with_scroll_anchoring()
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
                            panel.update(cx, |p, cx| {
                                let scroll = &p.messages_scroll_handle;
                                let distance = scroll.content_size().height + scroll.offset().y
                                    - bounds.size.height;
                                let show_jump = distance > px(100.0);
                                if p.show_jump_to_bottom != show_jump {
                                    p.show_jump_to_bottom = show_jump;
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
            .when(self.show_jump_to_bottom, |el| {
                el.child(
                    div().absolute().bottom(px(16.0)).right(px(28.0)).child(
                        Button::new("agent-chat-jump-bottom")
                            .icon(IconName::ArrowDown)
                            .xsmall()
                            .primary()
                            .tooltip(t!("AgentChat.JumpToBottom"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.messages_scroll_handle.scroll_to_bottom_smooth();
                                cx.notify();
                            })),
                    ),
                )
            })
            .into_any_element()
    }

    /// Render one row, including AFK activity and the trailing spacer.
    fn render_display_row(
        &self,
        ix: usize,
        display_count: usize,
        render_now_ms: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if ix >= display_count {
            if ix == display_count && self.afk_running() {
                let theme = cx.theme();
                let detail = match self.afk_retries {
                    0 => "Agent is working…".to_string(),
                    1 => "Re-prompted once · Waiting for completion tool".to_string(),
                    count => format!("Re-prompted {count} times · Waiting for completion tool"),
                };
                return div()
                    .w_full()
                    .h(super::render::AFK_PROGRESS_HEIGHT)
                    .pl(px(53.))
                    .pr(px(23.))
                    .child(
                        v_flex()
                            .w_full()
                            .h_full()
                            .justify_center()
                            .px_2()
                            .rounded(px(5.))
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.muted)
                            .text_xs()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(t!("AgentChat.AfkMode").to_string()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_color(theme.muted_foreground)
                                    .child(detail),
                            ),
                    )
                    .into_any_element();
            }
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
                self.is_request_in_flight,
                panel,
                cx,
            ),
            DisplayItem::AssistantImage { image } => self.render_chat_image(image, false, cx),
            DisplayItem::ToolApproval {
                id,
                name,
                args_preview,
                risk_label,
                decision,
                started_at_ms,
            } => Self::render_tool_approval_item(
                ix,
                id,
                name,
                args_preview,
                risk_label,
                *decision,
                *started_at_ms,
                // Buttons only while the request is live AND this exact call still
                // has a waiter; a card whose worker already moved on (or was
                // restored from a finished chat) shows its outcome instead of dead
                // buttons that would no-op.
                decision.is_none() && self.pending_tool_approvals.contains_key(id),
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
        let needs_approval = !self.pending_tool_approvals.is_empty();
        let mode = self.mode;
        let panel = cx.entity();
        let compact = self.panel_width < px(492.);
        let in_flight = self.is_request_in_flight;
        let model_status = self.saved_chat_model_status().or_else(|| {
            self.afk_requires_tool_model()
                .then_some("AFK needs a model that supports tool calls.")
        });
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
            .pt_3()
            .pb_3p5()
            .bg(theme.background)
            .border_t_1()
            .border_color(theme.border)
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(692.))
                    .gap_2()
                    .when(needs_approval, |el| {
                        el.child(
                            h_flex()
                                .id("agent-chat-approval-banner")
                                .debug_selector(|| "agent-chat-approval-banner".into())
                                .w_full()
                                .gap_2()
                                .px_2()
                                .py_1()
                                .rounded(px(5.))
                                .border_1()
                                .border_color(theme.warning.opacity(0.35))
                                .bg(theme.warning.opacity(0.08))
                                .text_xs()
                                .text_color(theme.warning)
                                .child(Icon::new(IconName::TriangleAlert).size(tokens::ICON_ROW))
                                .child(t!("AgentChat.WaitingForApproval").to_string()),
                        )
                    })
                    .child(
                        v_flex()
                            .id("agent-chat-composer")
                            .debug_selector(|| "agent-chat-composer".into())
                            .w_full()
                            .rounded(theme.radius_lg)
                            .border_1()
                            .border_color(if focused { theme.ring } else { theme.input })
                            .when(!self.draft_images().is_empty(), |el| {
                                el.child(self.render_image_drafts(cx))
                            })
                            .child(
                                TextInput::new(&self.prompt_input)
                                    .w_full()
                                    .min_h(px(61.))
                                    .appearance(false)
                                    .bordered(false)
                                    .focus_bordered(false),
                            )
                            .children(
                                self.image_status
                                    .clone()
                                    .or_else(|| model_status.map(str::to_owned))
                                    .map(|status| div().px_2().text_xs().child(status)),
                            )
                            .child(
                                h_flex()
                                    .w_full()
                                    .gap_2()
                                    .px_2()
                                    .pb_2()
                                    .child(
                                        Button::new("agent-chat-attach")
                                            .xsmall()
                                            .ghost()
                                            .min_w(px(25.))
                                            .child(attachment_icon(theme.foreground))
                                            .tooltip(t!("AgentChat.AttachImage"))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.pick_chat_images(cx)
                                            })),
                                    )
                                    .child(
                                        Button::new("agent-chat-mode")
                                            .xsmall()
                                            .label(mode.label())
                                            .icon(IconName::ChevronDown)
                                            .tooltip(mode.description())
                                            .disabled(in_flight)
                                            .popup_menu_with_anchor(
                                                Corner::BottomLeft,
                                                move |mut menu, _, _| {
                                                    for option in ChatMode::ALL {
                                                        let panel = panel.clone();
                                                        let select =
                                                            move |_: &mut Window, cx: &mut App| {
                                                                panel.update(cx, |this, cx| {
                                                                    if !this.is_request_in_flight {
                                                                        this.mode = option;
                                                                        cx.notify();
                                                                    }
                                                                });
                                                            };
                                                        menu = if mode == option {
                                                            menu.menu_handler_with_icon(
                                                                option.label(),
                                                                IconName::Check,
                                                                select,
                                                            )
                                                        } else {
                                                            menu.menu_handler(
                                                                option.label(),
                                                                select,
                                                            )
                                                        };
                                                        menu = menu.label(option.description());
                                                    }
                                                    menu
                                                },
                                            ),
                                    )
                                    .child(div().flex_1())
                                    .when(in_flight, |el| {
                                        el.child(
                                            Button::new("agent-chat-stop")
                                                .xsmall()
                                                .ghost()
                                                .min_w(px(25.))
                                                .child(
                                                    div()
                                                        .size(px(9.))
                                                        .rounded(px(1.))
                                                        .bg(theme.foreground),
                                                )
                                                .tooltip(t!("StatusBar.Stop"))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.stop_request(cx);
                                                })),
                                        )
                                    })
                                    .child(
                                        Button::new("agent-chat-send")
                                            .primary()
                                            .icon(IconName::Send)
                                            .label(t!("AgentChat.Send"))
                                            .disabled(
                                                in_flight
                                                    || self.image_batches != 0
                                                    || (empty && self.draft_images().is_empty())
                                                    || model_status.is_some(),
                                            )
                                            .tooltip(t!("AgentChat.SendTooltip"))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.send_prompt(window, cx)
                                            })),
                                    ),
                            ),
                    ),
            )
    }
}

/// Draw the composer paperclip directly so it is available in every editor build.
fn attachment_icon(color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let at = |x: f32, y: f32| bounds.origin + point(px(x), px(y));
            let mut path = PathBuilder::stroke(px(1.25));
            path.move_to(at(5.6, 8.6));
            path.line_to(at(9.7, 4.5));
            path.cubic_bezier_to(at(12.3, 7.1), at(11.5, 2.7), at(14.1, 5.3));
            path.line_to(at(6.8, 12.6));
            path.cubic_bezier_to(at(2.4, 8.2), at(3.8, 15.6), at(-0.6, 11.2));
            path.line_to(at(8.1, 2.5));
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
            }
        },
    )
    .size(px(15.))
}
