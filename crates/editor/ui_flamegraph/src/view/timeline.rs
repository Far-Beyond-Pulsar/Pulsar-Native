//! The lanes: painted from what the recording shows at the current zoom, so
//! the number of rectangles follows the pixels, not the events. Data that is
//! not in memory yet is drawn from a coarser level and asked for.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use gpui::*;
use profiling_store::{coalesce, Fetch, Item, Recording, Request};
use ui::PixelsExt as _;

use super::interpret;
use super::layout::{self, depth_y, Domain, Layout, LayoutRow, RowKind, ROW};
use super::queries::{FrameWindows, SpanRef, SyncEdge};
use super::style::{rect, step_runs, Palette, SpanKind, Step};
use super::time::{self, Window as TimeWindow};
use ui_gpu_canvas::DrawList;

/// The width of the lane-name column.
pub const GUTTER: f32 = 178.0;
/// The time scale at the top of the ruler.
const SCALE: f32 = 22.0;
/// The chosen stream's frames, under the time scale.
/// The frame row: two staggered tracks, since a frame's bounds run into the
/// next frame's while the GPU is behind.
const FRAMES: f32 = FRAME_TRACK * 2.0;
const FRAME_TRACK: f32 = 18.0;
/// The height of everything pinned above the lanes.
pub const RULER: f32 = SCALE + FRAMES;
/// Items narrower than this many pixels merge with their neighbours.
const MIN_ITEM_PX: f64 = 2.5;
const LABEL_MIN_PX: f32 = 30.0;

/// Something under the pointer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub track: u32,
    pub item: Item,
}

/// What the last paint put on screen, for the pointer.
#[derive(Default)]
pub struct Painted {
    /// The canvas, in window coordinates.
    pub bounds: Bounds<Pixels>,
    /// Sorted by row (y), then x.
    pub hits: Vec<Hit>,
    /// Items drawn, for the status line.
    pub drawn: usize,
}

impl Painted {
    /// The item at a canvas position; the topmost, with a few pixels of
    /// slack around thin ones.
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
    pub window: TimeWindow,
    pub scroll_y: f32,
    pub palette: Palette,
    /// The selected stream's frame boundaries and the selected range.
    pub stream: usize,
    pub selected_frames: (usize, usize),
    /// Where the selected frames lie on each processor.
    pub selection: Option<FrameWindows>,
    pub selected: Option<SpanRef>,
    pub hover: Option<(u32, u64, u64)>,
    pub edges: Arc<Vec<SyncEdge>>,
    /// Scopes the selection relates to: the rest is dimmed.
    pub related: Arc<HashSet<u64>>,
    /// Scopes outside the selected frames that the producer linked to a scope
    /// inside them (a frame's GPU work): not dimmed with the rest.
    pub frame_work: Arc<HashSet<u64>>,
    /// Lower-case filter: other names are dimmed.
    pub filter: String,
    pub memory_marks: Arc<Vec<(u64, i64)>>,
}

struct Placed {
    x: f32,
    y: f32,
    width: f32,
}

/// Paint the scene into `bounds`; returns what to hit test and what the view
/// still needs from the file.
pub fn paint(scene: &Scene, bounds: Bounds<Pixels>, g: &mut DrawList) -> (Painted, Vec<Request>) {
    let p = scene.palette;
    let recording = &*scene.recording;
    let (left, top) = (bounds.origin.x.as_f32(), bounds.origin.y.as_f32());
    let (width, height) = (bounds.size.width.as_f32(), bounds.size.height.as_f32());
    let plot_left = left + GUTTER;
    let plot_width = (width - GUTTER).max(1.0);
    let view = scene.window;
    let (t0, t1) = view.range_ns();
    let ns_per_px = view.len() / f64::from(plot_width);
    let x_of = |t: u64| view.x_of(t, plot_left, plot_width);

    let mut painted = Painted {
        bounds,
        ..Default::default()
    };
    let mut missing = Vec::new();
    // Where each span with an arrow ended up.
    let mut wanted: HashSet<u64> = HashSet::new();
    for e in scene.edges.iter() {
        wanted.insert(e.from.scope_id);
        wanted.insert(e.to.scope_id);
    }
    let mut placed: HashMap<u64, Placed> = HashMap::new();

    g.fill_rect(left, top, width, height, p.background);

    let lanes_top = top + RULER;
    let lanes_clip = rect(plot_left, lanes_top, plot_width, height - RULER);
    g.clip(lanes_clip, |g| {
        // The selected frames.
        if let Some((a, b)) = scene.selection.map(|s| s.bounds()) {
            let x0 = x_of(a).max(plot_left);
            let x1 = x_of(b).min(left + width);
            g.fill_rect(
                x0,
                lanes_top,
                x1 - x0,
                height - RULER,
                p.foreground.opacity(0.031),
            );
        }
        draw_frame_edges(scene, g, plot_left, plot_width, lanes_top, height - RULER);
        draw_refresh_lines(scene, g, plot_left, plot_width, lanes_top, height - RULER);

        let content_top = lanes_top - scene.scroll_y;
        let visible = scene
            .layout
            .visible(scene.scroll_y, scene.scroll_y + height - RULER);
        let mut items: Vec<Item> = Vec::new();
        for row in visible {
            match &row.kind {
                RowKind::Lane {
                    lane,
                    rows,
                    folded,
                    domain,
                    unplaced,
                    ..
                } => {
                    for depth in 0..*rows {
                        let Some(track) = recording.track(*lane, depth) else {
                            continue;
                        };
                        let y = content_top + depth_y(row, depth);
                        if y + ROW < lanes_top || y > top + height {
                            continue;
                        }
                        items.clear();
                        if let Err(e) = recording.visible(
                            track,
                            t0,
                            t1,
                            ns_per_px,
                            Fetch::CacheOnly,
                            &mut items,
                            &mut missing,
                        ) {
                            tracing::warn!("profiler: cannot read track {track}: {e}");
                        }
                        coalesce(&mut items, ns_per_px, MIN_ITEM_PX);
                        for item in &items {
                            let x = x_of(item.start_ns).max(plot_left - 2.0);
                            let end = x_of(item.end_ns).min(left + width + 2.0);
                            let w = (end - x - 1.0).max(1.0);
                            let whole = x_of(item.end_ns) - x_of(item.start_ns) - 1.0;
                            draw_item(
                                scene, g, item, *domain, *folded, *unplaced, depth, x, y, w, whole,
                                plot_left,
                            );
                            if !item.is_loading() {
                                painted.hits.push(Hit {
                                    x: x - left,
                                    y: y - top,
                                    width: w,
                                    height: ROW - 2.0,
                                    track,
                                    item: *item,
                                });
                                if item.count == 1 && wanted.contains(&item.scope_id) {
                                    placed.insert(item.scope_id, Placed { x, y, width: w });
                                }
                            }
                        }
                        painted.drawn += items.len();
                    }
                }
                RowKind::Counter { series, video, .. } => {
                    draw_counter(
                        scene,
                        g,
                        row,
                        content_top,
                        *series,
                        *video,
                        plot_left,
                        plot_width,
                    );
                }
                RowKind::Refreshes { process_id } => {
                    draw_refreshes(
                        scene,
                        g,
                        row,
                        content_top,
                        *process_id,
                        plot_left,
                        plot_width,
                    );
                }
                RowKind::Value {
                    process_id, name, ..
                } => {
                    draw_values(
                        scene,
                        g,
                        row,
                        content_top,
                        *process_id,
                        *name,
                        plot_left,
                        plot_width,
                    );
                }
                RowKind::Group { .. } => {}
            }
        }

        // Lost data is drawn over the lanes, never left to look like quiet.
        for gap in &recording.gaps {
            if gap.end_ns < t0 || gap.start_ns > t1 {
                continue;
            }
            let x0 = x_of(gap.start_ns.max(t0));
            let x1 = x_of(gap.end_ns.min(t1)).max(x0 + 2.0);
            g.fill_rect(x0, lanes_top, x1 - x0, height - RULER, p.bad.opacity(0.14));
            g.fill_rect(x0, lanes_top, 1.0, height - RULER, p.bad);
            let label = format!("lost {}: {}", gap.lost, recording.string(gap.what));
            g.text(&label, x0 + 4.0, lanes_top + 4.0, p.bad, true);
        }

        draw_arrows(scene, g, &placed);
    });

    // The lane names.
    g.fill_rect(left, lanes_top, GUTTER, height - RULER, p.background);
    let gutter_clip = rect(left, lanes_top, width, height - RULER);
    g.clip(gutter_clip, |g| {
        let content_top = lanes_top - scene.scroll_y;
        for row in scene
            .layout
            .visible(scene.scroll_y, scene.scroll_y + height - RULER)
        {
            let y = content_top + row.y;
            match &row.kind {
                RowKind::Group { title } => {
                    g.fill_rect(left, y, width, row.height, p.secondary);
                    let arrow = if row.fold.is_some_and(|_| next_is_group(&scene.layout, row)) {
                        "▸"
                    } else {
                        "▾"
                    };
                    g.text(
                        &format!("{arrow} {title}"),
                        left + 10.0,
                        y + 2.5,
                        p.subtle,
                        true,
                    );
                }
                RowKind::Lane {
                    title,
                    folded,
                    hidden,
                    ..
                } => {
                    let arrow = if *folded { "▸" } else { "▾" };
                    gutter_label(
                        g,
                        &format!("{arrow} {title}"),
                        left + 16.0,
                        y + 7.0,
                        p.foreground,
                    );
                    if *hidden > 0 {
                        let more = format!("+{hidden} rows");
                        g.text(&more, left + 30.0, y + 24.0, p.muted, false);
                    }
                    g.fill_rect(left, y + row.height - 1.0, width, 1.0, p.border);
                }
                RowKind::Counter { title, .. } | RowKind::Value { title, .. } => {
                    gutter_label(g, title, left + 24.0, y + 6.0, p.foreground);
                    g.fill_rect(left, y + row.height - 1.0, width, 1.0, p.border);
                }
                RowKind::Refreshes { .. } => {
                    gutter_label(g, "Display refresh", left + 24.0, y + 7.0, p.foreground);
                    g.fill_rect(left, y + row.height - 1.0, width, 1.0, p.border);
                }
            }
        }
    });

    draw_ruler(scene, g, left, top, width, plot_left, plot_width);
    g.fill_rect(left + GUTTER, top, 1.0, height, p.border);
    painted
        .hits
        .sort_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));
    (painted, missing)
}

fn next_is_group(layout: &Layout, group: &LayoutRow) -> bool {
    let at = layout.rows.partition_point(|r| r.y <= group.y);
    layout
        .rows
        .get(at)
        .is_none_or(|r| matches!(r.kind, RowKind::Group { .. }))
}

fn gutter_label(g: &mut DrawList, label: &str, x: f32, y: f32, color: Hsla) {
    let room = GUTTER - 30.0;
    if g.text_width(label) <= room {
        g.text(label, x, y, color, false);
        return;
    }
    let mut short: String = label.chars().collect();
    while short.chars().count() > 4 && g.text_width(&format!("{short}…")) > room {
        short.pop();
    }
    g.text(&format!("{short}…"), x, y, color, false);
}

#[allow(clippy::too_many_arguments)] // one item's geometry, from the paint loop
fn draw_item(
    scene: &Scene,
    g: &mut DrawList,
    item: &Item,
    domain: Domain,
    folded: bool,
    unplaced: bool,
    depth: u32,
    x: f32,
    y: f32,
    width: f32,
    whole: f32,
    plot_left: f32,
) {
    let p = scene.palette;
    let height = ROW - 2.0;
    if item.is_loading() {
        g.fill_rect(x, y + height / 2.0 - 1.0, width, 2.0, p.muted.opacity(0.4));
        return;
    }
    let name = scene.recording.string(item.name);
    let kind = interpret::meaning(&scene.recording, item.name, domain).kind;
    let related = !scene.related.is_empty();
    let mut alpha: f32 = if related {
        if scene.related.contains(&item.scope_id) {
            1.0
        } else {
            0.35
        }
    } else if !scene.filter.is_empty() {
        if name.to_ascii_lowercase().contains(&scene.filter) {
            1.0
        } else {
            0.15
        }
    } else {
        match scene.selection {
            Some(s) if !belongs(scene, s, item, domain) => 0.45,
            _ => 1.0,
        }
    };
    // Deeper rows are quieter, as in the design.
    let shade = match depth {
        0 => 1.0,
        1 => 0.6,
        _ => 0.4,
    };
    // A merged run is as strong as the share of it that is covered.
    if item.count > 1 {
        let covered = item.busy_ns as f32 / (item.end_ns - item.start_ns).max(1) as f32;
        alpha *= 0.45 + 0.55 * covered.clamp(0.0, 1.0);
    }
    let color = p.of(kind).opacity(shade * alpha);
    let selected = scene
        .selected
        .is_some_and(|s| s.scope_id == item.scope_id && item.count == 1);
    let hovered = scene
        .hover
        .is_some_and(|(_, id, start)| id == item.scope_id && start == item.start_ns);
    let radius = (width / 2.0).min(3.0);
    // Hollow and dashed for a pass whose position was never measured: how long
    // it took is real, where it sits is not.
    let (fill, mut border, mut border_color) = if unplaced {
        (color.opacity(0.12), 1.0, color)
    } else {
        (color, 0.0, transparent_black())
    };
    if selected || hovered {
        (border, border_color) = (1.5, p.foreground);
    } else if kind == SpanKind::IdleWait && width > 4.0 {
        (border, border_color) = (1.0, p.strong_border.opacity(alpha));
    }
    g.quad(
        rect(x, y, width, height),
        radius,
        fill,
        border,
        border_color,
        unplaced,
    );
    if width > LABEL_MIN_PX && !(folded && depth > 0) {
        let merged = item.count > 1;
        let label = if merged {
            format!("{} ×{}", name, item.count)
        } else {
            match gpu_frame_of(scene, item, domain, depth) {
                // Whose work it is, since it runs beside later frames.
                Some(frame) => format!("Frame {frame} · {name}"),
                None => name.to_owned(),
            }
        };
        let full = format!(
            "{label}  {}",
            time::ms(if merged {
                item.busy_ns
            } else {
                item.end_ns - item.start_ns
            })
        );
        let room = whole - 8.0;
        // Long labels are cut by the clip, so only rows with room shape text.
        let shown = if full.chars().count() as f32 * 5.8 <= room {
            full
        } else {
            label
        };
        // Dark on a solid top-level span, light on the quieter ones.
        let solid = depth == 0 && kind != SpanKind::IdleWait && !unplaced;
        let ink = if solid { p.background } else { p.foreground }.opacity(alpha);
        let clip = rect(x, y, width, height);
        g.clip(clip, |g| {
            // A span running off the left keeps its name in view.
            g.text(&shown, x.max(plot_left) + 4.0, y + 2.0, ink, false);
        });
    }
}

#[allow(clippy::too_many_arguments)] // one row's geometry, from the paint loop
fn draw_counter(
    scene: &Scene,
    g: &mut DrawList,
    row: &LayoutRow,
    content_top: f32,
    series: usize,
    video: bool,
    left: f32,
    width: f32,
) {
    let p = scene.palette;
    let Some(memory) = scene.recording.memory.get(series) else {
        return;
    };
    let (t0, t1) = scene.window.range_ns();
    let value = |m: &profiling_store::MemoryPoint| {
        if video {
            m.video_allocated
        } else {
            m.process_private
        }
    };
    let from = memory.points.partition_point(|m| m.t_ns < t0);
    let to = (memory.points.partition_point(|m| m.t_ns <= t1) + 1).min(memory.points.len());
    // One column per pixel, the largest value in it. A sample is taken when a
    // frame ends, so it holds back to the sample before it.
    let columns = width.max(1.0) as usize;
    let mut column: Vec<Option<u64>> = vec![None; columns];
    let column_of = |t: u64| {
        let x = (t.saturating_sub(t0)) as f64 / scene.window.len() * columns as f64;
        (x.max(0.0) as usize).min(columns)
    };
    let mut previous_t = from
        .checked_sub(1)
        .and_then(|i| memory.points.get(i))
        .map(|m| m.t_ns);
    for m in &memory.points[from.min(to)..to] {
        let Some(v) = value(m) else { continue };
        let a = column_of(previous_t.unwrap_or(m.t_ns));
        let b = column_of(m.t_ns).max(a + 1).min(columns);
        for c in column.iter_mut().take(b).skip(a) {
            *c = Some(c.map_or(v, |c| c.max(v)));
        }
        previous_t = Some(m.t_ns);
    }
    let present = column.iter().flatten().copied();
    let (Some(low), Some(high)) = (present.clone().min(), present.max()) else {
        return;
    };
    let pad = ((high - low) / 5).max(80 << 20);
    let (low, high) = (low.saturating_sub(pad), high + pad);
    let y = content_top + row.y;
    let y_of = |v: u64| {
        y + row.height
            - 4.0
            - ((v - low) as f64 / (high - low).max(1) as f64) as f32 * (row.height - 16.0)
    };
    let color = if video { p.video } else { p.process };
    let runs = step_runs(column.iter().enumerate().map(|(i, c)| {
        c.map(|v| Step {
            x0: left + i as f32,
            x1: left + i as f32 + 1.0,
            y: y_of(v),
        })
    }));
    step_curve(
        g,
        &runs,
        y + row.height - 1.0,
        Some(color.opacity(0.149)),
        color,
    );
    if video {
        let mut last_label = f32::MIN;
        for &(t, delta) in scene.memory_marks.iter() {
            if t < t0 || t > t1 {
                continue;
            }
            let x = scene.window.x_of(t, left, width);
            let ink = if delta > 0 { p.warn } else { p.good };
            if x > last_label + 64.0 {
                let arrow = if delta > 0 { "▲ " } else { "▼ " };
                g.text(
                    &format!("{arrow}{}", time::delta_bytes(delta)),
                    x + 3.0,
                    y + 2.0,
                    ink,
                    false,
                );
                last_label = x;
            }
        }
    }
    let end = scene
        .selection
        .and_then(|s| memory.at(s.cpu.1))
        .and_then(|m| value(&m));
    if let Some(v) = end {
        let label = format!("{} at frame {}", time::bytes(v), scene.selected_frames.1);
        let w = g.text_width(&label);
        g.text(
            &label,
            left + width - w - 8.0,
            y + row.height - 17.0,
            p.muted,
            false,
        );
    }
}

/// A reported value over time, each report drawn where it was made.
#[allow(clippy::too_many_arguments)] // one row's geometry, from the paint loop
fn draw_values(
    scene: &Scene,
    g: &mut DrawList,
    row: &LayoutRow,
    content_top: f32,
    process_id: u32,
    name: profiling_store::StrId,
    left: f32,
    width: f32,
) {
    let p = scene.palette;
    let (t0, t1) = scene.window.range_ns();
    let counters = &scene.recording.counters;
    let from = counters.partition_point(|c| c.t_ns < t0);
    let to = counters.partition_point(|c| c.t_ns <= t1);
    // One column per pixel, holding the largest value reported in it.
    let columns = width.max(1.0) as usize;
    let mut column: Vec<Option<f64>> = vec![None; columns];
    for c in counters[from..to]
        .iter()
        .filter(|c| c.process_id == process_id && c.name == name)
    {
        let x = ((c.t_ns - t0) as f64 / scene.window.len() * columns as f64) as usize;
        if x < columns {
            column[x] = Some(column[x].map_or(c.value, |v: f64| v.max(c.value)));
        }
    }
    let high = column.iter().flatten().copied().fold(0.0f64, f64::max);
    if high <= 0.0 {
        return;
    }
    let y = content_top + row.y;
    for (i, value) in column.iter().enumerate() {
        let Some(value) = value else { continue };
        let h = (value / high) as f32 * (row.height - 14.0);
        g.fill_rect(
            left + i as f32,
            y + row.height - 2.0 - h,
            2.0,
            h.max(1.0),
            p.video.opacity(0.8),
        );
    }
    g.text(
        &format!("max {high:.2}"),
        left + width - 90.0,
        y + 2.0,
        p.muted,
        false,
    );
}

/// One slot per display refresh the runtime predicted: filled where a frame
/// was predicted for it, marked missed where the predictions skipped.
#[allow(clippy::too_many_arguments)] // one row's geometry, from the paint loop
fn draw_refreshes(
    scene: &Scene,
    g: &mut DrawList,
    row: &LayoutRow,
    content_top: f32,
    process_id: u32,
    left: f32,
    width: f32,
) {
    let p = scene.palette;
    let all = &scene.recording.headset;
    let (t0, t1) = scene.window.range_ns();
    let from = all.partition_point(|h| h.predicted_display_ns < t0.saturating_sub(50_000_000));
    let y = content_top + row.y + 4.0;
    let height = row.height - 8.0;
    let mut previous: Option<u64> = None;
    let mut last_x = f32::MIN;
    for h in all[from..].iter().filter(|h| h.process_id == process_id) {
        if h.predicted_display_ns > t1 + 50_000_000 {
            break;
        }
        let period = h.predicted_period_ns.max(1);
        let mut slots = Vec::new();
        if let Some(last) = previous {
            let skipped = (h.predicted_display_ns.saturating_sub(last) + period / 2) / period;
            for k in 1..skipped.min(32) {
                slots.push((last + k * period, false));
            }
        }
        slots.push((h.predicted_display_ns, true));
        previous = Some(h.predicted_display_ns);
        for (at, kept) in slots {
            let x = scene.window.x_of(at, left, width);
            let w = (scene.window.x_of(at + period, left, width) - x - 1.0).max(1.0);
            // Zoomed far out only the misses matter.
            if kept && x < last_x + 1.0 {
                continue;
            }
            last_x = x;
            let color = if kept { p.good } else { p.bad };
            // Quieter outside the selected frames, like the spans.
            let alpha = match scene.selection.map(|s| s.bounds()) {
                Some((a, b)) if at + period < a || at > b => 0.45,
                _ => 1.0,
            };
            g.quad(
                rect(x, y, w, height),
                if w > 6.0 { 3.0 } else { 0.0 },
                color.opacity(if kept { 0.19 } else { 0.13 } * alpha),
                if w > 3.0 { 1.0 } else { 0.0 },
                color.opacity(alpha),
                false,
            );
            if w > 44.0 {
                let name = if kept { "✓ predicted" } else { "× missed" };
                let label = format!("{name}  {}", time::ms(period));
                let shown = if w > 120.0 { label.as_str() } else { name };
                let ink = p.foreground.opacity(alpha);
                g.clip(rect(x, y, w, height), |g| {
                    g.text(shown, x.max(left) + 4.0, y + 3.0, ink, false);
                });
            }
        }
    }
}

/// Recorded links solid, inferred ones dashed.
fn draw_arrows(scene: &Scene, g: &mut DrawList, placed: &HashMap<u64, Placed>) {
    let p = scene.palette;
    let mut drawn = 0;
    for edge in scene.edges.iter() {
        let (Some(a), Some(b)) = (
            placed.get(&edge.from.scope_id),
            placed.get(&edge.to.scope_id),
        ) else {
            continue;
        };
        drawn += 1;
        if drawn > 200 {
            break;
        }
        let half = (ROW - 2.0) / 2.0;
        let (sx, sy) = (a.x + a.width, a.y + half);
        // A target that starts before the source ends is entered from above
        // or below, near its end.
        let back = edge.to.start_ns < edge.from.end_ns();
        let below = b.y > a.y;
        let (ex, ey) = if back {
            (
                (b.x + b.width - 3.0).max(b.x),
                if below { b.y } else { b.y + ROW - 2.0 },
            )
        } else {
            (b.x, b.y + half)
        };
        let bow = ((ey - sy).abs() * 0.45).clamp(24.0, 80.0);
        let c1 = point(px(sx + bow), px(sy));
        let c2 = if back {
            point(px(ex), px(ey + if below { -bow } else { bow } * 0.7))
        } else {
            point(px(ex - bow), px(ey))
        };
        let inferred = edge.source.is_inferred();
        let color = if inferred { p.subtle } else { p.foreground };
        let from = (sx, sy);
        let to = (ex, ey);
        stroke_curve(
            g,
            [
                from,
                (c1.x.as_f32(), c1.y.as_f32()),
                (c2.x.as_f32(), c2.y.as_f32()),
                to,
            ],
            color,
            inferred,
        );
        // The head, along the curve's last direction.
        let angle = (ey - c2.y.as_f32()).atan2(ex - c2.x.as_f32());
        let wing = |side: f32| {
            (
                ex - 9.0 * (angle + side).cos(),
                ey - 9.0 * (angle + side).sin(),
            )
        };
        g.triangle(to, wing(-0.36), wing(0.36), color);
        g.quad(
            rect(sx - 2.5, sy - 2.5, 5.0, 5.0),
            2.5,
            color,
            0.0,
            transparent_black(),
            false,
        );
        if !scene.related.is_empty() {
            let label = if inferred {
                format!("{} (inferred)", edge.label)
            } else {
                edge.label.to_string()
            };
            let w = g.text_width(&label) + 10.0;
            let (lx, ly) = ((sx + ex) / 2.0, (sy + ey) / 2.0);
            g.fill_rect(lx - w / 2.0, ly - 8.0, w, 16.0, p.background.opacity(0.9));
            g.text(&label, lx - w / 2.0 + 5.0, ly - 7.0, p.foreground, false);
        }
    }
}

/// A cubic Bézier as short segments; dashed ones skip every second stretch.
fn stroke_curve(g: &mut DrawList, points: [(f32, f32); 4], color: Hsla, dashed: bool) {
    const PIECES: usize = 40;
    let at = |t: f32| {
        let u = 1.0 - t;
        let weights = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
        points
            .iter()
            .zip(weights)
            .fold((0.0, 0.0), |sum, (p, w)| (sum.0 + p.0 * w, sum.1 + p.1 * w))
    };
    let mut from = at(0.0);
    // Distance along the curve, for 5 px dashes 4 px apart.
    let mut run = 0.0f32;
    for i in 1..=PIECES {
        let to = at(i as f32 / PIECES as f32);
        let length = (to.0 - from.0).hypot(to.1 - from.1);
        if !dashed || run % 9.0 < 5.0 {
            g.segment(from, to, 1.4, color);
        }
        run += length;
        from = to;
    }
}

/// Ticks in milliseconds from the start of the selected frame.
#[allow(clippy::too_many_arguments)] // the canvas geometry
fn draw_ruler(
    scene: &Scene,
    g: &mut DrawList,
    left: f32,
    top: f32,
    width: f32,
    plot_left: f32,
    plot_width: f32,
) {
    let p = scene.palette;
    g.fill_rect(left, top, width, RULER, p.background);
    let origin = scene
        .selection
        .map_or(scene.recording.totals.t_min, |s| s.cpu.0) as f64;
    let view = scene.window;
    let step = ruler_step(view.len(), plot_width);
    g.text(
        &format!("ms from frame {}", scene.selected_frames.0),
        left + 10.0,
        top + 4.0,
        p.muted,
        false,
    );
    let mut t = ((view.start - origin) / step).ceil() * step;
    let decimals = if step >= 1.0e6 {
        0
    } else if step >= 1.0e5 {
        1
    } else if step >= 1.0e4 {
        2
    } else {
        3
    };
    let mut count = 0;
    while origin + t < view.end && count < 400 {
        count += 1;
        let x = plot_left + ((origin + t - view.start) / view.len() * f64::from(plot_width)) as f32;
        if x > plot_left {
            let ms = t / 1.0e6;
            let sign = if ms > 0.0 { "+" } else { "" };
            g.text(
                &format!("{sign}{ms:.decimals$}"),
                x + 3.0,
                top + 4.0,
                p.muted,
                false,
            );
        }
        t += step;
    }
    g.fill_rect(left, top + SCALE - 1.0, width, 1.0, p.border);
    draw_frame_row(scene, g, left, top + SCALE, plot_left, plot_width);
    g.fill_rect(left, top + RULER - 1.0, width, 1.0, p.border);
}

/// The chosen stream's frames overlapping `[t0, t1]`, with their numbers.
fn frames_in(
    scene: &Scene,
    t0: u64,
    t1: u64,
) -> impl Iterator<Item = (usize, &profiling_store::Frame)> {
    let frames: &[profiling_store::Frame] = scene
        .recording
        .streams
        .get(scene.stream)
        .map_or(&[], |s| &s.frames);
    // A few earlier frames may still have GPU work in view.
    let from = frames
        .partition_point(|f| f.end_ns() < t0)
        .saturating_sub(FRAMES_BEHIND);
    frames
        .iter()
        .enumerate()
        .skip(from)
        .take_while(move |(_, f)| f.start_ns <= t1)
        .filter(move |(_, f)| f.bounds_end_ns() >= t0)
}

/// How many frames before the first CPU part in view can reach into it.
const FRAMES_BEHIND: usize = 16;

/// Whether an item is the selected frames' work. A GPU lane runs behind the
/// CPU, so there time alone says nothing: when the stream reports GPU parts,
/// only what lies in the selected frames' own is theirs.
fn belongs(scene: &Scene, selection: FrameWindows, item: &Item, domain: Domain) -> bool {
    let owned = domain == Domain::Gpu
        && scene
            .recording
            .streams
            .get(scene.stream)
            .is_some_and(|s| s.has_gpu);
    if owned {
        let (a, b) = selection.gpu;
        return b > a && item.end_ns > a && item.start_ns < b;
    }
    let (a, b) = selection.cpu;
    (item.end_ns >= a && item.start_ns <= b)
        || scene.frame_work.contains(&item.scope_id)
        || scene.frame_work.contains(&item.parent_scope_id)
}

/// The chosen stream's frame a GPU frame bar is the work of.
fn gpu_frame_of(scene: &Scene, item: &Item, domain: Domain, depth: u32) -> Option<usize> {
    if domain != Domain::Gpu || depth != 0 || item.count > 1 {
        return None;
    }
    let stream = scene.recording.streams.get(scene.stream)?;
    stream.gpu_frame_at(item.start_ns + (item.end_ns - item.start_ns) / 2)
}

/// Behind the lanes: each frame's body, a solid line where it begins and a
/// quieter one where it ends, so the gaps between frames stay visible. Left
/// out once frames are too narrow to tell apart (the frame row still shows
/// them).
fn draw_frame_edges(scene: &Scene, g: &mut DrawList, left: f32, width: f32, top: f32, height: f32) {
    let (t0, t1) = scene.window.range_ns();
    let most = (width / 8.0) as usize;
    if frames_in(scene, t0, t1).nth(most).is_some() {
        return;
    }
    let ink = scene.palette.foreground;
    let (a, b) = scene.selected_frames;
    for (i, frame) in frames_in(scene, t0, t1) {
        let x0 = scene.window.x_of(frame.start_ns, left, width);
        let x1 = scene.window.x_of(frame.end_ns(), left, width);
        g.fill_rect(x0, top, x1 - x0, height, ink.opacity(0.03));
        g.fill_rect(x0, top, 1.0, height, ink.opacity(0.32));
        g.fill_rect(x1 - 1.0, top, 1.0, height, ink.opacity(0.16));
        // Where a selected frame's GPU work ends.
        if i >= a && i <= b && frame.bounds_end_ns() > frame.end_ns() {
            let end = scene.window.x_of(frame.bounds_end_ns(), left, width);
            g.fill_rect(end - 1.0, top, 1.0, height, scene.palette.selection_border);
        }
    }
}

/// One bar per frame, exactly over its bounds: from the start of its CPU part
/// to the end of its last work. The CPU part is filled more strongly, and a
/// strip along the foot shows where the GPU ran it. Frames alternate between
/// two tracks, labelled with their number and times where they fit.
fn draw_frame_row(
    scene: &Scene,
    g: &mut DrawList,
    left: f32,
    top: f32,
    plot_left: f32,
    plot_width: f32,
) {
    let p = scene.palette;
    let title = match scene.recording.streams.get(scene.stream) {
        Some(s) => format!("{} frames", scene.recording.string(s.name)),
        None => "No frames".to_owned(),
    };
    gutter_label(g, &title, left + 10.0, top + 3.0, p.subtle);
    let (t0, t1) = scene.window.range_ns();
    let clip = rect(plot_left, top, plot_width, FRAMES);
    g.clip(clip, |g| {
        // Frames narrower than a pixel share one: drawn once, on each track.
        let mut covered = [f32::MIN; 2];
        for (i, frame) in frames_in(scene, t0, t1) {
            let x_at = |t| scene.window.x_of(t, plot_left, plot_width);
            let track = i % 2;
            let top = top + track as f32 * FRAME_TRACK;
            let x0 = x_at(frame.bounds_start_ns());
            let x1 = x_at(frame.bounds_end_ns());
            if x1 < covered[track] + 1.0 {
                continue;
            }
            let x0 = x0.max(covered[track]);
            let w = (x1 - x0).max(1.0);
            covered[track] = x0 + w;
            let (a, b) = scene.selected_frames;
            let on = i >= a && i <= b;
            let (fill, edge) = if on {
                (p.selection, p.selection_border)
            } else {
                (p.foreground.opacity(0.10), p.foreground.opacity(0.45))
            };
            g.quad(
                rect(x0, top + 1.0, w, FRAME_TRACK - 3.0),
                0.0,
                fill.opacity(0.45),
                if w > 3.0 { 1.0 } else { 0.0 },
                edge,
                false,
            );
            let cpu = (x_at(frame.end_ns()).min(x0 + w) - x0).max(0.0);
            g.fill_rect(x0, top + 1.0, cpu, FRAME_TRACK - 3.0, fill);
            if let Some((from, to)) = frame.gpu() {
                let from = x_at(from).max(x0);
                let to = x_at(to).min(x0 + w);
                let ink = p.of(SpanKind::Gpu);
                g.fill_rect(
                    from,
                    top + FRAME_TRACK - 5.0,
                    (to - from).max(0.0),
                    3.0,
                    ink,
                );
            }
            if w < 18.0 {
                continue;
            }
            let mut labels = Vec::new();
            if let Some((from, to)) = frame.gpu() {
                labels.push(format!(
                    "Frame {i} · CPU {} · GPU {}",
                    time::ms(frame.duration_ns),
                    time::ms(to - from)
                ));
            }
            labels.push(format!("Frame {i} · {}", time::ms(frame.cost_ns())));
            labels.push(i.to_string());
            let Some(label) = labels.iter().find(|l| g.text_width(l) + 8.0 <= w) else {
                continue;
            };
            // A frame running off the left keeps its label in view.
            let at = x0.max(plot_left) + 3.0;
            if at + g.text_width(label) <= x0 + w {
                g.text(label, at, top + 1.0, p.foreground, false);
            }
        }
    });
}

/// Whether a canvas height is on the frame row.
pub fn on_frame_row(canvas_y: f32) -> bool {
    (SCALE..RULER).contains(&canvas_y)
}

/// Which of the frame row's two tracks a canvas height is on.
pub fn frame_track(canvas_y: f32) -> usize {
    usize::from(canvas_y >= SCALE + FRAME_TRACK)
}

/// The finest 1-2-5 step, in nanoseconds, whose labels are over 70 px apart.
fn ruler_step(span_ns: f64, plot_width: f32) -> f64 {
    let apart = span_ns / f64::from(plot_width.max(1.0)) * 70.0;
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

/// Faint dashed lines at the headset's display refreshes, while the view is
/// narrow enough to tell them apart.
fn draw_refresh_lines(
    scene: &Scene,
    g: &mut DrawList,
    left: f32,
    width: f32,
    top: f32,
    height: f32,
) {
    let (t0, t1) = scene.window.range_ns();
    if t1.saturating_sub(t0) > 150_000_000 {
        return;
    }
    let all = &scene.recording.headset;
    let from = all.partition_point(|h| h.predicted_display_ns < t0);
    let color = scene.palette.foreground.opacity(0.095);
    for h in all[from..]
        .iter()
        .take_while(|h| h.predicted_display_ns <= t1)
    {
        let x = scene.window.x_of(h.predicted_display_ns, left, width);
        let mut y = top;
        while y < top + height {
            g.fill_rect(x, y, 1.0, 2.0, color);
            y += 6.0;
        }
    }
}

/// The lane a click in the name column folds, for the view.
pub fn fold_at(scene_layout: &Layout, canvas_y: f32, scroll_y: f32) -> Option<layout::FoldKey> {
    if canvas_y < RULER {
        return None;
    }
    scene_layout.row_at(canvas_y - RULER + scroll_y)?.fold
}

/// A stepped curve: the area down to `base` (when `fill` is given) under
/// a 2 px line.
fn step_curve(g: &mut DrawList, runs: &[Vec<Step>], base: f32, fill: Option<Hsla>, line: Hsla) {
    for run in runs {
        let mut previous: Option<f32> = None;
        for step in run {
            if let Some(fill) = fill {
                g.fill_rect(step.x0, step.y, step.x1 - step.x0, base - step.y, fill);
            }
            g.fill_rect(step.x0, step.y - 1.0, step.x1 - step.x0, 2.0, line);
            if let Some(from) = previous.filter(|&from| from != step.y) {
                let top = from.min(step.y) - 1.0;
                g.fill_rect(step.x0 - 1.0, top, 2.0, (from - step.y).abs() + 2.0, line);
            }
            previous = Some(step.y);
        }
    }
}
