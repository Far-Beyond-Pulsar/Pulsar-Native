//! The pieces every state of the join screen is laid out with.

use gpui::prelude::*;
use gpui::*;
use ui::{h_flex, v_flex, ActiveTheme as _, Icon, IconName, Sizable as _};

use crate::utils::backend::SessionIdentity;

/// The width of the centred column.
const COLUMN: f32 = 760.0;

/// A rounded tile holding an icon in its accent colour.
pub fn icon_tile(icon: IconName, color: Hsla, size: f32) -> Div {
    div()
        .size(px(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(size / 4.0))
        .bg(color.opacity(0.14))
        .border_1()
        .border_color(color.opacity(0.3))
        .child(Icon::new(icon).text_color(color).size(px(size * 0.5)))
}

/// A small coloured status pill with an icon.
pub fn pill(icon: IconName, label: impl Into<SharedString>, color: Hsla) -> Div {
    h_flex()
        .flex_none()
        .gap_1p5()
        .items_center()
        .px_2p5()
        .py_1()
        .rounded_full()
        .bg(color.opacity(0.14))
        .border_1()
        .border_color(color.opacity(0.35))
        .child(Icon::new(icon).xsmall().text_color(color))
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color)
                .child(label.into()),
        )
}

/// Which project, on whose host, as whom, and whether editing is allowed.
pub fn identity_header(identity: &SessionIdentity, status: Div, cx: &App) -> Div {
    let theme = &tones(cx);
    h_flex()
        .w_full()
        .flex_none()
        .gap_3()
        .px_4()
        .py_3()
        .items_center()
        .border_b_1()
        .border_color(theme.border)
        .bg(theme.sidebar)
        .child(icon_tile(IconName::ServerConnection, theme.info, 36.0))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .truncate()
                        .child(identity.project.clone()),
                )
                .child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .items_center()
                        .min_w_0()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .child(format!("Hosted by {}", identity.host)),
                        )
                        .child("\u{b7}")
                        .child(
                            div()
                                .size(px(8.0))
                                .flex_none()
                                .rounded_full()
                                .bg(rgb(identity.you_color)),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .child(format!("You are {}", identity.you)),
                        ),
                ),
        )
        .child(status)
}

/// A column of [`COLUMN`] width, centred, scrolling when the window is short.
/// `footer` stays in view below it, however short the window.
pub fn column(
    id: &'static str,
    children: Vec<AnyElement>,
    footer: Option<AnyElement>,
) -> AnyElement {
    let body = div()
        .id(id)
        .flex_1()
        .min_h_0()
        .w_full()
        .flex()
        .flex_col()
        .items_center()
        .overflow_y_scroll()
        .child(
            v_flex()
                .w_full()
                .max_w(px(COLUMN))
                .my_auto()
                .flex_none()
                .gap_4()
                .p_6()
                .children(children),
        );
    v_flex()
        .flex_1()
        .min_h_0()
        .w_full()
        .child(body)
        .children(footer.map(|footer| {
            div()
                .w_full()
                .flex_none()
                .flex()
                .justify_center()
                .child(div().w_full().max_w(px(COLUMN)).px_6().py_3().child(footer))
        }))
        .into_any_element()
}

/// The centred card of a state that has one thing to say.
pub fn state_card(
    icon: AnyElement,
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    body: Vec<AnyElement>,
    actions: Vec<AnyElement>,
    cx: &App,
) -> AnyElement {
    let theme = &tones(cx);
    let card = v_flex()
        .w_full()
        .max_w(px(520.0))
        .mx_auto()
        .rounded_lg()
        .border_1()
        .border_color(theme.border)
        .bg(theme.sidebar)
        .overflow_hidden()
        .child(
            v_flex()
                .w_full()
                .items_center()
                .gap_3()
                .px_6()
                .py_6()
                .child(icon)
                .child(
                    div()
                        .w_full()
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_center()
                        .child(title.into()),
                )
                .child(
                    div()
                        .w_full()
                        .text_sm()
                        .text_center()
                        .text_color(theme.muted_foreground)
                        .child(description.into()),
                )
                .children(body),
        )
        .when(!actions.is_empty(), |card| {
            card.child(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap_2()
                    .px_4()
                    .py_3()
                    .border_t_1()
                    .border_color(theme.border)
                    .children(actions),
            )
        });
    column("join-state", vec![card.into_any_element()], None)
}

/// A file as its name over its folder; long ones are cut off, never wrapped.
pub fn path_cell(path: &str, muted: Hsla) -> Div {
    let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
    v_flex()
        .flex_1()
        .min_w_0()
        .child(div().w_full().text_sm().truncate().child(name.to_owned()))
        .child(
            div()
                .w_full()
                .text_xs()
                .truncate()
                .text_color(muted)
                .child(if folder.is_empty() {
                    "Project root".to_owned()
                } else {
                    folder.to_owned()
                }),
        )
}

/// The theme with its status colours readable as text and icons: as they come
/// they are button fills, too dim on a dark background.
pub fn tones(cx: &App) -> ui::Theme {
    let mut theme = cx.theme().clone();
    let dark = theme.mode.is_dark();
    let readable = |mut color: Hsla| {
        color.l = if dark {
            color.l.max(0.66)
        } else {
            color.l.min(0.38)
        };
        color
    };
    theme.warning = readable(theme.warning);
    theme.danger = readable(theme.danger);
    theme.info = readable(theme.info);
    theme.success = readable(theme.success);
    theme
}
