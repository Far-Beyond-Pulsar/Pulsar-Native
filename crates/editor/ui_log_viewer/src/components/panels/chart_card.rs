//! The small labelled chart of the CPU and GPU panels.

use gpui::*;
use ui::{ActiveTheme, v_flex};
use gpui::prelude::FluentBuilder as _;

pub(super) fn mini_chart_card(
    label: impl Into<String>,
    value_str: impl Into<String>,
    data: Vec<f64>,
    color: gpui::Hsla,
    cx: &App,
) -> impl IntoElement {
    use ui::chart::AreaChart;
    use ui::h_flex;

    #[derive(Clone)]
    struct Pt {
        i: usize,
        v: f64,
    }

    let pts: Vec<Pt> = data
        .into_iter()
        .enumerate()
        .map(|(i, v)| Pt { i, v })
        .collect();
    let label = label.into();
    let value_str = value_str.into();
    let theme = cx.theme().clone();

    v_flex()
        .w_full()
        .p_2()
        .gap_1()
        .bg(theme.background)
        .border_1()
        .border_color(theme.border)
        .rounded(px(6.0))
        .child(
            h_flex()
                .w_full()
                .justify_between()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(label),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(color)
                        .child(value_str),
                ),
        )
        .when(!pts.is_empty(), |this| {
            this.child(
                div().h(px(36.0)).w_full().child(
                    AreaChart::<_, SharedString, f64>::new(pts)
                        .x(|p: &Pt| format!("{}", p.i).into())
                        .y(|p: &Pt| p.v)
                        .stroke(color)
                        .fill(color.opacity(0.2))
                        .linear()
                        .tick_margin(0)
                        .max_points(crate::utils::performance_metrics::MAX_HISTORY_SIZE),
                ),
            )
        })
}
