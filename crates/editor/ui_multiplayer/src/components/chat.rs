use gpui::prelude::FluentBuilder;
use gpui::*;
use ui::{
    button::Button, h_flex, input::TextInput, v_flex, ActiveTheme as _, Disableable as _, IconName,
    StyledExt,
};

use super::common::note;
use crate::screen::MultiplayerWindow;
use crate::session_logic::peer_label;
use crate::utils::format::format_timestamp;

pub fn render_chat(
    this: &MultiplayerWindow,
    cx: &mut Context<MultiplayerWindow>,
) -> impl IntoElement {
    let relay = this.relay.read(cx);
    let messages: Vec<(bool, String, String, String)> = relay
        .chat
        .iter()
        .map(|msg| {
            let is_self = relay.me.as_ref() == Some(&msg.peer_id);
            let name = if is_self {
                "You".to_string()
            } else {
                peer_label(&msg.peer_id, &relay.profiles)
            };
            (
                is_self,
                name,
                format_timestamp(msg.timestamp),
                msg.message.clone(),
            )
        })
        .collect();

    v_flex()
        .size_full()
        .min_h_0()
        .child(
            div().flex_1().min_h_0().overflow_y_scroll().p_4().child(
                v_flex()
                    .gap_3()
                    .when(messages.is_empty(), |list| {
                        list.child(note("No messages yet", cx))
                    })
                    .children(messages.into_iter().map(|(is_self, name, time, text)| {
                        v_flex()
                            .gap_1()
                            .when(is_self, |this| this.items_end())
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_baseline()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_medium()
                                            .text_color(cx.theme().foreground)
                                            .child(name),
                                    )
                                    .child(note(time, cx)),
                            )
                            .child(
                                div()
                                    .max_w(px(400.))
                                    .px_3()
                                    .py_2()
                                    .rounded(px(8.))
                                    .bg(if is_self {
                                        cx.theme().primary
                                    } else {
                                        cx.theme().secondary
                                    })
                                    .text_sm()
                                    .text_color(if is_self {
                                        cx.theme().primary_foreground
                                    } else {
                                        cx.theme().foreground
                                    })
                                    .child(text),
                            )
                    })),
            ),
        )
        .child(
            v_flex()
                .gap_2()
                .p_3()
                .border_t_1()
                .border_color(cx.theme().border)
                .bg(cx.theme().background)
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(TextInput::new(&this.chat_input).flex_1())
                        .child(
                            Button::new("send")
                                .label("Send")
                                .icon(IconName::Send)
                                .disabled(this.chat_input.read(cx).text().len() == 0)
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.send_chat(window, cx)),
                                ),
                        ),
                )
                .child(note("Press Enter to send", cx)),
        )
}
