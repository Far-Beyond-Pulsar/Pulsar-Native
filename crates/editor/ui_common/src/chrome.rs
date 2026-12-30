//! The frame every panel is built in: toolbars, headers, status bars and
//! banners. A panel fills these in and never sets their height, padding,
//! border or background itself, so all of them line up side by side.
//!
//! Three heights, one inset, one gap. A bar grows when its content wraps, and
//! the last thing in it still has room below it. The pieces set no font: the
//! text in them is the caller's.
//!
//! Every piece is a plain [`Div`], so ids, children and handlers go on as usual.

use gpui::{div, px, App, Div, Hsla, Pixels, Styled};
use ui::{h_flex, v_flex, ActiveTheme as _};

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

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        Context, InteractiveElement as _, IntoElement, ParentElement as _, Render, TestAppContext,
        Window,
    };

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
