//! Renderers for the individual rows of the chat virtual list.
//!
//! Each `render_*_item` function turns one [`DisplayItem`] variant into an
//! element: tool-call groups, compaction summaries, the system-prompt card,
//! thinking blocks, subagent invocations and user/assistant message bubbles.
//! They are dispatched from `AgentChatPanel::render_display_row` in
//! `render_regions.rs`. Every row embeds a measuring `canvas` that reports its
//! laid-out height back into `display_item_heights`.

use super::*;
use ui::menu::context_menu::ContextMenuExt as _;
use ui_common::tokens;

#[expect(clippy::too_many_arguments)]
impl AgentChatPanel {
    /// Collapsible card listing the tool calls the model made in one turn.
    pub(super) fn render_tool_call_group_item(
        ix: usize,
        calls: &[ToolCallDisplay],
        is_expanded: bool,
        started_at_ms: u64,
        finished_at_ms: Option<u64>,
        render_now_ms: u64,
        // Whether a request is live right now; restored transcripts show their
        // historical state instead of pretending to still be waiting.
        actionable: bool,
        panel: Entity<Self>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let calls = calls.to_vec();
        let copy_tool_block = calls
            .iter()
            .map(|call| {
                let args = if call.args_full.is_empty() {
                    call.args_preview.clone()
                } else {
                    call.args_full.clone()
                };
                let result = call
                    .result_full
                    .as_deref()
                    .or(call.result_preview.as_deref())
                    .unwrap_or("running\u{2026}");
                format!(
                    "tool: {}\nargs: {}\nresult: {}{}",
                    call.name,
                    args,
                    result,
                    if call.is_error { "\nstatus: error" } else { "" }
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        let group_elapsed = Self::format_elapsed(started_at_ms, finished_at_ms, render_now_ms);
        let tool_names: Vec<String> = calls.iter().map(|c| c.name.clone()).collect();
        let all_done = calls.iter().all(|c| c.result_preview.is_some());
        let has_error = calls.iter().any(|c| c.is_error);

        let accent = if has_error {
            cx.theme().danger
        } else if all_done {
            cx.theme().success
        } else {
            cx.theme().muted_foreground
        };

        let status_icon = if has_error {
            IconName::CircleX
        } else if all_done {
            IconName::CircleCheck
        } else {
            IconName::Loader
        };

        let header_label = if calls.len() == 1 {
            format!("Used tool: {}", tool_names[0])
        } else {
            format!("Used {} tools: {}", calls.len(), tool_names.join(", "))
        };

        div()
            .relative()
            .w_full()
            .min_w_0()
            .px_3()
            .py_1()
            .child(
                canvas(
                    move |bounds, _, cx| {
                        panel.update(cx, |panel, cx| {
                            let measured = bounds.size.height;
                            if panel.display_item_heights.get(&ix).copied() != Some(measured) {
                                panel.display_item_heights.insert(ix, measured);
                                cx.notify();
                            }
                        });
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap_px()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(accent.opacity(0.25))
                    .bg(cx.theme().secondary)
                    .overflow_hidden()
                    .child(
                        h_flex()
                            .id(("tool-call-header", ix))
                            .w_full()
                            .px_3()
                            .py_1p5()
                            .gap_2()
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(DisplayItem::ToolCallGroup { is_expanded, .. }) =
                                    this.display_items.get_mut(ix)
                                {
                                    *is_expanded = !*is_expanded;
                                    this.display_item_heights.remove(&ix);
                                }
                                cx.notify();
                            }))
                            .child(
                                Icon::new(IconName::Terminal)
                                    .size(tokens::ICON_ROW)
                                    .text_color(accent),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(header_label),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground.opacity(0.6))
                                    .font_family(tokens::MONO)
                                    .child(group_elapsed),
                            )
                            .child(
                                Button::new(("tool-call-copy", ix))
                                    .xsmall()
                                    .ghost()
                                    .icon(IconName::Copy)
                                    .tooltip("Copy full tool block")
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                            copy_tool_block.clone(),
                                        ));
                                    })),
                            )
                            .child(
                                Icon::new(status_icon)
                                    .size(tokens::ICON_ROW)
                                    .text_color(accent),
                            )
                            .child(
                                Icon::new(if is_expanded {
                                    IconName::ChevronUp
                                } else {
                                    IconName::ChevronDown
                                })
                                .size(tokens::ICON_ROW)
                                .text_color(cx.theme().muted_foreground.opacity(0.6)),
                            ),
                    )
                    .when(is_expanded, |el| {
                        el.child(
                            v_flex()
                                .w_full()
                                .gap_px()
                                .children(calls.iter().map(|call| {
                                    v_flex()
                                        .w_full()
                                        .px_3()
                                        .py_2()
                                        .gap_1()
                                        .border_t_1()
                                        .border_color(cx.theme().border)
                                        .child(
                                            h_flex()
                                                .gap_2()
                                                .items_center()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .font_semibold()
                                                        .text_color(cx.theme().foreground)
                                                        .child(call.name.clone()),
                                                )
                                                .when(call.is_error, |el| {
                                                    el.child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(cx.theme().danger)
                                                            .child("error"),
                                                    )
                                                }),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_family(tokens::MONO)
                                                .text_color(cx.theme().muted_foreground)
                                                .child(format!("args: {}", call.args_preview)),
                                        )
                                        .when_some(call.result_preview.as_ref(), |el, result| {
                                            el.child(
                                                div()
                                                    .text_xs()
                                                    .font_family(tokens::MONO)
                                                    .text_color(
                                                        cx.theme().muted_foreground.opacity(0.8),
                                                    )
                                                    .child(format!("\u{2192} {result}")),
                                            )
                                        })
                                        .when(call.result_preview.is_none(), |el| {
                                            el.child(
                                                div()
                                                    .text_xs()
                                                    .text_color(
                                                        cx.theme().muted_foreground.opacity(0.5),
                                                    )
                                                    // Only while the request is live; a restored
                                                    // row must not claim to be waiting forever.
                                                    .child(
                                                        if call.awaiting_approval && actionable {
                                                            "waiting for approval\u{2026}"
                                                        } else {
                                                            "running\u{2026}"
                                                        },
                                                    ),
                                            )
                                        })
                                })),
                        )
                    }),
            )
            .into_any_element()
    }

    /// Card for a mutating tool call waiting for the user's approval — or its
    /// resolved badge once decided. Pending cards carry Approve / Always allow /
    /// Deny; a card restored after the request ended shows "no longer waiting"
    /// instead of dead buttons. Styled like the tool-call group card so it reads
    /// as part of the same conversation, with the warning accent while pending.
    #[expect(clippy::too_many_arguments)]
    pub(super) fn render_tool_approval_item(
        ix: usize,
        id: &str,
        name: &str,
        args_preview: &str,
        risk_label: &str,
        decision: Option<ToolApprovalDecision>,
        _started_at_ms: u64,
        actionable: bool,
        panel: Entity<Self>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use super::stream_event::ApprovalDecision;

        let (accent, icon, headline) = match decision {
            Some(ToolApprovalDecision::Approved) => {
                (cx.theme().success, IconName::CircleCheck, "Approved")
            }
            Some(ToolApprovalDecision::AlwaysAllowed) => (
                cx.theme().success,
                IconName::CircleCheck,
                "Always allowed — future calls run automatically",
            ),
            Some(ToolApprovalDecision::Denied) => (cx.theme().danger, IconName::CircleX, "Denied"),
            None if actionable => (
                cx.theme().warning,
                IconName::TriangleAlert,
                "Approval needed",
            ),
            None => (
                cx.theme().muted_foreground,
                IconName::TriangleAlert,
                "No longer waiting",
            ),
        };

        let approve_id = id.to_owned();
        let always_id = id.to_owned();
        let deny_id = id.to_owned();

        div()
            .relative()
            .w_full()
            .min_w_0()
            .px_3()
            .py_1()
            .child(
                canvas(
                    move |bounds, _, cx| {
                        panel.update(cx, |panel, cx| {
                            let measured = bounds.size.height;
                            if panel.display_item_heights.get(&ix).copied() != Some(measured) {
                                panel.display_item_heights.insert(ix, measured);
                                cx.notify();
                            }
                        });
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap_px()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(accent.opacity(if actionable { 0.5 } else { 0.25 }))
                    .bg(cx.theme().secondary)
                    .overflow_hidden()
                    // Header: what is happening and why it stopped the turn.
                    .child(
                        h_flex()
                            .w_full()
                            .px_3()
                            .py_1p5()
                            .gap_2()
                            .items_center()
                            .child(Icon::new(icon).size(tokens::ICON_ROW).text_color(accent))
                            .child(
                                div()
                                    .flex_1()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(cx.theme().foreground)
                                    .child(headline),
                            )
                            .child(
                                div()
                                    .px_1p5()
                                    .rounded(px(4.))
                                    .border_1()
                                    .border_color(cx.theme().border)
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(format!("{risk_label} tool")),
                            ),
                    )
                    // Body: the exact call, so approval is informed.
                    .child(
                        v_flex()
                            .w_full()
                            .px_3()
                            .py_2()
                            .gap_1()
                            .border_t_1()
                            .border_color(cx.theme().border)
                            .child(
                                div()
                                    .text_sm()
                                    .font_semibold()
                                    .font_family(tokens::MONO)
                                    .text_color(cx.theme().foreground)
                                    .child(name.to_owned()),
                            )
                            .when(!args_preview.is_empty(), |el| {
                                el.child(
                                    // Scrolls: a commit preview lists every file.
                                    div()
                                        .id(("tool-approval-preview", ix))
                                        .max_h(px(240.0))
                                        .overflow_y_scroll()
                                        .text_xs()
                                        .font_family(tokens::MONO)
                                        .text_color(cx.theme().muted_foreground)
                                        .child(args_preview.to_owned()),
                                )
                            }),
                    )
                    // Actions while pending; nothing once decided.
                    .when(actionable, |el| {
                        el.child(
                            h_flex()
                                .w_full()
                                .gap_2()
                                .px_3()
                                .pb_2()
                                .border_t_1()
                                .border_color(cx.theme().border)
                                .child(
                                    Button::new(("tool-approval-approve", ix))
                                        .primary()
                                        .small()
                                        .label("Approve")
                                        .tooltip("Run this tool call once")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.resolve_tool_approval(
                                                &approve_id,
                                                ApprovalDecision::Approve,
                                                cx,
                                            );
                                        })),
                                )
                                // Not offered for tools that ask every time.
                                .when(!agent_chat_tools::always_asks(name), |row| {
                                    row.child(
                                        Button::new(("tool-approval-always", ix))
                                            .ghost()
                                            .small()
                                            .label("Always allow")
                                            .tooltip("Remember this choice for the tool; future calls run without asking")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.resolve_tool_approval(
                                                    &always_id,
                                                    ApprovalDecision::AlwaysAllow,
                                                    cx,
                                                );
                                            })),
                                    )
                                })
                                .child(
                                    Button::new(("tool-approval-deny", ix))
                                        .ghost()
                                        .small()
                                        .label("Deny")
                                        .tooltip("Refuse this call; the AI sees the denial and adapts")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.resolve_tool_approval(
                                                &deny_id,
                                                ApprovalDecision::Deny,
                                                cx,
                                            );
                                        })),
                                ),
                        )
                    }),
            )
            .into_any_element()
    }

    /// Card shown where older messages were dropped and summarised.
    pub(super) fn render_compaction_summary_item(
        ix: usize,
        summary: &str,
        is_expanded: bool,
        started_at_ms: u64,
        finished_at_ms: Option<u64>,
        render_now_ms: u64,
        panel: Entity<Self>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let summary = summary.to_string();
        let copy_summary = summary.clone();
        let compact_elapsed = Self::format_elapsed(started_at_ms, finished_at_ms, render_now_ms);
        let accent = cx.theme().warning;

        div()
            .relative()
            .w_full()
            .min_w_0()
            .px_3()
            .py_1()
            .child(
                canvas(
                    move |bounds, _, cx| {
                        panel.update(cx, |panel, cx| {
                            let measured = bounds.size.height;
                            if panel.display_item_heights.get(&ix).copied() != Some(measured) {
                                panel.display_item_heights.insert(ix, measured);
                                cx.notify();
                            }
                        });
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(
                v_flex()
                    .w_full()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(accent.opacity(0.3))
                    .bg(cx.theme().secondary)
                    .overflow_hidden()
                    .child(
                        h_flex()
                            .id(("compaction-header", ix))
                            .w_full()
                            .px_3()
                            .py_1p5()
                            .gap_2()
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(DisplayItem::CompactionSummary {
                                    is_expanded, ..
                                }) = this.display_items.get_mut(ix)
                                {
                                    *is_expanded = !*is_expanded;
                                    this.display_item_heights.remove(&ix);
                                }
                                cx.notify();
                            }))
                            .child(
                                Icon::new(IconName::Scissor)
                                    .size(tokens::ICON_ROW)
                                    .text_color(accent),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(
                                        "Context compacted \u{2014} earlier messages summarised",
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(accent.opacity(0.7))
                                    .font_family(tokens::MONO)
                                    .child(compact_elapsed),
                            )
                            .child(
                                Button::new(("compaction-copy", ix))
                                    .xsmall()
                                    .ghost()
                                    .icon(IconName::Copy)
                                    .tooltip("Copy full compacted summary")
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                            copy_summary.clone(),
                                        ));
                                    })),
                            )
                            .child(
                                Icon::new(if is_expanded {
                                    IconName::ChevronUp
                                } else {
                                    IconName::ChevronDown
                                })
                                .size(tokens::ICON_ROW)
                                .text_color(cx.theme().muted_foreground.opacity(0.5)),
                            ),
                    )
                    .when(is_expanded && !summary.is_empty(), |el| {
                        el.child(
                            div()
                                .w_full()
                                .px_3()
                                .py_2()
                                .border_t_1()
                                .border_color(cx.theme().border)
                                .text_xs()
                                .font_family(tokens::MONO)
                                .text_color(cx.theme().muted_foreground)
                                .whitespace_normal()
                                .child(summary),
                        )
                    }),
            )
            .into_any_element()
    }

    /// Collapsible card showing the system prompt, with an update button when stale.
    pub(super) fn render_system_prompt_item(
        ix: usize,
        content: &str,
        is_expanded: bool,
        is_outdated: bool,
        panel: Entity<Self>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let content = content.to_string();
        let copy_content = content.clone();
        let accent = if is_outdated {
            cx.theme().warning
        } else {
            cx.theme().muted_foreground
        };

        div()
            .relative()
            .w_full()
            .min_w_0()
            .px_3()
            .py_1()
            .child(
                canvas(
                    move |bounds, _, cx| {
                        panel.update(cx, |panel, cx| {
                            let measured = bounds.size.height;
                            if panel.display_item_heights.get(&ix).copied() != Some(measured) {
                                panel.display_item_heights.insert(ix, measured);
                                cx.notify();
                            }
                        });
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(
                v_flex()
                    .w_full()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(accent.opacity(0.25))
                    .bg(cx.theme().secondary)
                    .overflow_hidden()
                    .child(
                        h_flex()
                            .id(("system-prompt-header", ix))
                            .w_full()
                            .px_3()
                            .py_1p5()
                            .gap_2()
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(DisplayItem::SystemPrompt { is_expanded, .. }) =
                                    this.display_items.get_mut(ix)
                                {
                                    *is_expanded = !*is_expanded;
                                    this.display_item_heights.remove(&ix);
                                }
                                cx.notify();
                            }))
                            .child(
                                Icon::new(IconName::Settings)
                                    .size(tokens::ICON_ROW)
                                    .text_color(accent),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(cx.theme().muted_foreground)
                                    .child("System Prompt"),
                            )
                            .when(is_outdated, |el| {
                                el.child(
                                    Button::new("system-prompt-update")
                                        .xsmall()
                                        .ghost()
                                        .label("Update")
                                        .tooltip("Replace with current default system prompt")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.apply_system_prompt_update(cx);
                                        })),
                                )
                            })
                            .child(
                                Button::new(("system-prompt-copy", ix))
                                    .xsmall()
                                    .ghost()
                                    .icon(IconName::Copy)
                                    .tooltip("Copy full system prompt")
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                            copy_content.clone(),
                                        ));
                                    })),
                            )
                            .child(
                                Icon::new(if is_expanded {
                                    IconName::ChevronUp
                                } else {
                                    IconName::ChevronDown
                                })
                                .size(tokens::ICON_ROW)
                                .text_color(cx.theme().muted_foreground.opacity(0.6)),
                            ),
                    )
                    .when(is_expanded && !content.is_empty(), |el| {
                        el.child(
                            div()
                                .w_full()
                                .px_3()
                                .py_2()
                                .border_t_1()
                                .border_color(cx.theme().border)
                                .text_xs()
                                .font_family(tokens::MONO)
                                .text_color(cx.theme().muted_foreground)
                                .whitespace_normal()
                                .child(content),
                        )
                    }),
            )
            .into_any_element()
    }

    /// Collapsible card for a `<think>` block (live while the model is thinking).
    pub(super) fn render_thinking_block_item(
        ix: usize,
        content: &str,
        is_expanded: bool,
        is_done: bool,
        started_at_ms: u64,
        finished_at_ms: Option<u64>,
        render_now_ms: u64,
        panel: Entity<Self>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let think_elapsed = Self::format_elapsed(started_at_ms, finished_at_ms, render_now_ms);
        let accent = cx.theme().info;
        let status_icon = if is_done {
            IconName::Brain
        } else {
            IconName::Loader
        };
        let header_label = if is_done {
            "Thought"
        } else {
            "Thinking\u{2026}"
        };

        div()
            .relative()
            .w_full()
            .min_w_0()
            .px_3()
            .py_1()
            .child(
                canvas(
                    move |bounds, _, cx| {
                        panel.update(cx, |panel, cx| {
                            let measured = bounds.size.height;
                            if panel.display_item_heights.get(&ix).copied() != Some(measured) {
                                panel.display_item_heights.insert(ix, measured);
                                cx.notify();
                            }
                        });
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(
                v_flex()
                    .w_full()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(accent.opacity(0.25))
                    .bg(cx.theme().secondary)
                    .overflow_hidden()
                    .child(
                        h_flex()
                            .id(("thinking-header", ix))
                            .w_full()
                            .px_3()
                            .py_1p5()
                            .gap_2()
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(DisplayItem::ThinkingBlock { is_expanded, .. }) =
                                    this.display_items.get_mut(ix)
                                {
                                    *is_expanded = !*is_expanded;
                                    this.display_item_heights.remove(&ix);
                                }
                                cx.notify();
                            }))
                            .child(
                                Icon::new(IconName::Brain)
                                    .size(tokens::ICON_ROW)
                                    .text_color(accent),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(header_label),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(accent.opacity(0.7))
                                    .font_family(tokens::MONO)
                                    .child(think_elapsed),
                            )
                            .child(
                                Button::new(("thinking-copy", ix))
                                    .xsmall()
                                    .ghost()
                                    .icon(IconName::Copy)
                                    .tooltip("Copy full thinking block")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(DisplayItem::ThinkingBlock {
                                            content, ..
                                        }) = this.display_items.get(ix)
                                        {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                content.clone(),
                                            ));
                                        }
                                    })),
                            )
                            .child(
                                Icon::new(status_icon)
                                    .size(tokens::ICON_ROW)
                                    .text_color(accent),
                            )
                            .child(
                                Icon::new(if is_expanded {
                                    IconName::ChevronUp
                                } else {
                                    IconName::ChevronDown
                                })
                                .size(tokens::ICON_ROW)
                                .text_color(cx.theme().muted_foreground.opacity(0.6)),
                            ),
                    )
                    .when(is_expanded && !content.is_empty(), |el| {
                        el.child(
                            div()
                                .w_full()
                                .px_3()
                                .py_2()
                                .border_t_1()
                                .border_color(cx.theme().border)
                                .text_xs()
                                .font_family(tokens::MONO)
                                .text_color(cx.theme().muted_foreground)
                                .whitespace_normal()
                                .child(SharedString::from(content)),
                        )
                    }),
            )
            .into_any_element()
    }

    /// Collapsible card for a subagent run, with its nested steps.
    pub(super) fn render_subagent_invocation_item(
        ix: usize,
        name: &str,
        task: &str,
        steps: &[SubagentStepDisplay],
        is_expanded: bool,
        status: SubagentStepStatus,
        started_at_ms: u64,
        finished_at_ms: Option<u64>,
        render_now_ms: u64,
        panel: Entity<Self>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = name.to_string();
        let task = task.to_string();
        let steps = steps.to_vec();
        let status_val = status;
        let subagent_elapsed = Self::format_elapsed(started_at_ms, finished_at_ms, render_now_ms);

        let accent = match status_val {
            SubagentStepStatus::Error => cx.theme().danger,
            SubagentStepStatus::Success => cx.theme().success,
            SubagentStepStatus::Running => cx.theme().info,
            SubagentStepStatus::Pending => cx.theme().muted_foreground,
        };

        let status_icon = match status_val {
            SubagentStepStatus::Error => IconName::CircleX,
            SubagentStepStatus::Success => IconName::CircleCheck,
            SubagentStepStatus::Running | SubagentStepStatus::Pending => IconName::Loader,
        };

        div()
            .relative()
            .w_full()
            .min_w_0()
            .px_3()
            .py_1()
            .child(
                canvas(
                    move |bounds, _, cx| {
                        panel.update(cx, |panel, cx| {
                            let measured = bounds.size.height;
                            if panel.display_item_heights.get(&ix).copied() != Some(measured) {
                                panel.display_item_heights.insert(ix, measured);
                                cx.notify();
                            }
                        });
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap_px()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(accent.opacity(0.25))
                    .bg(cx.theme().secondary)
                    .overflow_hidden()
                    .child(
                        h_flex()
                            .id(("subagent-header", ix))
                            .w_full()
                            .px_3()
                            .py_1p5()
                            .gap_2()
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(DisplayItem::SubagentInvocation {
                                    is_expanded, ..
                                }) = this.display_items.get_mut(ix)
                                {
                                    *is_expanded = !*is_expanded;
                                    this.display_item_heights.remove(&ix);
                                }
                                cx.notify();
                            }))
                            .child(
                                Icon::new(IconName::GitBranch)
                                    .size(tokens::ICON_ROW)
                                    .text_color(accent),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .gap_px()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_semibold()
                                            .text_color(cx.theme().foreground)
                                            .child(format!("Subagent: {}", name)),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(task),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(accent.opacity(0.7))
                                    .font_family(tokens::MONO)
                                    .child(subagent_elapsed),
                            )
                            .child(
                                Icon::new(status_icon)
                                    .size(tokens::ICON_ROW)
                                    .text_color(accent),
                            )
                            .child(
                                Icon::new(if is_expanded {
                                    IconName::ChevronUp
                                } else {
                                    IconName::ChevronDown
                                })
                                .size(tokens::ICON_ROW)
                                .text_color(cx.theme().muted_foreground.opacity(0.6)),
                            ),
                    )
                    .when(is_expanded && !steps.is_empty(), |el| {
                        el.child(
                            v_flex()
                                .w_full()
                                .gap_px()
                                .children(steps.iter().map(|step| {
                                    let step_accent = match step.status {
                                        SubagentStepStatus::Error => cx.theme().danger,
                                        SubagentStepStatus::Success => cx.theme().success,
                                        SubagentStepStatus::Running
                                        | SubagentStepStatus::Pending => cx.theme().info,
                                    };
                                    let step_icon = match step.status {
                                        SubagentStepStatus::Error => IconName::CircleX,
                                        SubagentStepStatus::Success => IconName::CircleCheck,
                                        SubagentStepStatus::Running => IconName::Loader,
                                        SubagentStepStatus::Pending => IconName::Circle,
                                    };

                                    v_flex()
                                        .w_full()
                                        .px_3()
                                        .py_2()
                                        .gap_1()
                                        .border_t_1()
                                        .border_color(cx.theme().border)
                                        .child(
                                            h_flex()
                                                .gap_2()
                                                .items_center()
                                                .child(
                                                    Icon::new(step_icon)
                                                        .size(tokens::ICON_ROW)
                                                        .text_color(step_accent),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .font_semibold()
                                                        .text_color(cx.theme().foreground)
                                                        .child(step.description.clone()),
                                                ),
                                        )
                                        .when(!step.details.is_empty(), |el| {
                                            el.child(
                                                div()
                                                    .text_xs()
                                                    .font_family(tokens::MONO)
                                                    .text_color(
                                                        cx.theme().muted_foreground.opacity(0.8),
                                                    )
                                                    .whitespace_normal()
                                                    .child(step.details.clone()),
                                            )
                                        })
                                })),
                        )
                    }),
            )
            .into_any_element()
    }

    /// User or assistant message bubble with its hover toolbar
    /// (rollback, fork, copy, edit, regenerate).
    pub(super) fn render_message_item(
        &self,
        ix: usize,
        display_count: usize,
        is_user: bool,
        is_streaming: bool,
        content: &str,
        message_index: usize,
        panel: Entity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let attachments = self
            .messages
            .get(message_index)
            .map(|message| message.images.as_slice())
            .unwrap_or_default();
        let image_only = is_user && content.is_empty() && !attachments.is_empty();
        let content: SharedString = content.into();
        let msg_index = message_index;
        let in_flight = self.is_request_in_flight;
        let body = if is_user || is_streaming {
            div()
                .w_full()
                .min_w_0()
                .whitespace_normal()
                .child(if is_streaming && content.is_empty() {
                    "Waiting for model…".into()
                } else {
                    content
                })
                .into_any_element()
        } else {
            TextView::markdown_with_code_font(
                ("agent-chat-md", ix),
                content,
                tokens::MONO,
                window,
                cx,
            )
            .code_highlighter(Some(ui_common::code_language::code_highlighter()))
            .defer_initial_parse()
            .debounce_ms(0)
            .selectable()
            .into_any_element()
        };
        let reply = (!is_user)
            .then(|| self.reply_info.get(&msg_index))
            .flatten();
        let model = reply.map(|info| info.model.clone());
        let elapsed = reply.and_then(|info| {
            info.status.clone().or_else(|| {
                info.elapsed_ms
                    .map(|ms| format!("{:.1} s", ms as f64 / 1000.))
            })
        });
        let copied = self
            .copied_message
            .as_ref()
            .is_some_and(|(id, index)| id == &self.current_chat_id && *index == ix);
        let message_action = |id: &'static str, icon, label: Option<&'static str>, color| {
            Button::new((id, ix))
                .text()
                .h(px(36.))
                .min_w(px(36.))
                .px_2()
                .hover(|style| style.bg(theme.list_hover))
                .child(
                    h_flex()
                        .gap_1p5()
                        .text_sm()
                        .child(Icon::new(icon).size(tokens::ICON_BAR).text_color(color))
                        .children(label.map(|label| div().child(label))),
                )
        };
        let actions = h_flex()
            .gap_1()
            .min_h(px(36.))
            .child(
                message_action(
                    "agent-chat-copy",
                    if copied {
                        IconName::Check
                    } else {
                        IconName::Copy
                    },
                    None,
                    if copied {
                        theme.success
                    } else {
                        theme.muted_foreground
                    },
                )
                .tooltip(if copied { "Copied" } else { "Copy message" })
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(
                        DisplayItem::UserMessage { content, .. }
                        | DisplayItem::AssistantMessage { content, .. },
                    ) = this.display_items.get(ix)
                    {
                        cx.write_to_clipboard(ClipboardItem::new_string(content.clone()));
                        let key = (this.current_chat_id.clone(), ix);
                        this.copied_message = Some(key.clone());
                        cx.spawn(async move |panel, cx| {
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(1400))
                                .await;
                            let _ = cx.update(|cx| {
                                panel.update(cx, |this, cx| {
                                    if this.copied_message.as_ref() == Some(&key) {
                                        this.copied_message = None;
                                        cx.notify();
                                    }
                                })
                            });
                        })
                        .detach();
                        cx.notify();
                    }
                })),
            )
            .child(
                message_action(
                    "agent-chat-fork",
                    IconName::GitFork,
                    None,
                    theme.muted_foreground,
                )
                .tooltip("Fork here")
                .disabled(in_flight)
                .on_click(
                    cx.listener(move |this, _, _, cx| this.fork_chat_here(ix, msg_index, cx)),
                ),
            )
            .when(is_user, |el| {
                el.child(
                    message_action(
                        "agent-chat-edit",
                        IconName::EditPencil,
                        Some("Revise prompt"),
                        theme.foreground,
                    )
                    .disabled(in_flight)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.edit_user_message(ix, msg_index, window, cx)
                    })),
                )
            })
            .when(!is_user && ix + 1 == display_count, |el| {
                el.child(
                    message_action(
                        "agent-chat-regen",
                        IconName::Refresh,
                        Some("Regenerate"),
                        theme.foreground,
                    )
                    .disabled(in_flight)
                    .on_click(cx.listener(|this, _, _, cx| this.regenerate_response(cx))),
                )
            })
            .children(elapsed.map(|time| {
                div()
                    .px_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(time)
            }));
        let rollback_panel = panel.clone();
        div()
            .relative()
            .w_full()
            .min_w_0()
            .child(
                canvas(
                    move |bounds, _, cx| {
                        panel.update(cx, |panel, cx| {
                            let measured = bounds.size.height;
                            if panel.display_item_heights.get(&ix).copied() != Some(measured) {
                                panel.display_item_heights.insert(ix, measured);
                                cx.notify();
                            }
                        });
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(
                h_flex()
                    .items_start()
                    .w_full()
                    .gap_3()
                    .pb(px(22.))
                    .child(self.render_chat_avatar(is_user, cx))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1p5()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .pt_1()
                                    .child(div().font_semibold().child(if is_user {
                                        "You"
                                    } else {
                                        "Agent"
                                    }))
                                    .children(model.map(|model| {
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(model)
                                    })),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .when(is_user, |el| {
                                        el.rounded(theme.radius_lg)
                                            .border_1()
                                            .border_color(theme.border)
                                            .bg(theme.secondary)
                                            .px_3p5()
                                            .py_3()
                                    })
                                    .when(!image_only, |el| el.child(body))
                                    .when(is_user, |el| {
                                        el.children(
                                            attachments.iter().map(|image| {
                                                self.render_chat_image(image, false, cx)
                                            }),
                                        )
                                    }),
                            )
                            .when(!is_streaming, |el| el.child(actions)),
                    ),
            )
            .id(("agent-chat-message", ix))
            .context_menu(move |menu, _, _| {
                let panel = rollback_panel.clone();
                menu.menu_handler("Rollback to this message", move |window, cx| {
                    panel.update(cx, |this, cx| {
                        this.request_rollback_confirmation(ix, window, cx)
                    });
                })
            })
            .into_any_element()
    }
}
