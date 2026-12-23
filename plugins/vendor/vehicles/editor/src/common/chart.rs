//! Axes, lines and labels painted into a `canvas`, in the theme's colours.

use gpui::{
    App, Bounds, Hsla, PathBuilder, Pixels, Point, SharedString, TextRun, Window, point, px, quad,
    size, transparent_black,
};
use ui::ActiveTheme as _;

const FONT: f32 = 11.0;
const LINE: f32 = 14.0;

/// One axis: from, to, and how far apart its marks are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Axis {
    pub from: f32,
    pub to: f32,
    pub step: f32,
}

impl Axis {
    pub const fn new(from: f32, to: f32, step: f32) -> Self {
        Self { from, to, step }
    }

    /// From 0 (or below, when `low` is) to at least `high`, with round marks.
    pub fn around(low: f32, high: f32) -> Self {
        let span = (high.max(0.0) - low.min(0.0)).max(1.0e-3);
        let size = 10.0f32.powf((span / 4.0).log10().floor());
        let steps = [1.0, 2.0, 5.0, 10.0].map(|s| s * size);
        let step = steps.into_iter().find(|s| span / s <= 4.0);
        let step = step.unwrap_or(steps[3]);
        Self {
            from: (low.min(0.0) / step).floor() * step,
            to: (high.max(0.0) / step).ceil().max(1.0) * step,
            step,
        }
    }

    fn marks(self) -> impl Iterator<Item = f32> {
        let count = ((self.to - self.from) / self.step + 0.5).clamp(0.0, 40.0) as usize;
        (0..=count).map(move |i| self.from + self.step * i as f32)
    }

    fn label(self, value: f32) -> SharedString {
        let digits = (-self.step.log10().floor()).clamp(0.0, 3.0) as usize;
        // No "-0".
        let value = if value.abs() < self.step * 1.0e-3 {
            0.0
        } else {
            value
        };
        format!("{value:.digits$}").into()
    }
}

/// Where values lie in a painted chart.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plot {
    pub area: Bounds<Pixels>,
    pub x: Axis,
    pub y: Axis,
}

impl Plot {
    /// The chart in `bounds`, with room left for its marks: left, top, right,
    /// bottom.
    pub fn new(bounds: Bounds<Pixels>, room: [f32; 4], x: Axis, y: Axis) -> Self {
        let [left, top, right, bottom] = room.map(px);
        let width = (bounds.size.width - left - right).max(px(1.0));
        let height = (bounds.size.height - top - bottom).max(px(1.0));
        let origin = bounds.origin + point(left, top);
        Self {
            area: Bounds::new(origin, size(width, height)),
            x,
            y,
        }
    }

    pub fn at(&self, x: f32, y: f32) -> Point<Pixels> {
        let across = (x - self.x.from) / (self.x.to - self.x.from);
        let up = (y - self.y.from) / (self.y.to - self.y.from);
        point(
            self.area.left() + self.area.size.width * across,
            self.area.bottom() - self.area.size.height * up,
        )
    }

    /// The values at a place, kept inside the axes.
    pub fn value(&self, at: Point<Pixels>) -> (f32, f32) {
        let across = (at.x - self.area.left()) / self.area.size.width;
        let up = (self.area.bottom() - at.y) / self.area.size.height;
        (
            self.x.from + across.clamp(0.0, 1.0) * (self.x.to - self.x.from),
            self.y.from + up.clamp(0.0, 1.0) * (self.y.to - self.y.from),
        )
    }

    /// The grid with its marks, and what the horizontal axis is.
    pub fn grid(&self, along: Option<SharedString>, window: &mut Window, cx: &mut App) {
        let (line_color, muted) = (cx.theme().border, cx.theme().muted_foreground);
        let area = self.area;
        for x in self.x.marks() {
            let at = self.at(x, self.y.from);
            line(&[at, point(at.x, area.top())], 1.0, line_color, window);
            let below = at + point(px(0.0), px(3.0));
            text(self.x.label(x), below, Align::Centre, muted, window, cx);
        }
        for y in self.y.marks() {
            let at = self.at(self.x.from, y);
            line(&[at, point(area.right(), at.y)], 1.0, line_color, window);
            let beside = at - point(px(6.0), px(LINE * 0.5));
            text(self.y.label(y), beside, Align::Right, muted, window, cx);
        }
        if let Some(along) = along {
            let below = point(area.center().x, area.bottom() + px(3.0 + LINE));
            text(along, below, Align::Centre, muted, window, cx);
        }
    }
}

pub fn line(points: &[Point<Pixels>], width: f32, color: Hsla, window: &mut Window) {
    stroke(points, PathBuilder::stroke(px(width)), color, window);
}

pub fn dashed(points: &[Point<Pixels>], width: f32, color: Hsla, window: &mut Window) {
    let builder = PathBuilder::stroke(px(width)).dash_array(&[px(6.0), px(4.0)]);
    stroke(points, builder, color, window);
}

fn stroke(points: &[Point<Pixels>], mut path: PathBuilder, color: Hsla, window: &mut Window) {
    let [first, rest @ ..] = points else { return };
    if rest.is_empty() {
        return;
    }
    path.move_to(*first);
    for point in rest {
        path.line_to(*point);
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

pub fn dot(at: Point<Pixels>, radius: f32, fill: Hsla, edge: Option<Hsla>, window: &mut Window) {
    let radius = px(radius);
    window.paint_quad(quad(
        Bounds::new(at - point(radius, radius), size(radius * 2.0, radius * 2.0)),
        radius,
        fill,
        if edge.is_some() { px(2.0) } else { px(0.0) },
        edge.unwrap_or(transparent_black()),
        gpui::BorderStyle::default(),
    ));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Centre,
    Right,
}

/// One line of small text with its top at `at`.
pub fn text(
    text: impl Into<SharedString>,
    at: Point<Pixels>,
    align: Align,
    color: Hsla,
    window: &mut Window,
    cx: &mut App,
) {
    let text: SharedString = text.into();
    let run = TextRun {
        len: text.len(),
        font: window.text_style().font(),
        color: color.into(),
        background_color: None,
        underline: None,
        strikethrough: None,
        letter_spacing: None,
    };
    let shaped = window
        .text_system()
        .shape_line(text, px(FONT), &[run], None);
    let back = match align {
        Align::Left => px(0.0),
        Align::Centre => shaped.width * 0.5,
        Align::Right => shaped.width,
    };
    if let Err(error) = shaped.paint(point(at.x - back, at.y), px(LINE), window, cx) {
        tracing::warn!("vehicles: a chart label is not painted: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::{Axis, Plot};
    use gpui::{Bounds, point, px, size};

    #[::core::prelude::v1::test]
    fn an_axis_has_round_marks_around_its_values() {
        let axis = Axis::around(-3.0, 87.0);
        assert_eq!((axis.from, axis.to, axis.step), (-50.0, 100.0, 50.0));
        let axis = Axis::around(0.0, 0.0);
        assert!(axis.to > axis.from && axis.marks().count() < 8);
        assert_eq!(Axis::new(0.0, 0.5, 0.1).label(0.3), "0.3");
    }

    #[::core::prelude::v1::test]
    fn a_place_and_its_value_are_the_same() {
        let bounds = Bounds::new(point(px(10.0), px(20.0)), size(px(400.0), px(300.0)));
        let (x, y) = (Axis::new(0.0, 25.0, 5.0), Axis::new(0.0, 1.6, 0.4));
        let plot = Plot::new(bounds, [40.0, 20.0, 10.0, 30.0], x, y);
        let (x, y) = plot.value(plot.at(8.0, 1.05));
        assert!((x - 8.0).abs() < 1.0e-3 && (y - 1.05).abs() < 1.0e-3);
    }
}
