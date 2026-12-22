//! The selected file: each side's time and size, the buttons that settle it,
//! and its diff.

use engine_fs::sync_plan::{Action, Choice, Side};
use gpui::prelude::*;
use gpui::*;
use ui::{
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, Disableable as _, Sizable as _,
};

use super::{
    kit::{path_cell, tones},
    view::tagged,
    Detail, JoinScreen,
};
use crate::utils::{format, model::action_label};

impl JoinScreen {
    pub(super) fn render_detail(&self, cx: &mut Context<Self>) -> Div {
        let theme = tones(cx);
        let frame = v_flex().flex_1().min_w_0().h_full().min_h_0();
        let (Some(model), Some(index)) = (&self.model, self.selected) else {
            return frame.items_center().justify_center().child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("Select a file to see both sides"),
            );
        };
        let step = model.step(index);
        let now = format::now_ms();
        let newer = step.newer();
        let side =
            |label: &str, meta: Option<(u64, u64)>, is_newer: bool| {
                v_flex()
                    .flex_1()
                    .min_w(px(170.0))
                    .gap_0p5()
                    .p_2p5()
                    .rounded_lg()
                    .bg(theme.sidebar)
                    .border_1()
                    .border_color(if is_newer {
                        theme.success
                    } else {
                        theme.border
                    })
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(label.to_owned()),
                            )
                            .when(is_newer, |e| {
                                e.child(div().text_xs().text_color(theme.success).child("Newer"))
                            }),
                    )
                    .child(div().text_xs().text_color(theme.muted_foreground).child(
                        meta.map_or_else(
                            || "No file".to_owned(),
                            |(at, size)| {
                                format!("{} · {}", format::when(at, now), format::bytes(size))
                            },
                        ),
                    ))
            };

        let is_conflict = matches!(step.action, Action::Conflict(_));
        let chosen = model.choice(index);
        let button = |id: &'static str, label: &'static str, choice: Choice| {
            // The newer side is suggested, in words: a filled button would read
            // as already chosen.
            let suggested = chosen.is_none() && choice == Choice::Newer && newer.is_some();
            let button = Button::new(id)
                .label(if suggested {
                    "Take newer (suggested)"
                } else {
                    label
                })
                .small()
                .disabled(step.resolve(choice).is_none())
                .on_click(cx.listener(move |this, _, _, cx| this.choose(index, Some(choice), cx)));
            // The chosen one is filled, so it reads at a glance.
            tagged(
                id,
                if chosen == Some(choice) {
                    button.primary()
                } else {
                    button
                },
            )
        };

        let choices = if is_conflict {
            h_flex()
                .gap_1()
                .flex_wrap()
                .items_center()
                .child(button("join-newer", "Take newer", Choice::Newer))
                .child(button("join-older", "Take older", Choice::Older))
                .child(button("join-mine", "Keep mine", Choice::Mine))
                .child(button("join-theirs", "Take host's", Choice::Theirs))
                .child(
                    div()
                        .ml_2()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(action_label(model.action(index))),
                )
        } else {
            h_flex()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(format!("Already decided: {}", action_label(step.action)))
        };

        let body = match &self.detail {
            Detail::Diff => div()
                .flex_1()
                .min_h_0()
                .child(self.diff.clone())
                .into_any_element(),
            other => v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(match other {
                    Detail::NoDiff(why) => why.clone(),
                    _ => "Reading both sides…".to_owned(),
                })
                .into_any_element(),
        };

        frame
            .child(
                v_flex()
                    .flex_none()
                    .gap_2()
                    .p_3()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .w_full()
                            .child(path_cell(&step.path, theme.muted_foreground)),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .items_stretch()
                            .child(side(
                                "Host's copy",
                                step.theirs,
                                newer == Some(Side::Theirs),
                            ))
                            .child(side("Your copy", step.mine, newer == Some(Side::Mine))),
                    )
                    .child(choices),
            )
            .child(body)
    }
}
