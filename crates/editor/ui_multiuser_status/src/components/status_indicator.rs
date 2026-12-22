use engine_state::EngineContext;
use gpui::{AnyElement, App, IntoElement, ParentElement, Styled, div, px};
use ui::{ActiveTheme as _, Icon, IconName, StyledExt as _, h_flex};

use crate::components::avatar_chip::avatar_chip_with_image;
use crate::components::summary::{SessionSummary, Tone, session_summary};
use crate::utils::text_color_for_status;

pub fn render_status_bar_indicator(cx: &App) -> AnyElement {
    let session = EngineContext::global().and_then(|engine| engine.multiuser());
    let SessionSummary {
        tone,
        label,
        detail,
        members,
    } = session_summary(session.as_ref());
    let (icon, color) = match tone {
        Tone::Off => (IconName::Circle, cx.theme().muted_foreground),
        Tone::Connected => (IconName::User, cx.theme().success),
        Tone::Degraded => (IconName::TriangleAlert, cx.theme().warning),
        Tone::Connecting => (IconName::Loader, cx.theme().warning),
        Tone::Error => (IconName::TriangleAlert, cx.theme().danger),
    };

    h_flex()
        .items_center()
        .gap_1p5()
        .px_2()
        .py_1()
        .rounded(px(4.0))
        .bg(color.opacity(0.08))
        .border_1()
        .border_color(color.opacity(0.18))
        .child(Icon::new(icon).size(px(14.0)).text_color(color))
        .child(
            div()
                .text_xs()
                .font_medium()
                .text_color(text_color_for_status(color, cx))
                .child(label),
        )
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(detail),
        )
        .child(
            h_flex().gap_0p5().children(
                members
                    .iter()
                    .map(|member| avatar_chip_with_image(member, cx)),
            ),
        )
        .into_any_element()
}
