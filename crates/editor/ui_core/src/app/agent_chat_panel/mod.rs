//! The agent chat panel (`AgentChatPanel`): provider selection, request preparation,
//! streaming and tool handling, subagents, chat history and storage, and the render modules.

mod afk;
mod avatar;
mod builder;
mod chat_history;
mod chat_storage;
mod commands;
mod configuration;
mod context;
mod custom_provider_wizard;
mod editor_llm;
mod image_viewer;
mod images;
#[cfg(test)]
mod layout_tests;
mod next_steps;
mod panel;
mod prompt_ranking;
mod provider_catalog;
mod provider_form;
mod provider_logo;
mod provider_selection;
mod render;
mod render_header;
mod render_items;
mod render_regions;
mod request_prep;
mod settings;
mod stream_event;
mod stream_tools;
mod stream_worker;
mod streaming;
mod subagent;
mod think_parser;
pub mod types;

pub(crate) use configuration::build_ai_connections;
pub use panel::AgentChatPanel;
pub use types::*;

use agent_chat_core::{ChatMessage, ChatProvider, ChatRole, ProviderCrate, ProviderEntry};
use agent_chat_tools::ToolRegistry;
use gpui::{prelude::FluentBuilder as _, *};
use std::{
    collections::HashMap,
    path::PathBuf,
    rc::Rc,
    sync::{Arc, RwLock},
};
use ui::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::TextInput,
    scroll::Scrollbar,
    text::TextView,
    v_flex, v_virtual_list, ActiveTheme as _, Disableable, Icon, IconName, Sizable, StyledExt,
};

impl Render for AgentChatPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.maybe_reload_chats_from_disk(cx);
        self.poll_subagent_completion_events(cx);
        self.refresh_subagent_progress(cx);
        self.sync_chat_avatar(cx);
        self.apply_saved_model(cx);

        let display_count = self.display_items.len();
        let render_now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let display_item_sizes = self.build_display_item_sizes();

        let compact = self.panel_width < px(692.);
        let history_open = self.history_open.unwrap_or(!compact);
        let history = history_open.then(|| self.render_chat_history(compact, cx));
        let (sidebar, overlay) = if compact {
            (None, history)
        } else {
            (history, None)
        };
        let next_steps = self.render_next_steps(cx);
        let entity = cx.entity();
        let measurement = canvas(
            move |bounds, _, cx| {
                entity.update(cx, |this, cx| {
                    if this.panel_width != bounds.size.width {
                        if bounds.size.width < px(692.) && this.panel_width >= px(692.) {
                            this.history_open = None;
                        }
                        // Keep the last height for offscreen rows. Visible rows
                        // remeasure at the new width without resetting the list.
                        this.panel_width = bounds.size.width;
                        cx.notify();
                    }
                });
            },
            |_, _, _, _| {},
        );
        let content = h_flex()
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(cx.theme().background)
            .font_family(cx.theme().font_family.clone())
            .text_size(px(14.))
            .line_height(px(21.))
            .capture_action(cx.listener(Self::on_prompt_enter))
            .capture_action(cx.listener(Self::paste_chat_images))
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                let mods = key.modifiers;
                if key.key == "enter"
                    && mods.shift
                    && !mods.control
                    && !mods.alt
                    && !mods.platform
                    && this
                        .prompt_input
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window)
                {
                    cx.stop_propagation();
                    window.dispatch_action(Box::new(ui::input::Enter { secondary: true }), cx);
                }
            }))
            .children(sidebar)
            .child(
                v_flex()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(self.render_top_bar(cx))
                    .child(
                        v_flex()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .child(self.render_messages_area(
                                display_item_sizes,
                                display_count,
                                render_now_ms,
                                cx,
                            ))
                            .when(!(compact && history_open), |el| el.children(next_steps))
                            .children(overlay),
                    )
                    .child(self.render_input_area(window, cx)),
            )
            .child(measurement.absolute().inset_0());
        self.confirm.wrap(content)
    }
}
