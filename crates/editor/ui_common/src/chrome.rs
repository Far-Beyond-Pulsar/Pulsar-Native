//! The frame every panel is built in: toolbars, headers, status bars, banners
//! and what an empty panel says. A panel fills these in and never sets their height, padding,
//! border or background itself, so all of them line up side by side.
//!
//! Three heights, one inset, one gap. A bar grows when its content wraps, and
//! the last thing in it still has room below it. The bars and banners set no
//! font: the text in them is the caller's.
//!
//! Every piece is a plain [`Div`], so ids, children and handlers go on as usual.

use gpui::{div, px, App, Div, FontWeight, Hsla, ParentElement as _, Pixels, SharedString, Styled};
use ui::{h_flex, v_flex, ActiveTheme as _, Icon, IconName};

use crate::tokens;

/// A panel's main toolbar: a medium control with a margin above and below.
pub const TOOLBAR_HEIGHT: Pixels = px(40.);
/// The header of a pane or section inside a panel: a small control with a margin.
pub const HEADER_HEIGHT: Pixels = px(32.);
/// The line of facts at the bottom of a panel: an extra small control.
pub const STATUS_HEIGHT: Pixels = px(24.);
/// The rule between two groups of controls in a bar.
pub const DIVIDER_HEIGHT: Pixels = px(18.);

/// What all bars share: full width, never squeezed, one inset and one gap.
fn bar(height: Pixels, cx: &App) -> Div {
    h_flex()
        .w_full()
        .flex_shrink_0()
        .min_h(height)
        .px_3()
        .gap_2()
        .bg(cx.theme().sidebar)
        .border_color(cx.theme().border)
}

/// The main toolbar at the top of a panel.
pub fn toolbar(cx: &App) -> Div {
    bar(TOOLBAR_HEIGHT, cx).py_1().border_b_1()
}

/// The header of a pane inside a panel, or of a panel without a toolbar.
pub fn header(cx: &App) -> Div {
    bar(HEADER_HEIGHT, cx).py_0p5().border_b_1()
}

/// A [`header`] that names its pane. Controls go in as children, on the right.
pub fn titled_header(icon: IconName, title: impl Into<SharedString>, cx: &App) -> Div {
    header(cx)
        .child(
            Icon::new(icon)
                .size(tokens::ICON_BUTTON)
                .text_color(cx.theme().muted_foreground),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(cx.theme().foreground)
                .child(title.into()),
        )
}

/// A header of several rows, such as a title over its search field.
pub fn stacked_header(cx: &App) -> Div {
    v_flex()
        .w_full()
        .flex_shrink_0()
        .px_3()
        .py_2()
        .gap_2()
        .bg(cx.theme().sidebar)
        .border_b_1()
        .border_color(cx.theme().border)
}

/// The line of facts at the bottom of a panel.
pub fn status_bar(cx: &App) -> Div {
    bar(STATUS_HEIGHT, cx).border_t_1()
}

/// The rule between two groups of controls in a bar.
pub fn divider(cx: &App) -> Div {
    div()
        .flex_none()
        .w(px(1.))
        .h(DIVIDER_HEIGHT)
        .bg(cx.theme().border)
}

/// How serious a message is: the one icon and the one colour it has everywhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Success,
    Info,
    Warning,
    Error,
}

impl Severity {
    pub fn icon(self) -> IconName {
        match self {
            Self::Success => IconName::CircleCheck,
            Self::Info => IconName::Info,
            Self::Warning => IconName::TriangleAlert,
            Self::Error => IconName::CircleX,
        }
    }

    pub fn color(self, cx: &App) -> Hsla {
        let theme = cx.theme();
        match self {
            Self::Success => theme.success,
            Self::Info => theme.info,
            Self::Warning => theme.warning,
            Self::Error => theme.danger,
        }
    }
}

/// One finding in a list, tinted, with the icon of its severity. The text and
/// the buttons that repair it go in as children.
pub fn finding(severity: Severity, cx: &App) -> Div {
    let color = severity.color(cx);
    h_flex()
        .w_full()
        .px_2()
        .py_1p5()
        .gap_2()
        .rounded(cx.theme().radius)
        .bg(color.opacity(0.08))
        .border_1()
        .border_color(color.opacity(0.35))
        .text_xs()
        .child(
            Icon::new(severity.icon())
                .flex_none()
                .size(tokens::ICON_ROW)
                .text_color(color),
        )
}

/// A message across a panel, tinted in `tone`, the theme colour that says how
/// serious it is. Pair the colour with an icon or a word: colour alone is lost
/// on a colour-blind reader.
pub fn banner(tone: Hsla) -> Div {
    h_flex()
        .w_full()
        .flex_shrink_0()
        .px_3()
        .py_1p5()
        .gap_2()
        .bg(tone.opacity(0.12))
        .border_b_1()
        .border_color(tone.opacity(0.35))
}

/// A [`banner`] that says one thing, with the icon of its severity. The buttons
/// that answer it go in as children.
pub fn message(severity: Severity, text: impl Into<SharedString>, cx: &App) -> Div {
    let color = severity.color(cx);
    banner(color)
        .child(
            Icon::new(severity.icon())
                .flex_none()
                .size(tokens::ICON_BUTTON)
                .text_color(color),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_xs()
                .text_color(cx.theme().foreground)
                .child(text.into()),
        )
}

/// What a panel with nothing to show says: an icon, what is missing, and one
/// line on what to do about it. A button that does it goes in as a child. Pass
/// an empty `next` only when there is nothing to do but wait.
pub fn empty_state(
    icon: IconName,
    title: impl Into<SharedString>,
    next: impl Into<SharedString>,
    cx: &App,
) -> Div {
    let theme = cx.theme();
    let next: SharedString = next.into();
    v_flex()
        .flex_1()
        .size_full()
        .items_center()
        .justify_center()
        .gap_2()
        .p_4()
        .text_center()
        .child(
            Icon::new(icon)
                .size(tokens::ICON_LARGE)
                .text_color(theme.muted_foreground),
        )
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(title.into()),
        )
        .children((!next.is_empty()).then(|| {
            div()
                .max_w(px(420.))
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(next)
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, InteractiveElement as _, IntoElement, Render, TestAppContext, Window};

    /// A toolbar, a header and a status bar, holding `controls` controls each.
    struct Bars {
        controls: usize,
    }

    impl Render for Bars {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let controls = |height: f32| {
                (0..self.controls).map(move |_| div().flex_none().w(px(100.)).h(px(height)))
            };
            v_flex()
                .w(px(400.))
                .child(
                    toolbar(cx)
                        .debug_selector(|| "toolbar".into())
                        .flex_wrap()
                        .children(controls(32.)),
                )
                .child(
                    header(cx)
                        .debug_selector(|| "header".into())
                        .flex_wrap()
                        .children(controls(26.)),
                )
                .child(
                    status_bar(cx)
                        .debug_selector(|| "status".into())
                        .flex_wrap()
                        .children(controls(20.)),
                )
        }
    }

    fn heights(controls: usize, cx: &mut TestAppContext) -> [Pixels; 3] {
        cx.update(ui::init);
        let (_, cx) = cx.add_window_view(|window, _| {
            // The editor's default font size, which paddings follow.
            window.set_rem_size(px(14.));
            Bars { controls }
        });
        cx.run_until_parked();
        ["toolbar", "header", "status"].map(|name| {
            cx.debug_bounds(name)
                .expect("the bar was drawn")
                .size
                .height
        })
    }

    #[gpui::test]
    fn a_bar_is_as_high_empty_as_with_the_control_it_is_made_for(cx: &mut TestAppContext) {
        let expected = [TOOLBAR_HEIGHT, HEADER_HEIGHT, STATUS_HEIGHT];
        assert_eq!(heights(0, cx), expected);
        assert_eq!(heights(1, cx), expected);
    }

    #[gpui::test]
    fn a_bar_grows_when_its_controls_wrap(cx: &mut TestAppContext) {
        let [toolbar, header, status] = heights(6, cx);
        assert!(toolbar > TOOLBAR_HEIGHT && header > HEADER_HEIGHT && status > STATUS_HEIGHT);
    }
}
