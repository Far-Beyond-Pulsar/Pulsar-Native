use gpui::{prelude::FluentBuilder as _, Context, FontWeight, IntoElement, ParentElement, Styled};

use crate::chrome;
use ui::{h_flex, ActiveTheme, IconName};

pub fn render_header<V>(
    title: impl Into<String>,
    has_selection: bool,
    selected_badge_label: impl Into<String>,
    cx: &Context<V>,
) -> impl IntoElement {
    let title = title.into();
    let selected_badge_label = selected_badge_label.into();

    chrome::header(cx).justify_between().child(
        h_flex()
            .gap_3()
            .items_center()
            .child(
                gpui::div()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(cx.theme().foreground)
                    .child(title),
            )
            .when(has_selection, |this| {
                this.child(
                    gpui::div()
                        .px_2()
                        .py_0p5()
                        .rounded(cx.theme().radius)
                        .bg(cx.theme().accent)
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(cx.theme().foreground)
                        .child(selected_badge_label),
                )
            }),
    )
}

pub fn render_empty_state<V>(
    icon: IconName,
    title: impl Into<String>,
    description: impl Into<String>,
    cx: &Context<V>,
) -> impl IntoElement {
    chrome::empty_state(icon, title.into(), description.into(), cx)
}
