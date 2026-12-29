//! The profiler's look, as the approved design draws it, and small painting
//! helpers.
//!
//! Surfaces, lines and the budget colours are the theme's tokens (in the
//! default dark theme they are exactly the design's values; the budget colours
//! are the theme's base green, yellow and red, not its tinted
//! success/warning/danger backgrounds). The span kinds and the memory curves
//! use the design's own series palette, which the theme has no tokens for.

use gpui::*;
use ui::button::{Button, ButtonCustomVariant, ButtonRounded, ButtonVariants as _};
use ui::theme::Theme;
use ui::PixelsExt as _;
use ui::{Icon, IconName, Sizable as _, Size};

pub use super::interpret::SpanKind;
use super::time::Severity;

/// The design's series colours.
mod series {
    pub const CPU: u32 = 0x3987e5;
    pub const GPU: u32 = 0xd95926;
    pub const RENDERING: u32 = 0x199e70;
    pub const RUNTIME: u32 = 0x9085e9;
    pub const INTERFACE: u32 = 0xd55181;
    pub const LOCK: u32 = 0xc98500;
    pub const IDLE: u32 = 0x2b2b2b;
}

/// Text sizes of the design, in pixels.
pub const TEXT: f32 = 12.0;
pub const SMALL: f32 = ui_gpu_canvas::TEXT_SIZE;
/// The height of a tab bar.
pub const TABS_HEIGHT: f32 = 26.0;
/// The corner radius of the design's controls.
pub const RADIUS: f32 = 6.0;

pub fn mix(a: Hsla, b: Hsla, t: f32) -> Hsla {
    let (a, b): (Rgba, Rgba) = (a.into(), b.into());
    Rgba {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
    .into()
}

fn hex(value: u32) -> Hsla {
    rgb(value).into()
}

/// The colours of the profiler, taken once per frame.
#[derive(Clone, Copy)]
pub struct Palette {
    pub background: Hsla,
    pub foreground: Hsla,
    /// Quiet text.
    pub muted: Hsla,
    /// Group names and unrecorded things: between quiet and full text.
    pub subtle: Hsla,
    pub border: Hsla,
    /// The outline of a control that is on.
    pub strong_border: Hsla,
    /// Tab bars, group rows and meter tracks.
    pub secondary: Hsla,
    /// The fill of a control that is on.
    pub pressed: Hsla,
    /// Table headers and row lines.
    pub head: Hsla,
    pub row_line: Hsla,
    /// Hovered and selected rows.
    pub active: Hsla,
    pub active_border: Hsla,
    pub tooltip: Hsla,
    pub good: Hsla,
    pub warn: Hsla,
    pub bad: Hsla,
    /// The selected frames in the strip.
    pub selection: Hsla,
    pub selection_border: Hsla,
    pub video: Hsla,
    pub process: Hsla,
    pub meter: Hsla,
    pub map_tile: Hsla,
}

impl Palette {
    pub fn new(theme: &Theme) -> Self {
        let (background, foreground) = (theme.background, theme.foreground);
        Self {
            background,
            foreground,
            muted: mix(theme.muted_foreground, foreground, 0.17),
            subtle: mix(theme.muted_foreground, foreground, 0.36),
            border: theme.border,
            strong_border: mix(theme.border, foreground, 0.123),
            secondary: theme.secondary,
            pressed: theme.muted,
            head: mix(background, theme.secondary, 0.77),
            row_line: mix(background, theme.border, 0.57),
            active: theme.list_active,
            active_border: theme.list_active_border,
            tooltip: mix(background, foreground, 0.021),
            good: theme.green,
            warn: theme.yellow,
            bad: theme.red,
            selection: hsla(205.0 / 360.0, 0.90, 0.74, 0.20),
            selection_border: hsla(205.0 / 360.0, 0.85, 0.70, 0.75),
            video: hex(series::CPU),
            process: hex(series::LOCK),
            meter: hex(series::CPU),
            map_tile: mix(background, hex(series::CPU), 0.28),
        }
    }

    pub fn of(&self, kind: SpanKind) -> Hsla {
        hex(match kind {
            SpanKind::Cpu => series::CPU,
            SpanKind::Gpu => series::GPU,
            SpanKind::Rendering => series::RENDERING,
            SpanKind::Runtime => series::RUNTIME,
            SpanKind::Interface => series::INTERFACE,
            SpanKind::LockWait => series::LOCK,
            SpanKind::IdleWait => series::IDLE,
        })
    }

    pub fn severity(&self, s: Severity) -> Hsla {
        match s {
            Severity::Within => self.good,
            Severity::Over => self.warn,
            Severity::FarOver => self.bad,
        }
    }

    /// The colour of a memory change: growth warns, a release is good.
    pub fn change(&self, delta: i64) -> Hsla {
        match delta {
            0 => self.muted,
            d if d > 0 => self.warn,
            _ => self.good,
        }
    }
}

/// A toolbar control as the design draws it: 24 px high, a thin rounded
/// border, filled while it is on. A [`Button`], so it can open a menu.
pub fn control(id: &'static str, on: bool, p: &Palette, cx: &App) -> Button {
    let look = ButtonCustomVariant::new(cx)
        .color(if on { p.pressed } else { p.background })
        .foreground(p.foreground)
        .border(if on { p.strong_border } else { p.border })
        .hover(if on { p.pressed } else { p.secondary })
        .active(p.pressed);
    Button::new(id)
        .custom(look)
        .with_size(Size::Size(px(24.0)))
        .rounded(ButtonRounded::Size(px(RADIUS)))
}

/// The text of a [`control`].
pub fn caption(text: impl Into<SharedString>) -> Div {
    // The button pads 5 px on each side; the design pads 10.
    div()
        .px(px(5.0))
        .text_size(px(TEXT))
        .line_height(px(16.0))
        .whitespace_nowrap()
        .child(text.into())
}

/// The text and chevron of a [`control`] that opens a menu.
pub fn choice(text: SharedString, min_width: f32) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .min_w(px(min_width))
        .child(caption(text))
        .child(
            div()
                .mr(px(3.0))
                .child(Icon::new(IconName::ChevronDown).with_size(Size::Size(px(12.0)))),
        )
}

/// The previous and next buttons' filled triangle.
pub fn triangle(right: bool, color: Hsla) -> Div {
    div().w(px(22.0)).h(px(12.0)).px(px(6.0)).child(
        canvas(
            move |_, _, _| {},
            move |b, _, window, _| {
                let (x, y) = (b.origin.x.as_f32(), b.origin.y.as_f32());
                let (tip, base) = if right { (x + 10.0, x) } else { (x, x + 10.0) };
                let mut path = PathBuilder::fill();
                path.move_to(point(px(tip), px(y + 6.0)));
                path.line_to(point(px(base), px(y + 1.0)));
                path.line_to(point(px(base), px(y + 11.0)));
                path.line_to(point(px(tip), px(y + 6.0)));
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            },
        )
        .size_full(),
    )
}

pub fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
    Bounds::new(point(px(x), px(y)), size(px(w.max(0.0)), px(h.max(0.0))))
}

/// One tab of the design's tab bars; add the click.
pub fn tab(title: &'static str, on: bool, p: &Palette) -> Stateful<Div> {
    div()
        .id(title)
        .h_full()
        .flex()
        .items_center()
        .px(px(14.0))
        .text_size(px(TEXT))
        .whitespace_nowrap()
        .cursor_pointer()
        .border_r_1()
        .border_color(p.border)
        .bg(if on { p.background } else { p.secondary })
        .text_color(if on { p.foreground } else { p.muted })
        .child(title)
}

/// A filled rectangle.
pub fn fill_rect(window: &mut Window, x: f32, y: f32, w: f32, h: f32, color: Hsla) {
    if w > 0.0 && h > 0.0 {
        window.paint_quad(fill(rect(x, y, w, h), color));
    }
}

/// One column of a stepped curve: from `x0` to `x1` at height `y`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Step {
    pub x0: f32,
    pub x1: f32,
    pub y: f32,
}

/// Join columns that touch into runs, and neighbours of one height into one
/// step. A gap in the columns (no data) starts a new run.
pub fn step_runs(columns: impl IntoIterator<Item = Option<Step>>) -> Vec<Vec<Step>> {
    let mut runs: Vec<Vec<Step>> = Vec::new();
    let mut open = false;
    for column in columns {
        let Some(next) = column else {
            open = false;
            continue;
        };
        match runs.last_mut().filter(|_| open) {
            Some(run) => match run.last_mut() {
                Some(last) if last.y == next.y => last.x1 = next.x1,
                Some(last) => {
                    last.x1 = next.x0;
                    run.push(next);
                }
                None => run.push(next),
            },
            None => runs.push(vec![next]),
        }
        open = true;
    }
    runs
}

/// A stepped curve as two shapes per run: the area down to `base` (when
/// `fill` is given) and the line along its top.
///
/// Never as a rectangle per pixel column: the UI layers overlapping rectangles
/// one above the other, so a few thousand of them cost milliseconds of CPU and
/// split the GPU's drawing into as many pieces, however little they show.
pub fn step_curve(
    window: &mut Window,
    runs: &[Vec<Step>],
    base: f32,
    fill: Option<Hsla>,
    line: Hsla,
) {
    let at = |x: f32, y: f32| point(px(x), px(y));
    for run in runs {
        let (Some(first), Some(last)) = (run.first(), run.last()) else {
            continue;
        };
        if let Some(fill) = fill {
            let mut area = PathBuilder::fill();
            area.move_to(at(first.x0, base));
            for step in run {
                area.line_to(at(step.x0, step.y));
                area.line_to(at(step.x1, step.y));
            }
            area.line_to(at(last.x1, base));
            area.close();
            if let Ok(area) = area.build() {
                window.paint_path(area, fill);
            }
        }
        let mut top = PathBuilder::stroke(px(2.0));
        top.move_to(at(first.x0, first.y));
        for step in run {
            top.line_to(at(step.x0, step.y));
            top.line_to(at(step.x1, step.y));
        }
        if let Ok(top) = top.build() {
            window.paint_path(top, line);
        }
    }
}

/// One line of text with its top-left at (`x`, `y`); returns its width.
pub fn text(
    window: &mut Window,
    cx: &mut App,
    content: &str,
    x: f32,
    y: f32,
    color: Hsla,
    bold: bool,
) -> f32 {
    let line = shape(window, content, color, bold);
    let width = line.width.as_f32();
    let _ = line.paint(point(px(x), px(y)), px(14.0), window, cx);
    width
}

pub fn text_width(window: &mut Window, content: &str) -> f32 {
    shape(window, content, black(), false).width.as_f32()
}

fn shape(window: &mut Window, content: &str, color: Hsla, bold: bool) -> ShapedLine {
    // A label is one line whatever the name holds.
    let content: SharedString = if content.contains(['\n', '\r']) {
        content.replace(['\n', '\r'], " ").into()
    } else {
        content.to_owned().into()
    };
    let mut font = window.text_style().font();
    if bold {
        font.weight = FontWeight::SEMIBOLD;
    }
    let run = TextRun {
        len: content.len(),
        font,
        color: color.into(),
        background_color: None,
        underline: None,
        strikethrough: None,
        letter_spacing: None,
    };
    window
        .text_system()
        .shape_line(content, px(SMALL), &[run], None)
}

#[cfg(test)]
mod tests {
    // Not `super::*`: GPUI's `test` macro would replace `#[test]`.
    use super::{step_runs, Step};

    #[test]
    fn a_flat_curve_is_one_step_and_a_hole_starts_a_new_run() {
        let column = |x: f32, y| {
            Some(Step {
                x0: x,
                x1: x + 1.0,
                y,
            })
        };
        let mut columns: Vec<_> = (0..500).map(|x| column(x as f32, 10.0)).collect();
        columns.extend((500..600).map(|x| column(x as f32, 4.0)));
        columns.push(None);
        columns.push(column(700.0, 4.0));
        let runs = step_runs(columns);
        assert_eq!(runs.len(), 2);
        assert_eq!(
            runs[0],
            [
                Step {
                    x0: 0.0,
                    x1: 500.0,
                    y: 10.0
                },
                Step {
                    x0: 500.0,
                    x1: 600.0,
                    y: 4.0
                },
            ]
        );
        assert_eq!(
            runs[1],
            [Step {
                x0: 700.0,
                x1: 701.0,
                y: 4.0
            }]
        );
    }
}
