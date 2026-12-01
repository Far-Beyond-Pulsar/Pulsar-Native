//! The frame strip: frame time against the budget with video and process
//! memory under it, one column per frame, or per pixel when there are more
//! frames than pixels (a column then shows its worst frame, so a spike never
//! disappears).

use std::sync::Arc;

use gpui::*;
use profiling_store::Recording;
use ui::PixelsExt as _;

use super::style::{fill_rect, step_curve, step_runs, text, text_width, Palette, Step};
use super::time::{severity, MaxPyramid};
use super::timeline::GUTTER;

pub const HEIGHT: f32 = 132.0;
const TIME_HEIGHT: f32 = 78.0;
/// The widest a single frame's column grows when zoomed in.
const MAX_COLUMN: f32 = 24.0;
/// The fewest frames the strip zooms to.
pub const MIN_FRAMES: usize = 24;
/// Frames shown at first, wide enough to click one: the wheel zooms out to the
/// whole recording.
pub const FIRST_FRAMES: usize = 300;

/// Which frames the strip shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StripView {
    pub first: usize,
    pub count: usize,
}

impl StripView {
    /// [`FIRST_FRAMES`] around `frame`.
    pub fn around(frame: usize, frames: usize) -> Self {
        let total = frames.max(1);
        let count = FIRST_FRAMES.min(total);
        Self {
            first: frame.saturating_sub(count / 2).min(total - count),
            count,
        }
    }

    pub fn all(frames: usize) -> Self {
        Self {
            first: 0,
            count: frames.max(1),
        }
    }

    /// Zoom by `factor` keeping the frame under the fraction `at`.
    pub fn zoom(self, factor: f64, at: f64, frames: usize) -> Self {
        let total = frames.max(1);
        let count =
            ((self.count as f64 * factor).round() as usize).clamp(MIN_FRAMES.min(total), total);
        let anchor = self.first as f64 + self.count as f64 * at;
        let first = (anchor - count as f64 * at).round().max(0.0) as usize;
        Self {
            first: first.min(total - count),
            count,
        }
    }

    pub fn pan(self, by: isize, frames: usize) -> Self {
        let max = frames.max(1).saturating_sub(self.count);
        Self {
            first: self.first.saturating_add_signed(by).min(max),
            ..self
        }
    }

    /// Moved so that `frame` shows.
    pub fn showing(self, frame: usize, frames: usize) -> Self {
        if frame >= self.first && frame < self.first + self.count {
            return self;
        }
        let max = frames.max(1).saturating_sub(self.count);
        Self {
            first: frame.saturating_sub(self.count / 2).min(max),
            ..self
        }
    }

    pub fn column_width(self, plot: f32) -> f32 {
        (plot / self.count.max(1) as f32).min(MAX_COLUMN)
    }

    /// The frames under the pixel column at `x` from the plot's left.
    pub fn frames_at(self, x: f32, plot: f32, frames: usize) -> (usize, usize) {
        let width = self.column_width(plot);
        let last = frames.saturating_sub(1);
        if width >= 1.0 {
            let i = (self.first + (x / width).max(0.0) as usize).min(last);
            (i, i + 1)
        } else {
            let per = self.count as f64 / f64::from(plot.max(1.0));
            let a = self.first + (f64::from(x.max(0.0)) * per) as usize;
            let b = self.first + (f64::from(x.max(0.0) + 1.0) * per) as usize;
            (a.min(last), b.clamp(a + 1, frames.max(1)))
        }
    }
}

pub struct StripScene {
    pub recording: Arc<Recording>,
    pub pyramid: Arc<MaxPyramid>,
    pub stream: usize,
    pub view: StripView,
    pub stream_title: String,
    pub budget_ms: f64,
    pub selected: (usize, usize),
    pub palette: Palette,
}

/// The totals the strip's memory chart shows: the process with the most
/// video memory, and the one with the most private memory.
fn series_for(recording: &Recording, video: bool) -> Option<usize> {
    (0..recording.memory.len())
        .filter_map(|i| {
            let peak = recording.memory[i]
                .points
                .iter()
                .filter_map(|p| {
                    if video {
                        p.video_allocated
                    } else {
                        p.process_private
                    }
                })
                .max()?;
            Some((peak, i))
        })
        .max()
        .map(|p| p.1)
}

pub fn paint(scene: &StripScene, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    let p = scene.palette;
    let (left, top) = (bounds.origin.x.as_f32(), bounds.origin.y.as_f32());
    let width = bounds.size.width.as_f32();
    let plot_left = left + GUTTER;
    let plot = (width - GUTTER).max(1.0);
    fill_rect(window, left, top, width, HEIGHT, p.background);
    let Some(stream) = scene.recording.streams.get(scene.stream) else {
        text(
            window,
            cx,
            "No frame markers in this recording",
            left + 12.0,
            top + 10.0,
            p.muted,
            false,
        );
        return;
    };
    let frames = stream.frames.len();
    let view = scene.view;
    let column = view.column_width(plot);
    // Five budgets tall: a spike of four still reads.
    let ceiling = scene.budget_ms * 5.2 * 1.0e6;
    let y_of = |ns: f64| {
        top + TIME_HEIGHT - 3.0 - (ns.min(ceiling) / ceiling) as f32 * (TIME_HEIGHT - 10.0)
    };

    let columns: Vec<(f32, usize, usize)> = if column >= 1.0 {
        (view.first..(view.first + view.count).min(frames))
            .map(|i| (plot_left + (i - view.first) as f32 * column, i, i + 1))
            .collect()
    } else {
        (0..plot as usize)
            .filter_map(|x| {
                let (a, b) = view.frames_at(x as f32, plot, frames);
                (a < (view.first + view.count).min(frames)).then_some((plot_left + x as f32, a, b))
            })
            .collect()
    };
    for &(x, a, b) in &columns {
        let worst = scene.pyramid.max(a, b);
        let y = y_of(worst as f64);
        let color = p.severity(severity(worst, scene.budget_ms)).opacity(0.8);
        let w = if column > 3.0 {
            column - 1.5
        } else {
            column.max(1.0)
        };
        fill_rect(window, x, y, w, top + TIME_HEIGHT - 3.0 - y, color);
    }
    for (factor, label) in [(1.0, "budget"), (2.0, "2×"), (4.0, "4×")] {
        let ns = scene.budget_ms * factor * 1.0e6;
        let y = y_of(ns);
        let mut x = plot_left;
        while x < left + width {
            fill_rect(window, x, y, 3.0, 1.0, p.foreground.opacity(0.25));
            x += 7.0;
        }
        let label = format!("{label} {:.1}", scene.budget_ms * factor);
        let w = text_width(window, &label);
        text(
            window,
            cx,
            &label,
            plot_left - 8.0 - w,
            y - 7.0,
            p.muted,
            false,
        );
    }
    text(
        window,
        cx,
        "Frame time",
        left + 12.0,
        top + 5.0,
        p.foreground,
        false,
    );
    // The stream, and which of its frames show.
    let clip = Bounds::new(
        point(px(left), px(top)),
        size(px(GUTTER - 56.0), px(TIME_HEIGHT)),
    );
    let shown = (view.count < frames)
        .then(|| format!("{}–{} of {frames}", view.first, view.first + view.count - 1));
    window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
        text(
            window,
            cx,
            &scene.stream_title,
            left + 12.0,
            top + 20.0,
            p.muted,
            false,
        );
        if let Some(shown) = &shown {
            text(window, cx, shown, left + 12.0, top + 35.0, p.muted, false);
        }
    });
    fill_rect(window, left, top + TIME_HEIGHT, width, 1.0, p.border);

    // Memory.
    let memory_top = top + TIME_HEIGHT;
    let bottom = top + HEIGHT - 3.0;
    text(
        window,
        cx,
        "Memory per frame",
        left + 12.0,
        memory_top + 5.0,
        p.foreground,
        false,
    );
    let video = series_for(&scene.recording, true);
    let private = series_for(&scene.recording, false);
    if video.is_none() && private.is_none() {
        text(
            window,
            cx,
            "Not in this recording",
            left + 12.0,
            memory_top + 23.0,
            p.muted,
            false,
        );
    } else {
        let mut x = left + 12.0;
        for (shown, color, label) in [
            (video.is_some(), p.video, "Video"),
            (private.is_some(), p.process, "Process"),
        ] {
            if !shown {
                continue;
            }
            fill_rect(window, x, memory_top + 25.0, 9.0, 9.0, color);
            x += 13.0;
            x += text(window, cx, label, x, memory_top + 22.0, p.muted, false) + 12.0;
        }
        let peak = |series: Option<usize>, video: bool| {
            series
                .map(|i| {
                    scene.recording.memory[i]
                        .points
                        .iter()
                        .filter_map(|m| {
                            if video {
                                m.video_reserved.or(m.video_allocated)
                            } else {
                                m.process_private
                            }
                        })
                        .max()
                        .unwrap_or(0)
                })
                .unwrap_or(0)
        };
        // One axis for both, rounded up to 4 GB.
        let max = peak(video, true).max(peak(private, false)).max(1);
        let max = max.div_ceil(4 << 30) * (4 << 30);
        let y_of = |v: u64| bottom - (v as f64 / max as f64) as f32 * (HEIGHT - TIME_HEIGHT - 8.0);
        let label = format!("{} GB", max >> 30);
        let w = text_width(window, &label);
        text(
            window,
            cx,
            &label,
            plot_left - 8.0 - w,
            memory_top + 4.0,
            p.muted,
            false,
        );
        text(
            window,
            cx,
            "0",
            plot_left - 15.0,
            bottom - 13.0,
            p.muted,
            false,
        );
        for (series, is_video, color, filled) in [
            (video, true, p.video, true),
            (private, false, p.process, false),
        ] {
            let Some(series) = series else { continue };
            let memory = &scene.recording.memory[series];
            let step = column.max(1.0);
            let runs = step_runs(columns.iter().map(|&(x, a, b)| {
                let frame = if b - a > 1 { b - 1 } else { a };
                let point = stream
                    .frames
                    .get(frame)
                    .and_then(|f| memory.at(f.end_ns()))?;
                let v = if is_video {
                    point.video_allocated
                } else {
                    point.process_private
                }?;
                Some(Step {
                    x0: x,
                    x1: x + step,
                    y: y_of(v),
                })
            }));
            step_curve(
                window,
                &runs,
                bottom,
                filled.then(|| color.opacity(0.19)),
                color,
            );
        }
    }

    // Lost data and the selection.
    let x_of_frame = |i: usize| {
        let offset = i as f64 - view.first as f64;
        plot_left
            + if column >= 1.0 {
                offset as f32 * column
            } else {
                (offset / view.count as f64) as f32 * plot
            }
    };
    for gap in &scene.recording.gaps {
        let Some(frame) = stream.frame_at(gap.start_ns) else {
            continue;
        };
        if frame >= view.first && frame < view.first + view.count {
            fill_rect(window, x_of_frame(frame), top + 1.0, 2.0, 5.0, p.bad);
        }
    }
    let (a, b) = scene.selected;
    if b >= view.first && a < view.first + view.count {
        let x0 = x_of_frame(a.max(view.first));
        let x1 = x_of_frame((b + 1).min(view.first + view.count)).max(x0 + 2.0);
        window.paint_quad(quad(
            Bounds::new(
                point(px(x0), px(top + 1.0)),
                size(px(x1 - x0), px(HEIGHT - 2.0)),
            ),
            px(0.0),
            p.selection,
            px(1.0),
            p.selection_border,
            BorderStyle::default(),
        ));
    }
    fill_rect(window, left, top + HEIGHT - 1.0, width, 1.0, p.border);
}

#[cfg(test)]
mod tests {
    // Not `super::*`: GPUI's `test` macro would replace `#[test]`.
    use super::{StripView, MIN_FRAMES};

    #[test]
    fn every_frame_is_under_some_pixel_and_zoom_keeps_the_anchor() {
        let view = StripView::all(100_000);
        let mut next = 0;
        for x in 0..1200 {
            let (a, b) = view.frames_at(x as f32, 1200.0, 100_000);
            assert!(a <= next && b > a);
            next = next.max(b);
        }
        assert!(next >= 99_900);
        let zoomed = view.zoom(0.1, 0.5, 100_000);
        assert_eq!(zoomed.count, 10_000);
        assert_eq!(zoomed.first + zoomed.count / 2, 50_000);
        assert_eq!(view.zoom(0.0, 0.0, 100_000).count, MIN_FRAMES);
        assert_eq!(zoomed.showing(3, 100_000).first, 0);
        let (a, b) = StripView::all(30).frames_at(500.0, 1200.0, 30);
        assert_eq!((a, b), (20, 21));
    }
}
