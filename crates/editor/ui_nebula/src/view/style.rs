//! Colours of the build views and small painting helpers.
//!
//! Surfaces, lines and states are the theme's tokens. The kinds of job use a
//! series of their own, which the theme has no tokens for.

use gpui::*;
use ui::theme::Theme;
use ui::PixelsExt as _;

/// The colours job kinds are told apart by.
pub const SERIES: [u32; 6] = [0x3987e5, 0x199e70, 0x9085e9, 0xd55181, 0xc98500, 0x2aa7b8];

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

/// The colour of the kind of a job, which its title begins with ("Lightmap:
/// Courtyard"). The same kind always has the same colour.
pub fn series_of(title: &str) -> Hsla {
    let kind = title.split([':', ' ']).next().unwrap_or(title);
    let hash = kind.bytes().fold(0x811c_9dc5_u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    });
    rgb(SERIES[hash as usize % SERIES.len()]).into()
}

/// The colours of a load, from idle to full, and the share each stands for. It
/// ends in orange, as red is a failure.
const HEAT: [(f32, u32); 5] = [
    (0.0, 0x1f28de),
    (0.25, 0x67e8f0),
    (0.5, 0x70e650),
    (0.75, 0xf0e45a),
    (1.0, 0xf97316),
];

/// The colour of a load between 0 (idle) and 1 (full). Numbers on it are drawn
/// with [`ink_on`], which reads on all of them.
pub fn heat(load: f32) -> Hsla {
    let load = load.clamp(0.0, 1.0);
    let at = HEAT.iter().position(|stop| load <= stop.0).unwrap_or(4);
    let (to, above) = HEAT[at.max(1)];
    let (from, below) = HEAT[at.max(1) - 1];
    let share = (load - from) / (to - from);
    mix(rgb(below).into(), rgb(above).into(), share)
}

/// The name of the unit a job builds, as its bar says it: the title without
/// the kind before it, which the colour says.
pub fn unit_of(title: &str) -> &str {
    let named = title
        .split_once(": ")
        .map(|(_, unit)| unit)
        .or_else(|| title.strip_prefix("rustc "));
    named.filter(|unit| !unit.is_empty()).unwrap_or(title)
}

/// [`unit_of`] without the version of a crate, for a bar, which has little
/// room: "serde" of "Crate: serde 1.0.230".
#[cfg(any(feature = "cluster", test))]
pub fn short_unit_of(title: &str) -> &str {
    let unit = unit_of(title);
    match unit.rsplit_once(' ') {
        Some((name, version)) if version.starts_with(|c: char| c.is_ascii_digit()) => name,
        _ => unit,
    }
}

/// The relative luminance of an opaque colour, as contrast is judged.
fn luminance(color: Hsla) -> f32 {
    let c: Rgba = color.into();
    let linear = |v: f32| {
        if v <= 0.040_45 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
}

/// Black or white, whichever reads better on `fill`.
pub fn ink_on(fill: Hsla) -> Hsla {
    // The contrast with black is (L + 0.05) / 0.05 and with white
    // 1.05 / (L + 0.05); they are equal at this luminance.
    if luminance(fill) > 0.179 {
        black()
    } else {
        white()
    }
}

/// The colours of the build views, taken once per frame.
#[derive(Clone, Copy)]
pub struct Palette {
    pub background: Hsla,
    pub foreground: Hsla,
    pub muted: Hsla,
    pub border: Hsla,
    /// Machine rows and meter tracks.
    pub secondary: Hsla,
    pub tooltip: Hsla,
    pub good: Hsla,
    pub warn: Hsla,
    pub bad: Hsla,
    /// The part of the load strip the timeline shows.
    pub selection: Hsla,
    pub selection_border: Hsla,
}

impl Palette {
    pub fn new(theme: &Theme) -> Self {
        let (background, foreground) = (theme.background, theme.foreground);
        Self {
            background,
            foreground,
            muted: mix(theme.muted_foreground, foreground, 0.17),
            border: theme.border,
            secondary: theme.secondary,
            tooltip: mix(background, foreground, 0.021),
            good: theme.green,
            warn: theme.yellow,
            bad: theme.red,
            selection: theme.list_active,
            selection_border: theme.list_active_border,
        }
    }

    /// The colour of a share of use, from idle through half to full.
    pub fn usage(&self, share: f32) -> Hsla {
        let share = share.clamp(0.0, 1.0);
        let full = if share < 0.5 {
            mix(self.good, self.warn, share * 2.0)
        } else {
            mix(self.warn, self.bad, share * 2.0 - 1.0)
        };
        // An idle lane is nearly the colour of the surface.
        let idle = Hsla {
            a: 1.0,
            ..self.secondary
        };
        mix(idle, full, (share * 5.0).min(1.0))
    }
}

pub fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
    Bounds::new(point(px(x), px(y)), size(px(w.max(0.0)), px(h.max(0.0))))
}

/// One column of a stepped curve: from `x0` to `x1` at height `y`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Step {
    pub x0: f32,
    pub x1: f32,
    pub y: f32,
}

/// Join neighbouring columns of one height into one step.
pub fn steps(columns: impl IntoIterator<Item = Step>) -> Vec<Step> {
    let mut out: Vec<Step> = Vec::new();
    for next in columns {
        match out.last_mut() {
            Some(last) if last.y == next.y => last.x1 = next.x1,
            _ => out.push(next),
        }
    }
    out
}

/// The area under a stepped curve down to `base`, as one shape.
///
/// Never as a rectangle per pixel column: the UI layers overlapping rectangles
/// one above the other, so a few thousand of them cost milliseconds of CPU.
pub fn fill_steps(window: &mut Window, steps: &[Step], base: f32, color: Hsla) {
    let (Some(first), Some(last)) = (steps.first(), steps.last()) else {
        return;
    };
    let at = |x: f32, y: f32| point(px(x), px(y));
    let mut area = PathBuilder::fill();
    area.move_to(at(first.x0, base));
    for step in steps {
        area.line_to(at(step.x0, step.y));
        area.line_to(at(step.x1, step.y));
    }
    area.line_to(at(last.x1, base));
    area.close();
    if let Ok(area) = area.build() {
        window.paint_path(area, color);
    }
}

/// A filled rectangle painted by the window.
pub fn fill_rect(window: &mut Window, x: f32, y: f32, w: f32, h: f32, color: Hsla) {
    if w > 0.0 && h > 0.0 {
        window.paint_quad(fill(rect(x, y, w, h), color));
    }
}

/// The x of a window position relative to `bounds`, in pixels.
pub fn local_x(at: Point<Pixels>, bounds: Bounds<Pixels>) -> f32 {
    (at.x - bounds.origin.x).as_f32()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_bar_says_the_unit_and_not_its_kind() {
        use super::{short_unit_of, unit_of};
        assert_eq!(unit_of("rustc serde_json"), "serde_json");
        assert_eq!(unit_of("Texture: brick"), "brick");
        assert_eq!(unit_of("cargo build"), "cargo build");
        assert_eq!(unit_of("rustc "), "rustc ");
        assert_eq!(short_unit_of("Crate: serde 1.0.230"), "serde");
        assert_eq!(short_unit_of("Texture: brick wall"), "brick wall");
    }

    // Not `super::*`: GPUI's `test` macro would replace `#[test]`.
    use super::{ink_on, luminance, series_of, steps, Step};
    use gpui::{hsla, Hsla};

    fn contrast(a: Hsla, b: Hsla) -> f32 {
        let (a, b) = (luminance(a) + 0.05, luminance(b) + 0.05);
        a.max(b) / a.min(b)
    }

    #[test]
    fn a_label_reads_on_every_colour() {
        for h in 0..36 {
            for s in 0..=5 {
                for l in 0..=20 {
                    let fill = hsla(h as f32 / 36.0, s as f32 / 5.0, l as f32 / 20.0, 1.0);
                    let ratio = contrast(fill, ink_on(fill));
                    assert!(ratio >= 4.5, "{fill:?}: {ratio}");
                }
            }
        }
    }

    #[test]
    fn a_kind_keeps_its_colour_and_a_flat_curve_is_one_step() {
        assert_eq!(series_of("Lightmap: A"), series_of("Lightmap: B"));
        let column = |x: f32, y| Step {
            x0: x,
            x1: x + 1.0,
            y,
        };
        let joined = steps((0..500).map(|x| column(x as f32, 10.0)));
        assert_eq!(
            joined,
            [Step {
                x0: 0.0,
                x1: 500.0,
                y: 10.0
            }]
        );
    }
}
