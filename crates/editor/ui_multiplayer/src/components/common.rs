//! Small pieces shared by the form and the session view.

use gpui::*;
use ui::{h_flex, ActiveTheme as _, Icon, IconName};
use ui_common::tokens;

use crate::screen::MultiplayerWindow;

pub fn label(text: &'static str, cx: &Context<MultiplayerWindow>) -> Div {
    div()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

pub fn note(text: impl Into<SharedString>, cx: &Context<MultiplayerWindow>) -> Div {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

pub fn error_box(message: String, cx: &Context<MultiplayerWindow>) -> Div {
    h_flex()
        .gap_2()
        .items_start()
        .p_3()
        .rounded(px(8.))
        .border_1()
        .border_color(cx.theme().danger.opacity(0.55))
        .bg(cx.theme().danger.opacity(0.08))
        .child(
            Icon::new(IconName::TriangleAlert)
                .size(tokens::ICON_BUTTON)
                .text_color(cx.theme().danger),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_xs()
                .text_color(cx.theme().danger)
                .child(message),
        )
}
