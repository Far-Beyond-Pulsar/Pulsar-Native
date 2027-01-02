//! The row of an Issues panel: what a validator found, with its repairs. The
//! finding's type is the plugin's own, so its parts are passed in.

use gpui::*;
use ui::button::{Button, ButtonVariants};
use ui::{v_flex, ActiveTheme, Sizable, StyledExt};
use ui_common::chrome;

/// One validation finding, with a button for each way to repair it: `subject`
/// names what it is about and `text` says what is wrong. `on_fix` is called
/// with the chosen repair.
pub fn issue_row<F: Clone + 'static>(
    id: impl Into<SharedString>,
    severity: chrome::Severity,
    subject: impl Into<SharedString>,
    text: impl Into<SharedString>,
    fixes: Vec<(String, F)>,
    on_fix: impl Fn(F, &mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let id: SharedString = id.into();
    let on_fix = std::rc::Rc::new(on_fix);
    chrome::finding(severity, cx)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(
                    div()
                        .font_semibold()
                        .text_color(theme.foreground)
                        .child(subject.into()),
                )
                .child(div().text_color(theme.muted_foreground).child(text.into())),
        )
        .children(fixes.into_iter().enumerate().map(|(n, (label, fix))| {
            let on_fix = on_fix.clone();
            Button::new(SharedString::from(format!("{id}-{n}")))
                .label(label)
                .ghost()
                .xsmall()
                .on_click(move |_, window, cx| on_fix(fix.clone(), window, cx))
        }))
}
