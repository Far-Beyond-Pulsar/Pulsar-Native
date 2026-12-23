//! The picture beside a result: the same test before and now.

use std::sync::Arc;

use gpui::{
    App, Bounds, Hsla, IntoElement, Pixels, SharedString, Styled as _, Window, canvas, point, px,
};
use rust_i18n::t;
use ui::ActiveTheme as _;
use vehicles_sim::bench::{Driver, Outcome, Test};

use super::bench::{Drive, Shown};
use super::chart::{self, Align, Axis, Plot};
use super::words;

/// Points a line is drawn with at most.
const POINTS: usize = 240;

/// `before` is drawn only when something changed.
pub fn element(shown: &Shown, changed: bool, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let (old, new) = (theme.muted_foreground, theme.info);
    let mut drives: Vec<(Arc<Drive>, Hsla)> = Vec::new();
    if let (true, Ok(before)) = (changed, &shown.before) {
        drives.push((before.clone(), old));
    }
    if let Ok(now) = &shown.now {
        drives.push((now.clone(), new));
    }
    let test = shown.test;
    canvas(
        |_, _, _| (),
        move |bounds, (), window, cx| {
            if drives.is_empty() {
                return;
            }
            paint(test, &drives, bounds, window, cx);
            if changed {
                let mut at = point(bounds.right() - px(4.0), bounds.top());
                for (label, color) in [
                    (t!("Vehicles.Picture.Now"), new),
                    (t!("Vehicles.Picture.Before"), old),
                ] {
                    chart::text(label.to_string(), at, Align::Right, color, window, cx);
                    at.x -= px(40.0);
                }
            }
        },
    )
    .size_full()
}

fn paint(
    test: Test,
    drives: &[(Arc<Drive>, Hsla)],
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let foreground = cx.theme().foreground;
    let title = |text: String, window: &mut Window, cx: &mut App| {
        chart::text(text, bounds.origin, Align::Left, foreground, window, cx);
    };
    match test {
        Test::Corner => {
            title(t!("Vehicles.Picture.Path").to_string(), window, cx);
            path(drives, bounds, window, cx);
        }
        Test::Jump => {
            // The axle that went furthest past its stop now.
            let axle = drives.last().map_or(0, |(drive, _)| worst_axle(drive));
            let count = drives.last().map_or(1, |(drive, _)| drive.spec.axles.len());
            let name = words::axle(axle, count);
            title(
                t!("Vehicles.Picture.Travel", axle = name).to_string(),
                window,
                cx,
            );
            let stop = |drive: &Drive| {
                let wheel = drive.spec.wheels.iter().find(|w| w.axle == axle);
                wheel.map_or(0.0, |w| w.suspension.bump * 1000.0)
            };
            let used = |drive: &Drive, sample: usize| {
                let wheels = drive.spec.wheels.iter().enumerate();
                let travels = wheels.filter(|(_, w)| w.axle == axle).filter_map(|(i, w)| {
                    let read = drive.run.wheel(sample, i)?;
                    Some((read.compression - w.suspension.droop) * 1000.0)
                });
                travels.fold(f32::NEG_INFINITY, f32::max)
            };
            let limit = drives.last().map(|(drive, _)| stop(drive));
            over_time(drives, &used, limit, bounds, window, cx);
        }
        Test::Brake => {
            let speed = format!("{:.0}", Test::Brake.course().speed * 3.6);
            title(
                t!("Vehicles.Picture.Stop", speed = speed).to_string(),
                window,
                cx,
            );
            bars(drives, bounds, window, cx);
        }
        Test::Launch => {
            title(t!("Vehicles.Picture.Speed").to_string(), window, cx);
            let speed = |drive: &Drive, i: usize| drive.run.samples[i].readout.forward_speed * 3.6;
            over_time(drives, &speed, None, bounds, window, cx);
        }
        Test::Hill => {
            title(t!("Vehicles.Picture.Climb").to_string(), window, cx);
            let way = |drive: &Drive, i: usize| {
                let (now, first) = (drive.run.samples[i], drive.run.samples[0]);
                let moved = now.position - first.position;
                moved.length() * (moved.y.signum())
            };
            over_time(drives, &way, None, bounds, window, cx);
        }
    }
}

fn worst_axle(drive: &Drive) -> usize {
    let Outcome::Jump { bottomed, .. } = &drive.run.outcome else {
        return 0;
    };
    let axles = bottomed.iter().enumerate();
    axles
        .fold(
            (0, 0.0),
            |worst, (i, past)| if *past > worst.1 { (i, *past) } else { worst },
        )
        .0
}

/// Every how many samples a point is drawn.
fn stride(samples: usize) -> usize {
    samples.div_ceil(POINTS).max(1)
}

fn over_time(
    drives: &[(Arc<Drive>, Hsla)],
    value: &dyn Fn(&Drive, usize) -> f32,
    limit: Option<f32>,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let (mut low, mut high, mut end) = (0.0f32, limit.unwrap_or(0.0), 0.0f32);
    let mut lines = Vec::new();
    for (drive, color) in drives {
        let samples = &drive.run.samples;
        let values: Vec<_> = (0..samples.len())
            .step_by(stride(samples.len()))
            .map(|i| (samples[i].time, value(drive, i)))
            .filter(|(_, v)| v.is_finite())
            .collect();
        for (time, value) in &values {
            (low, high, end) = (low.min(*value), high.max(*value), end.max(*time));
        }
        lines.push((values, *color));
    }
    let seconds = Axis::new(0.0, end.max(0.1), if end > 8.0 { 2.0 } else { 1.0 });
    let plot = Plot::new(
        bounds,
        [38.0, 20.0, 8.0, 18.0],
        seconds,
        Axis::around(low, high),
    );
    plot.grid(None, window, cx);
    if let Some(limit) = limit {
        let danger = cx.theme().danger;
        let ends = [plot.at(0.0, limit), plot.at(seconds.to, limit)];
        chart::dashed(&ends, 1.0, danger, window);
        let above = ends[1] - point(px(0.0), px(15.0));
        let label: SharedString = t!("Vehicles.Picture.BumpStop").to_string().into();
        chart::text(label, above, Align::Right, danger, window, cx);
    }
    for (values, color) in lines {
        let points: Vec<_> = values.iter().map(|(t, v)| plot.at(*t, *v)).collect();
        chart::line(&points, 2.0, color, window);
    }
}

fn bars(drives: &[(Arc<Drive>, Hsla)], bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    let foreground = cx.theme().foreground;
    let distance = |drive: &Drive| match &drive.run.outcome {
        Outcome::Brake { distance, .. } => *distance,
        _ => None,
    };
    let most = drives
        .iter()
        .filter_map(|(d, _)| distance(d))
        .fold(1.0, f32::max);
    let room = (bounds.size.width - px(70.0)).max(px(10.0));
    for (i, (drive, color)) in drives.iter().enumerate() {
        let Some(distance) = distance(drive) else {
            continue;
        };
        let top = bounds.top() + px(28.0 + 34.0 * i as f32);
        let bar = Bounds::new(
            point(bounds.left(), top),
            gpui::size(room * (distance / most), px(18.0)),
        );
        window.paint_quad(gpui::fill(bar, *color));
        let beside = point(bar.right() + px(6.0), top + px(2.0));
        let label = format!("{distance:.1} m");
        chart::text(label, beside, Align::Left, foreground, window, cx);
    }
}

/// The way of the centre of mass from above, its start heading up.
fn path(drives: &[(Arc<Drive>, Hsla)], bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    let Driver::Circle { radius, .. } = Test::Corner.course().driver else {
        return;
    };
    let ways: Vec<(Vec<(f32, f32)>, Hsla)> = drives
        .iter()
        .map(|(drive, color)| {
            let samples = &drive.run.samples;
            let every = samples.iter().step_by(stride(samples.len()));
            (
                every.map(|s| (s.position.x, -s.position.z)).collect(),
                *color,
            )
        })
        .collect();
    let circle: Vec<(f32, f32)> = (0..=64)
        .map(|i| {
            let (sin, cos) = (i as f32 / 64.0 * std::f32::consts::TAU).sin_cos();
            (radius + radius * cos, radius * sin)
        })
        .collect();
    let all = ways.iter().flat_map(|(way, _)| way).chain(&circle);
    let (mut low, mut high) = ((f32::MAX, f32::MAX), (f32::MIN, f32::MIN));
    for &(x, y) in all {
        low = (low.0.min(x), low.1.min(y));
        high = (high.0.max(x), high.1.max(y));
    }
    let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let scale = ((width - 12.0) / (high.0 - low.0)).min((height - 26.0) / (high.1 - low.1));
    let middle = ((low.0 + high.0) * 0.5, (low.1 + high.1) * 0.5);
    let at = |&(x, y): &(f32, f32)| {
        bounds.center() + point(px((x - middle.0) * scale), px(8.0 - (y - middle.1) * scale))
    };
    let target: Vec<_> = circle.iter().map(at).collect();
    chart::dashed(&target, 1.0, cx.theme().border, window);
    for (way, color) in &ways {
        let points: Vec<_> = way.iter().map(at).collect();
        chart::line(&points, 2.0, *color, window);
    }
}
