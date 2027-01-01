//! The build lanes: painted from what the recording shows at the current
//! zoom, so the number of rectangles follows the pixels, not the jobs. Data
//! that is not in memory yet is drawn from a coarser level and asked for.

use std::borrow::Cow;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui::*;
use profiling_store::{coalesce, Fetch, Item, Recording, Request};
use pulsar_nebula::proto::{BuildId, JobId, LaneKind, Step};
use pulsar_nebula::record::{self, RunningJob};
use ui::PixelsExt as _;
use ui_gpu_canvas::DrawList;

use super::layout::{LaneRow, Layout, Row, RowKind, LANE};
use super::queries::{Load, Model};
use super::style::{heat, ink_on, mix, rect, series_of, unit_of, Palette};
use super::time::{duration, percent, Window as TimeWindow};

/// The width of the lane-label column.
pub const GUTTER: f32 = 150.0;
/// The height of the time scale above the lanes.
pub const RULER: f32 = 22.0;
/// The width of the box that holds a lane's name.
const LABEL_BOX: f32 = 62.0;
/// The gap above and below a job's bar within its lane.
const PAD: f32 = 4.0;
/// The height of the steps strip at the foot of a bar.
const STEPS: f32 = 5.0;
/// Items narrower than this many pixels merge with their neighbours.
const MIN_ITEM_PX: f64 = 2.5;
const LABEL_MIN_PX: f32 = 18.0;

/// What can be under the pointer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    /// A job of the recording, or a run of jobs drawn as one.
    Jobs {
        track: u32,
        item: Item,
    },
    Running {
        build: BuildId,
        job: JobId,
    },
    Machine {
        process: u32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub target: Target,
}

/// What the last paint put on screen, for the pointer.
#[derive(Default)]
pub struct Painted {
    /// The canvas, in window coordinates.
    pub bounds: Bounds<Pixels>,
    pub hits: Vec<Hit>,
}

impl Painted {
    /// What is at a canvas position, with a few pixels of slack around thin
    /// things.
    pub fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        self.hits
            .iter()
            .rev()
            .find(|h| {
                y >= h.y && y <= h.y + h.height && x >= h.x - 1.0 && x <= h.x + h.width.max(3.0)
            })
            .copied()
    }
}

/// Everything a paint needs, captured when the view renders.
pub struct Scene {
    pub recording: Arc<Recording>,
    pub layout: Rc<Layout>,
    pub model: Arc<Model>,
    pub load: Option<Arc<Load>>,
    pub running: Rc<Vec<RunningJob>>,
    /// Where running jobs end for now.
    pub now_ns: u64,
    pub window: TimeWindow,
    pub scroll_y: f32,
    pub palette: Palette,
    /// The scope id of the selected job.
    pub selected: Option<u64>,
    pub selected_running: Option<(BuildId, JobId)>,
    pub hover: Option<Target>,
    /// The selected build's time, outside of which the lanes are dimmed.
    pub range: Option<(u64, u64)>,
    /// Where the time scale counts from.
    pub origin: u64,
}

/// One job's bar, before it is drawn.
struct Bar<'a> {
    x: f32,
    y: f32,
    width: f32,
    title: &'a str,
    fill: Hsla,
    selected: bool,
    hovered: bool,
    running: bool,
}

fn draw_bar(scene: &Scene, g: &mut DrawList, bar: Bar, left: f32) {
    let p = scene.palette;
    let height = LANE - 2.0 * PAD;
    let (border, border_color) = if bar.selected || bar.hovered {
        (1.5, p.foreground)
    } else if bar.running {
        (1.0, p.foreground.opacity(0.7))
    } else {
        (0.0, transparent_black())
    };
    g.quad(
        rect(bar.x, bar.y, bar.width, height),
        (bar.width / 2.0).min(3.0),
        bar.fill,
        border,
        border_color,
        bar.running,
    );
    if bar.width > LABEL_MIN_PX {
        // The bar's colour as it shows over the lane.
        let shown = Hsla { a: 1.0, ..bar.fill };
        let ink = ink_on(mix(p.background, shown, bar.fill.a));
        g.clip(rect(bar.x, bar.y, bar.width, height), |g| {
            // A bar running off the left keeps its name in view.
            let x = bar.x.max(left);
            let room = bar.x + bar.width - x - 6.0;
            let name = shortened(unit_of(bar.title), room, |text| g.text_width(text));
            g.text(&name, x + 4.0, bar.y + 3.0, ink, false);
        });
    }
}

/// `name`, or as much of its start as fits in `room` with an ellipsis.
fn shortened(name: &str, room: f32, mut width: impl FnMut(&str) -> f32) -> Cow<'_, str> {
    if width(name) <= room {
        return name.into();
    }
    // The most characters that fit, found by halving.
    let ends: Vec<usize> = name.char_indices().map(|(at, _)| at).collect();
    let cut = |n: usize| format!("{}…", &name[..ends[n]]);
    let (mut fits, mut too_long) = (0, ends.len());
    while fits + 1 < too_long {
        let n = (fits + too_long) / 2;
        if width(&cut(n)) <= room {
            fits = n;
        } else {
            too_long = n;
        }
    }
    if ends.is_empty() {
        "".into()
    } else {
        cut(fits).into()
    }
}

/// Paint the scene into `bounds`; returns what to hit test and what the view
/// still needs from the file.
pub fn paint(scene: &Scene, bounds: Bounds<Pixels>, g: &mut DrawList) -> (Painted, Vec<Request>) {
    let p = scene.palette;
    let (left, top) = (bounds.origin.x.as_f32(), bounds.origin.y.as_f32());
    let (width, height) = (bounds.size.width.as_f32(), bounds.size.height.as_f32());
    let plot_left = left + GUTTER;
    let plot_width = (width - GUTTER).max(1.0);
    let mut painted = Painted {
        bounds,
        ..Default::default()
    };
    let mut missing = Vec::new();
    g.fill_rect(left, top, width, height, p.background);

    let mut running: HashMap<(u32, LaneKind, u32), &RunningJob> = HashMap::new();
    for job in scene.running.iter() {
        running.insert((record::process_id(job.machine), job.lane, job.index), job);
    }
    let lanes_top = top + RULER;
    let content_top = lanes_top - scene.scroll_y;
    g.clip(rect(left, lanes_top, width, height - RULER), |g| {
        let visible = scene
            .layout
            .visible(scene.scroll_y, scene.scroll_y + height - RULER);
        let mut items: Vec<Item> = Vec::new();
        for row in visible {
            let y = content_top + row.y;
            match &row.kind {
                RowKind::Machine { .. } => {
                    machine_row(scene, g, row, left, y, width);
                    if let RowKind::Machine { process, .. } = row.kind {
                        painted.hits.push(Hit {
                            x: 0.0,
                            y: y - top,
                            width,
                            height: row.height,
                            target: Target::Machine { process },
                        });
                    }
                }
                RowKind::Lane(lane) => {
                    if lane.tinted {
                        g.fill_rect(left, y, width, row.height, p.foreground.opacity(0.045));
                    }
                    let on_it = running.get(&(lane.process, lane.kind, lane.index));
                    let busy = draw_lane(
                        scene,
                        g,
                        lane,
                        on_it.copied(),
                        (plot_left, y, plot_width),
                        (left, top),
                        &mut items,
                        &mut painted,
                        &mut missing,
                    );
                    label(g, scene, lane, busy, left, y);
                }
            }
        }
    });
    // Outside the selected build, and the parts of the recording that were
    // lost.
    let lanes = rect(plot_left, lanes_top, plot_width, height - RULER);
    g.clip(lanes, |g| {
        let x_of = |t: u64| scene.window.x_of(t, plot_left, plot_width);
        if let Some((a, b)) = scene.range {
            let dim = p.background.opacity(0.55);
            g.fill_rect(plot_left, lanes_top, x_of(a) - plot_left, height, dim);
            let end = x_of(b).max(plot_left);
            g.fill_rect(end, lanes_top, left + width - end, height, dim);
        }
        for gap in &scene.recording.gaps {
            let x0 = x_of(gap.start_ns);
            let x1 = x_of(gap.end_ns).max(x0 + 2.0);
            g.fill_rect(x0, lanes_top, x1 - x0, height, p.bad.opacity(0.14));
        }
    });
    draw_ruler(scene, g, left, top, width, plot_width);
    g.fill_rect(plot_left, top, 1.0, height, p.border);
    (painted, missing)
}

fn machine_row(scene: &Scene, g: &mut DrawList, row: &Row, left: f32, y: f32, width: f32) {
    let p = scene.palette;
    let RowKind::Machine {
        process,
        name,
        lanes,
        folded,
    } = &row.kind
    else {
        return;
    };
    g.fill_rect(left, y, width, row.height, p.secondary);
    g.fill_rect(left, y + row.height - 1.0, width, 1.0, p.border);
    let arrow = if *folded { "▸" } else { "▾" };
    let mut x = left + 8.0;
    x += g.text(arrow, x, y + 6.0, p.muted, false) + 6.0;
    let share = scene
        .load
        .as_ref()
        .and_then(|l| l.machines.get(process).copied());
    // The load square.
    g.quad(
        rect(x, y + 7.0, 12.0, 12.0),
        2.0,
        p.usage(share.unwrap_or(0.0)),
        1.0,
        p.border,
        false,
    );
    x += 18.0;
    x += g.text(name, x, y + 6.0, p.foreground, true) + 10.0;
    let busy = match share {
        Some(share) => format!("{lanes} lanes · {} busy", percent(f64::from(share))),
        None => format!("{lanes} lanes"),
    };
    g.text(&busy, x, y + 6.0, p.muted, false);
}

/// The lane's name, in a box coloured by how busy it is in the window.
fn label(g: &mut DrawList, scene: &Scene, lane: &LaneRow, busy: f32, left: f32, y: f32) {
    let p = scene.palette;
    let fill = heat(busy);
    g.fill_rect(left, y, GUTTER, LANE, p.background);
    if lane.tinted {
        g.fill_rect(left, y, GUTTER, LANE, p.foreground.opacity(0.045));
    }
    let bounds = rect(left + 24.0, y + PAD, LABEL_BOX, LANE - 2.0 * PAD);
    g.quad(bounds, 3.0, fill, 1.0, p.border, false);
    g.text(
        &lane.label(),
        left + 31.0,
        y + PAD + 3.0,
        ink_on(fill),
        true,
    );
    g.text(
        &percent(f64::from(busy)),
        left + 24.0 + LABEL_BOX + 10.0,
        y + PAD + 3.0,
        p.muted,
        false,
    );
}

/// Draw one lane's jobs; returns the share of the window it was busy.
#[expect(clippy::too_many_arguments)] // one lane's geometry and the paint's outputs
fn draw_lane(
    scene: &Scene,
    g: &mut DrawList,
    lane: &LaneRow,
    running: Option<&RunningJob>,
    (plot_left, y, plot_width): (f32, f32, f32),
    (left, top): (f32, f32),
    items: &mut Vec<Item>,
    painted: &mut Painted,
    missing: &mut Vec<Request>,
) -> f32 {
    let p = scene.palette;
    let recording = &*scene.recording;
    let view = scene.window;
    let (t0, t1) = view.range_ns();
    let ns_per_px = view.len() / f64::from(plot_width);
    let x_of = |t: u64| view.x_of(t, plot_left, plot_width);
    let right = plot_left + plot_width;
    let bar_y = y + PAD;
    let mut busy = 0.0f64;
    let overlap = |a: u64, b: u64| b.min(t1).saturating_sub(a.max(t0)) as f64;

    if let Some(track) = lane.jobs {
        items.clear();
        if let Err(e) =
            recording.visible(track, t0, t1, ns_per_px, Fetch::CacheOnly, items, missing)
        {
            tracing::warn!("nebula: cannot read track {track}: {e}");
        }
        coalesce(items, ns_per_px, MIN_ITEM_PX);
        for item in items.iter() {
            let x = x_of(item.start_ns).max(plot_left - 2.0);
            let end = x_of(item.end_ns).min(right + 2.0);
            let width = (end - x - 1.0).max(1.0);
            if item.is_loading() {
                g.fill_rect(x, y + LANE / 2.0 - 1.0, width, 2.0, p.muted.opacity(0.4));
                continue;
            }
            let length = (item.end_ns - item.start_ns).max(1);
            busy += overlap(item.start_ns, item.end_ns)
                * (item.busy_ns as f64 / length as f64).min(1.0);
            let name = recording.string(item.name);
            let merged = item.count > 1;
            let mut fill = series_of(name);
            if merged {
                // A merged run is as strong as the share of it that is taken.
                fill.a = 0.45 + 0.55 * (item.busy_ns as f32 / length as f32).min(1.0);
            } else if scene.model.failed.contains(&item.scope_id) {
                fill = p.bad;
            } else if scene.model.cached.contains(&item.scope_id) {
                fill.a = 0.4;
            }
            let title = if merged {
                format!("{} jobs", item.count)
            } else {
                name.to_owned()
            };
            let target = Target::Jobs { track, item: *item };
            let bar = Bar {
                x: x.max(plot_left),
                y: bar_y,
                width: (x + width - x.max(plot_left)).max(1.0),
                title: &title,
                fill,
                selected: !merged && scene.selected == Some(item.scope_id),
                hovered: scene.hover == Some(target),
                running: false,
            };
            draw_bar(scene, g, bar, plot_left);
            painted.hits.push(Hit {
                x: x - left,
                y: bar_y - top,
                width,
                height: LANE - 2.0 * PAD,
                target,
            });
        }
    }
    // Steps, only where the jobs are wide enough to show their parts.
    if let Some(track) = lane.steps.filter(|_| ns_per_px < 2.0e8) {
        items.clear();
        if let Err(e) =
            recording.visible(track, t0, t1, ns_per_px, Fetch::CacheOnly, items, missing)
        {
            tracing::warn!("nebula: cannot read track {track}: {e}");
        }
        for item in items.iter().filter(|i| i.count == 1) {
            let x = x_of(item.start_ns).max(plot_left);
            let width = x_of(item.end_ns).min(right) - x - 1.0;
            if width < 3.0 {
                continue;
            }
            // The work itself is left as the bar; taking in and giving out
            // are marked along its foot.
            let name = recording.string(item.name);
            let shade = if name == Step::Fetch.name() {
                p.background.opacity(0.65)
            } else if name == Step::Upload.name() {
                p.foreground.opacity(0.65)
            } else {
                continue;
            };
            g.fill_rect(x, bar_y + LANE - 2.0 * PAD - STEPS, width, STEPS, shade);
        }
    }
    if let Some(job) = running {
        busy += overlap(job.start_ns, scene.now_ns);
        let x = x_of(job.start_ns).max(plot_left);
        let end = x_of(scene.now_ns).min(right);
        if end >= plot_left && x <= right {
            let width = (end - x).max(3.0);
            let target = Target::Running {
                build: job.build,
                job: job.job,
            };
            let mut fill = series_of(&job.title);
            fill.a = 0.55;
            let bar = Bar {
                x,
                y: bar_y,
                width,
                title: &job.title,
                fill,
                selected: scene.selected_running == Some((job.build, job.job)),
                hovered: scene.hover == Some(target),
                running: true,
            };
            draw_bar(scene, g, bar, plot_left);
            painted.hits.push(Hit {
                x: x - left,
                y: bar_y - top,
                width,
                height: LANE - 2.0 * PAD,
                target,
            });
        }
    }
    // A failed job is marked even where it is too narrow to see.
    if let Some(starts) = lane.jobs.and_then(|t| scene.model.failed_at.get(&t)) {
        for &at in starts.iter().filter(|&&at| at >= t0 && at <= t1) {
            g.fill_rect(x_of(at), y + 1.0, 2.0, PAD - 1.0, p.bad);
        }
    }
    (busy / view.len()).min(1.0) as f32
}

/// The finest 1-2-5 step, in nanoseconds, whose labels are over 80 px apart.
fn ruler_step(span_ns: f64, plot_width: f32) -> f64 {
    let apart = span_ns / f64::from(plot_width.max(1.0)) * 80.0;
    let mut base = 10f64.powf(apart.max(1.0).log10().floor());
    loop {
        for factor in [1.0, 2.0, 5.0] {
            if base * factor > apart {
                return base * factor;
            }
        }
        base *= 10.0;
    }
}

/// Times since the origin.
fn draw_ruler(scene: &Scene, g: &mut DrawList, left: f32, top: f32, width: f32, plot_width: f32) {
    let p = scene.palette;
    let plot_left = left + GUTTER;
    g.fill_rect(left, top, width, RULER, p.background);
    let view = scene.window;
    let origin = scene.origin as f64;
    let step = ruler_step(view.len(), plot_width);
    g.text("Since start", left + 10.0, top + 4.0, p.muted, false);
    let mut t = ((view.start - origin) / step).ceil() * step;
    let mut count = 0;
    while origin + t < view.end && count < 400 {
        count += 1;
        let x = plot_left + ((origin + t - view.start) / view.len() * f64::from(plot_width)) as f32;
        if x > plot_left {
            let label = match t {
                0.0 => "0".to_owned(),
                t if t < 0.0 => format!("−{}", duration((-t) as u64)),
                t => duration(t as u64),
            };
            g.text(&label, x + 3.0, top + 4.0, p.muted, false);
            g.fill_rect(x, top + RULER - 5.0, 1.0, 5.0, p.border);
        }
        t += step;
    }
    g.fill_rect(left, top + RULER - 1.0, width, 1.0, p.border);
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui brings a `test` attribute of its own.
    use super::shortened;

    #[test]
    fn a_name_is_cut_to_the_room_of_its_bar() {
        let width = |text: &str| text.chars().count() as f32;
        assert_eq!(shortened("serde", 5.0, width), "serde");
        assert_eq!(shortened("serde_json", 5.0, width), "serd…");
        assert_eq!(shortened("éàü", 2.0, width), "é…");
        assert_eq!(shortened("serde", 0.0, width), "…");
    }
}
