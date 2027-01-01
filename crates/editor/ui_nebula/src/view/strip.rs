//! The cluster load strip: how many lanes were taken over the whole build,
//! with the part the timeline shows marked on it.

use std::sync::Arc;

use gpui::*;
use ui::PixelsExt as _;

use super::queries::Load;
use super::style::{fill_rect, fill_steps, steps, Palette, Step};
use super::time::Window as TimeWindow;
use super::timeline::GUTTER;

pub const HEIGHT: f32 = 64.0;

/// The time at the x of a window position over a strip at `bounds`.
pub fn time_at(load: &Load, bounds: Bounds<Pixels>, x: Pixels) -> f64 {
    let plot = (bounds.size.width.as_f32() - GUTTER).max(1.0);
    let at = ((x - bounds.origin.x).as_f32() - GUTTER) / plot;
    load.t0 as f64 + f64::from(at.clamp(0.0, 1.0)) * (load.t1 - load.t0) as f64
}

pub struct StripScene {
    pub load: Option<Arc<Load>>,
    pub window: TimeWindow,
    pub palette: Palette,
}

pub fn paint(scene: &StripScene, bounds: Bounds<Pixels>, window: &mut Window) {
    let p = scene.palette;
    let (left, top) = (bounds.origin.x.as_f32(), bounds.origin.y.as_f32());
    let width = bounds.size.width.as_f32();
    let plot_left = left + GUTTER;
    let plot = (width - GUTTER).max(1.0);
    fill_rect(window, left, top, width, HEIGHT, p.background);
    let Some(load) = &scene.load else {
        return;
    };
    let lanes = load.lanes.max(1) as f32;
    let base = top + HEIGHT - 4.0;
    let column = plot / load.buckets.len().max(1) as f32;
    let profile = steps(load.buckets.iter().enumerate().map(|(i, &busy)| Step {
        x0: plot_left + i as f32 * column,
        x1: plot_left + (i + 1) as f32 * column,
        y: base - (busy / lanes).min(1.0) * (HEIGHT - 10.0),
    }));
    fill_steps(window, &profile, base, p.good.opacity(0.55));
    // The part of the build the timeline shows.
    let x_of = |t: f64| {
        let at = (t - load.t0 as f64) / (load.t1.max(load.t0 + 1) - load.t0) as f64;
        plot_left + at.clamp(0.0, 1.0) as f32 * plot
    };
    let (x0, x1) = (x_of(scene.window.start), x_of(scene.window.end));
    window.paint_quad(quad(
        Bounds::new(
            point(px(x0), px(top + 1.0)),
            size(px((x1 - x0).max(2.0)), px(HEIGHT - 2.0)),
        ),
        px(0.0),
        p.selection.opacity(0.35),
        px(1.0),
        p.selection_border,
        BorderStyle::default(),
    ));
    fill_rect(window, left, top + HEIGHT - 1.0, width, 1.0, p.border);
}
