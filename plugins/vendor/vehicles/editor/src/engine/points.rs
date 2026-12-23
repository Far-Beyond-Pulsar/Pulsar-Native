//! Typing or pasting a torque curve: one `rpm, N·m` point on each line.

use gpui::{
    App, AppContext as _, ClickEvent, Context, Entity, EventEmitter, Focusable as _,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, Styled as _,
    Window, div, px,
};
use rust_i18n::t;
use ui::button::{Button, ButtonVariants as _};
use ui::input::{InputState, TextInput};
use ui::{ActiveTheme as _, Sizable as _, StyledExt as _, h_flex, v_flex};

/// Reads a curve; `None` when a line is not a point or the speeds do not rise.
pub(crate) fn read(text: &str) -> Option<Vec<[f64; 2]>> {
    let lines = text.lines().filter(|line| !line.trim().is_empty());
    let points: Option<Vec<[f64; 2]>> = lines
        .map(|line| {
            let parts = line.split([',', ';', '\t', ' ']).filter(|p| !p.is_empty());
            let numbers: Option<Vec<f64>> = parts.map(|part| part.parse().ok()).collect();
            let point: [f64; 2] = numbers?.try_into().ok()?;
            let usable = point.iter().all(|v| v.is_finite() && *v >= 0.0);
            usable.then_some(point)
        })
        .collect();
    points
        .filter(|points| points.len() >= 2 && points.windows(2).all(|pair| pair[0][0] < pair[1][0]))
}

pub(crate) fn write(points: &[[f64; 2]]) -> String {
    let lines = points
        .iter()
        .map(|[rpm, torque]| format!("{rpm}, {torque}"));
    lines.collect::<Vec<_>>().join("\n")
}

pub(crate) enum PointsEvent {
    /// The curve is this now.
    Replaced(Vec<[f64; 2]>),
    Cancelled,
}

pub(crate) struct PointsCard {
    pub(crate) input: Entity<InputState>,
    wrong: bool,
}

impl EventEmitter<PointsEvent> for PointsCard {}

impl PointsCard {
    pub fn new(points: &[[f64; 2]], window: &mut Window, cx: &mut Context<Self>) -> Self {
        let text = write(points);
        let input = cx.new(|cx| {
            let state = InputState::new(window, cx).multi_line().rows(8);
            state.default_value(text)
        });
        let focus = input.focus_handle(cx);
        window.focus(&focus, cx);
        Self {
            input,
            wrong: false,
        }
    }

    fn replace(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        match read(&self.input.read(cx).value()) {
            Some(points) => cx.emit(PointsEvent::Replaced(points)),
            None => {
                self.wrong = true;
                cx.notify();
            }
        }
    }
}

impl Render for PointsCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, danger) = (theme.muted_foreground, theme.danger);
        let line = |text: String, color| div().text_xs().text_color(color).child(text);
        let wrong = self
            .wrong
            .then(|| line(t!("Vehicles.Points.Wrong").to_string(), danger));
        v_flex()
            .w(px(320.0))
            .max_w_full()
            .gap_2()
            .p_3()
            .bg(theme.background)
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius)
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    cx.emit(PointsEvent::Cancelled);
                }
            }))
            .child(
                div()
                    .font_semibold()
                    .child(t!("Vehicles.Points.Title").to_string()),
            )
            .child(line(t!("Vehicles.Points.How").to_string(), muted))
            .child(TextInput::new(&self.input).w_full())
            .children(wrong)
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("replace-points")
                            .debug_selector(|| "replace-points".into())
                            .primary()
                            .small()
                            .label(t!("Vehicles.Points.Replace").to_string())
                            .on_click(cx.listener(Self::replace)),
                    )
                    .child(
                        Button::new("cancel-points")
                            .outline()
                            .small()
                            .label(t!("Vehicles.Points.Cancel").to_string())
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(PointsEvent::Cancelled))),
                    ),
            )
    }
}

/// Over the chart, which cannot be used meanwhile.
pub(crate) fn over(card: &Entity<PointsCard>, cx: &App) -> impl IntoElement + use<> {
    div()
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .p_2()
        .bg(cx.theme().background.opacity(0.6))
        .child(card.clone())
}

#[cfg(test)]
mod tests {
    use super::{read, write};

    #[::core::prelude::v1::test]
    fn points_are_read_from_what_people_paste() {
        let wanted = Some(vec![[1000.0, 95.0], [2500.0, 130.5]]);
        assert_eq!(read("1000, 95\n2500, 130.5\n"), wanted);
        assert_eq!(read("1000\t95\r\n\n2500;130.5"), wanted);
        assert_eq!(read(&write(&wanted.clone().unwrap())), wanted);
        // One point, falling speeds, words, a third number.
        for wrong in ["1000, 95", "2000 1\n1000 2", "rpm nm\n1 2", "1 2 3\n4 5 6"] {
            assert_eq!(read(wrong), None, "{wrong}");
        }
    }
}
