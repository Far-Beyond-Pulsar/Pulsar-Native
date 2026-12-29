//! Agent Chat toolbar, conversation history, and settings.

use gpui::{prelude::FluentBuilder as _, Corner, *};
use ui::{
    button::{Button, ButtonVariants as _},
    h_flex,
    menu::popup_menu::PopupMenuExt,
    v_flex, ActiveTheme as _, Disableable as _, IconName, Sizable,
};

use super::panel::AgentChatPanel;

impl AgentChatPanel {
    pub(crate) fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let compact = self.panel_width < px(300.);
        let title = Self::inferred_chat_title(&self.messages);
        let history = Button::new("agent-chat-history-trigger")
            .xsmall()
            .ghost()
            .icon(IconName::PanelLeft)
            .tooltip("Toggle chat history")
            .on_click(cx.listener(|this, _, _, cx| {
                let open = this.history_open.unwrap_or(this.panel_width >= px(692.));
                this.history_open = Some(!open);
                cx.notify();
            }));
        let title = div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .font_weight(FontWeight::SEMIBOLD)
            .child(if title.is_empty() {
                "New conversation".into()
            } else {
                title
            });
        let model = self
            .active_model()
            .map(|model| model.label.to_owned())
            .unwrap_or_else(|| "No model selected".into());
        h_flex()
            .w_full()
            .h_full()
            .min_w_0()
            .gap(px(7.))
            .text_size(px(11.))
            .child(
                div()
                    .flex_none()
                    .text_size(px(9.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(cx.theme().muted_foreground)
                    .child("AGENT CHAT"),
            )
            .child(history)
            .child(title)
            .when(!compact, |el| {
                el.child(
                    div()
                        .max_w(px(130.))
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_size(px(10.))
                        .text_color(cx.theme().muted_foreground)
                        .child(model),
                )
            })
            .child(
                Button::new("agent-chat-settings")
                    .xsmall()
                    .ghost()
                    .label("AI settings")
                    .on_click(cx.listener(|_, _, _, cx| {
                        super::configuration::show_settings(cx.entity(), cx)
                    })),
            )
            .child(self.render_chat_actions(cx.entity()))
    }

    pub(super) fn render_chat_history(&self, overlay: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let current = self.current_chat_id.clone();
        v_flex()
            .w(px(238.))
            .flex_none()
            .bg(theme.sidebar)
            .debug_selector(|| "agent-chat-history".into())
            .border_r_1()
            .border_color(theme.sidebar_border)
            .px_3()
            .py_4()
            .when(overlay, |el| {
                el.absolute().left_0().top_0().bottom_0().shadow_md()
            })
            .when(!overlay, |el| el.h_full())
            .child(
                Button::new("agent-chat-new-chat")
                    .w_full()
                    .justify_start()
                    .icon(IconName::Plus)
                    .label("New chat")
                    .disabled(self.is_request_in_flight)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.start_new_chat(cx);
                        if overlay {
                            this.history_open = Some(false);
                        }
                    })),
            )
            .child(
                div()
                    .mt(px(20.))
                    .mb(px(6.))
                    .px_2()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground)
                    .child("Recent conversations"),
            )
            .child(
                v_flex()
                    .id("agent-chat-history-list")
                    .gap(px(3.))
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(self.chat_history_entries.iter().map(|entry| {
                        let id = entry.id.clone();
                        let active = id == current;
                        Button::new((ElementId::from("agent-chat-entry"), id.clone()))
                            .w_full()
                            .with_size(px(36.))
                            .ghost()
                            .justify_start()
                            .icon(IconName::ChatBubble)
                            .label(entry.title.clone())
                            .disabled(self.is_request_in_flight)
                            .when(active, |button| button.bg(theme.sidebar_accent))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.load_chat_session(&id, cx);
                                if overlay {
                                    this.history_open = Some(false);
                                }
                                cx.notify();
                            }))
                    })),
            )
            .into_any_element()
    }

    fn render_chat_actions(&self, panel: Entity<Self>) -> impl IntoElement {
        let show_system_prompt = self.show_system_prompt;
        let has_subagents =
            !self.pending_subagent_events.is_empty() || self.is_processing_subagent_event;
        let queued_count = self.pending_subagent_events.len();
        let is_processing = self.is_processing_subagent_event;
        let is_in_flight = self.is_request_in_flight;

        Button::new("agent-chat-more-trigger")
            .xsmall()
            .ghost()
            .icon(IconName::Ellipsis)
            .tooltip("Chat actions")
            .popup_menu_with_anchor(Corner::TopRight, {
                let p = panel.clone();
                move |menu, _window, _cx| {
                    let menu = menu.menu_handler(
                        if show_system_prompt {
                            "Hide system prompt"
                        } else {
                            "Show system prompt"
                        },
                        {
                            let panel = p.clone();
                            move |_, cx| {
                                panel.update(cx, |this, cx| {
                                    this.show_system_prompt = !this.show_system_prompt;
                                    cx.notify();
                                })
                            }
                        },
                    );
                    let menu = menu
                        .separator()
                        .menu_handler_with_icon("Import Chat", IconName::Upload, {
                            let p = p.clone();
                            move |_, cx| {
                                p.update(cx, |this, cx| this.import_chat(cx));
                            }
                        })
                        .menu_handler_with_icon("Export Chat", IconName::Download, {
                            let p = p.clone();
                            move |_, cx| {
                                p.update(cx, |this, _| this.export_current_chat());
                            }
                        });

                    if has_subagents {
                        menu.separator().menu_handler_with_icon_and_disabled(
                            format!("Process Next ({})", queued_count),
                            IconName::Play,
                            is_in_flight || is_processing,
                            {
                                let p = p.clone();
                                move |_, cx| {
                                    p.update(cx, |this, cx| {
                                        this.process_next_subagent_completion_now(cx)
                                    });
                                }
                            },
                        )
                    } else {
                        menu
                    }
                }
            })
    }
}
