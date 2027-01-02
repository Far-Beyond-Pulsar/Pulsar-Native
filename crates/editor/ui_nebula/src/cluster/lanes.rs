//! The build lanes: the graph of their use, and a panel for each machine with
//! what each lane ran, drawn as the cluster's web page draws them
//! (`nebula-web`'s `lanes.js`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder;
use gpui::*;
use ui::button::{Button, ButtonVariants as _};
use ui::tooltip::Tooltip;
use ui::{
    h_flex, v_flex, ActiveTheme as _, Icon, IconName, PixelsExt as _, Selectable as _,
    Sizable as _, StyledExt as _,
};
use ui_common::chrome::{self, Severity};
use ui_common::tokens;

use super::model::{busy, Data, Job, Lane, Machine, Place, TipLine, SECOND};
use super::pages::spread;
use super::parts::{
    d, hex, machine_state, page, paint_ground, paint_line, points, swatch, tones, Tones, CACHE,
    FETCHING, HERE, USE_LINE,
};
use super::time::{ago, clock};
use super::ClusterView;
use crate::view::now_ns;
use crate::view::style::{heat, ink_on, mix, SERIES};

// Sizes at a font size of 14.
const ROW: f32 = 28.0;
pub const GUTTER: f32 = 72.0;
/// Right of a lane's line of time.
const MARGIN: f32 = 8.0;
const AXIS: f32 = 22.0;
const STRIP: f32 = 64.0;
/// The size of the text on the lanes.
const TEXT: f32 = 10.5;

/// A bar narrower than this has no room for a name of its own.
const NAMED_PX: f32 = 56.0;
/// Narrow jobs this close to one another share a bar.
const JOIN_PX: f32 = 24.0;
/// The narrowest room that a name is said in.
const NAME_PX: f32 = 24.0;
/// The shortest and the longest time the lanes can be zoomed to.
const NARROWEST: u64 = 5 * SECOND;
const WIDEST: u64 = 6 * 3600 * SECOND;
/// How long the lanes glide to a newly chosen time.
const GLIDE: Duration = Duration::from_millis(280);
/// How long a job that was seen to end lights up.
const FLASH: Duration = Duration::from_millis(700);
/// How often running jobs are drawn again.
const FRAME: Duration = Duration::from_millis(40);

const SPANS: [(&str, u64); 5] = [
    ("30 s", 30),
    ("2 min", 120),
    ("5 min", 300),
    ("10 min", 600),
    ("30 min", 1800),
];
pub const FIRST_SPAN: u64 = 1800 * SECOND;

/// The time the lanes show: how long it is, and its end.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shown {
    pub span: u64,
    pub to: u64,
}

impl Shown {
    fn from(&self) -> u64 {
        self.to.saturating_sub(self.span)
    }

    /// Where `t` is on a line of time that begins at `x`.
    fn x_of(&self, t: u64, x: f32, width: f32) -> f32 {
        let past = t as f64 - self.to as f64 + self.span as f64;
        x + (past / self.span.max(1) as f64 * f64::from(width)) as f32
    }

    fn at(&self, share: f32) -> u64 {
        self.from() + (self.span as f64 * f64::from(share.clamp(0.0, 1.0))) as u64
    }
}

/// Zoom `span` up to `end` by `factor`, holding the moment that is at the share
/// `at` of it. The new end is `None` up against the present, which is then
/// followed.
fn zoomed(span: u64, end: u64, factor: f64, at: f64, now: u64) -> (u64, Option<u64>) {
    let wide = (span as f64 * factor).clamp(NARROWEST as f64, WIDEST as f64);
    let held = end as f64 - span as f64 * (1.0 - at);
    let end = held + wide * (1.0 - at);
    let follows = end >= now as f64 - wide * 0.02;
    (wide as u64, (!follows).then_some(end as u64))
}

/// One bar of a lane: a job, or several short ones that are too close to tell
/// apart at this zoom.
#[derive(Clone, Debug, PartialEq)]
pub struct Bar {
    /// Places in [`Data::jobs`].
    pub jobs: Vec<usize>,
    pub start_ns: u64,
    pub end_ns: u64,
    /// The job that took longest, which the bar is coloured after.
    pub named: usize,
}

/// The bars of a lane's jobs, which are in order of start, on a line of time
/// `width` pixels wide. Running jobs keep a bar of their own.
fn bars(all: &[Job], jobs: &[usize], shown: Shown, width: f32, now: u64) -> Vec<Bar> {
    let px_of = |ns: u64| (ns as f64 / shown.span.max(1) as f64 * f64::from(width)) as f32;
    let narrow = |job: &Job| job.end_ns.is_some() && px_of(job.took(now)) < NAMED_PX;
    let first = jobs.partition_point(|at| all[*at].end(now) < shown.from());
    let mut out: Vec<Bar> = Vec::new();
    for &at in &jobs[first..] {
        let job = &all[at];
        if job.start_ns > shown.to {
            break;
        }
        let end = job.end(now);
        if let Some(last) = out.last_mut() {
            let before = last.jobs.last().is_some_and(|at| narrow(&all[*at]));
            let gap = px_of(job.start_ns.saturating_sub(last.end_ns));
            if before && narrow(job) && gap <= JOIN_PX {
                last.jobs.push(at);
                last.end_ns = last.end_ns.max(end);
                if job.took(now) > all[last.named].took(now) {
                    last.named = at;
                }
                continue;
            }
        }
        out.push(Bar {
            jobs: vec![at],
            start_ns: job.start_ns,
            end_ns: end,
            named: at,
        });
    }
    out
}

/// `text` in at most `room` characters.
fn fit(text: &str, room: usize) -> String {
    if text.chars().count() <= room {
        return text.to_owned();
    }
    match room {
        0 | 1 => String::new(),
        _ => text.chars().take(room - 1).chain(['…']).collect(),
    }
}

/// The names a shared bar has room for, longest job first, and how many more
/// there are. `room` is in characters.
fn names(mut jobs: Vec<(&str, u64)>, room: usize) -> String {
    jobs.sort_by_key(|(_, took)| std::cmp::Reverse(*took));
    let mut said = String::new();
    for (n, (name, _)) in jobs.iter().enumerate() {
        let left = jobs.len() - n - 1;
        let comma = if n > 0 { ", " } else { "" };
        let next = format!("{said}{comma}{name}");
        let more = if left > 0 {
            format!(" +{left}")
        } else {
            String::new()
        };
        if n > 0 && next.chars().count() + more.len() > room {
            return fit(&format!("{said} +{}", left + 1), room);
        }
        said = next;
    }
    fit(&said, room)
}

const TICKS: [u64; 14] = [
    1, 2, 5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200,
];

/// The times to mark, as nanoseconds before now.
fn ticks(shown: Shown, width: f32, now: u64) -> Vec<u64> {
    let seconds = shown.span as f64 / SECOND as f64;
    let wanted = seconds / f64::from((width / 150.0).max(2.0));
    let step = TICKS.iter().find(|s| **s as f64 >= wanted);
    let step = step.copied().unwrap_or(7200) * SECOND;
    let (newest, oldest) = (
        now.saturating_sub(shown.to),
        now.saturating_sub(shown.from()),
    );
    let mut out = Vec::new();
    let mut back = newest.div_ceil(step) * step;
    while back <= oldest {
        out.push(back);
        back += step;
    }
    out
}

/// Something on the lanes that can be pointed at, in window coordinates.
#[derive(Clone, Debug)]
struct Hit {
    bounds: Bounds<Pixels>,
    what: What,
}

#[derive(Clone, Debug)]
enum What {
    Number { place: String, said: String },
    Bar { bar: Bar, place: String },
    Strip { shown: Shown },
}

impl What {
    /// Whether two are the same thing, of which one was drawn later.
    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Bar { bar: a, .. }, Self::Bar { bar: b, .. }) => a.jobs[0] == b.jobs[0],
            _ => false,
        }
    }
}

/// How the lanes are looked at, and what the last drawing of them left.
pub struct Look {
    pub span: u64,
    /// The last time they show, when they are zoomed in; else they follow now.
    pub end: Option<u64>,
    glide: Option<(Shown, Instant)>,
    /// The build that is pointed out.
    pub picked: Option<String>,
    /// The machines whose lanes are folded.
    folded: std::collections::HashSet<String>,
    pointer: Option<Point<Pixels>>,
    hits: Rc<RefCell<HashMap<String, Vec<Hit>>>>,
    /// The plot of a lane: its left edge and its width, in window coordinates.
    plot: Rc<std::cell::Cell<(f32, f32)>>,
    /// Jobs that were seen to end, by [`told_apart`].
    ended: HashMap<String, Instant>,
    next_frame: Option<Task<()>>,
}

impl Look {
    pub fn new() -> Self {
        Self {
            span: FIRST_SPAN,
            end: None,
            glide: None,
            picked: None,
            folded: std::collections::HashSet::new(),
            pointer: None,
            hits: Rc::default(),
            plot: Rc::new(std::cell::Cell::new((0.0, 1.0))),
            ended: HashMap::new(),
            next_frame: None,
        }
    }

    /// The time shown at `now`, and whether it is still on its way there.
    fn shown(&self, now: u64) -> (Shown, bool) {
        let there = Shown {
            span: self.span,
            to: self.end.unwrap_or(now),
        };
        let Some((from, since)) = self.glide else {
            return (there, false);
        };
        let part = since.elapsed().as_secs_f64() / GLIDE.as_secs_f64();
        if part >= 1.0 {
            return (there, false);
        }
        let eased = 1.0 - (1.0 - part).powi(3);
        // Lengths glide by their ratio, so a zoom from minutes to seconds is even.
        let ratio = there.span as f64 / from.span.max(1) as f64;
        let to = from.to as f64 + (there.to as f64 - from.to as f64) * eased;
        let shown = Shown {
            span: (from.span as f64 * ratio.powf(eased)) as u64,
            to: to as u64,
        };
        (shown, true)
    }

    /// Light up the jobs that ran in `old` and ended in `new`.
    pub fn light_up(&mut self, old: &Data, new: &Data) {
        self.ended.retain(|_, at| at.elapsed() < FLASH * 2);
        let running: std::collections::HashSet<String> = old
            .jobs
            .iter()
            .filter(|job| job.end_ns.is_none())
            .map(told_apart)
            .collect();
        if running.is_empty() {
            return;
        }
        for job in new.jobs.iter().filter(|job| job.end_ns.is_some()) {
            let key = told_apart(job);
            if running.contains(&key) {
                self.ended.entry(key).or_insert_with(Instant::now);
            }
        }
    }
}

/// Names one run of a job for as long as the window is open.
fn told_apart(job: &Job) -> String {
    format!("{}/{}/{}/{}", job.machine, job.gpu, job.index, job.start_ns)
}

pub fn fold(open: bool) -> Icon {
    Icon::new(if open {
        IconName::ChevronDown
    } else {
        IconName::ChevronRight
    })
    .flex_none()
    .size(tokens::ICON_ROW)
}

/// What a drawing of lanes needs to know.
#[derive(Clone)]
struct Scene {
    data: Rc<Data>,
    tone: Tones,
    shown: Shown,
    now: u64,
    picked: Option<String>,
    pointer: Option<Point<Pixels>>,
    hover: Option<What>,
    /// How brightly each job that just ended is lit, 0 to 1.
    flash: Rc<HashMap<String, f32>>,
    /// How far the stripes of running jobs have moved.
    moved: f32,
}

/// Paints in the page's pixels, at the size of the editor's text.
struct Pen<'a> {
    window: &'a mut Window,
    cx: &'a mut App,
    /// Window pixels to one of the page's.
    scale: f32,
    origin: Point<Pixels>,
}

impl<'a> Pen<'a> {
    fn new(window: &'a mut Window, cx: &'a mut App, origin: Point<Pixels>) -> Self {
        let scale = window.rem_size().as_f32() / 14.0;
        Self {
            window,
            cx,
            scale,
            origin,
        }
    }

    fn bounds(&self, x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        let k = self.scale;
        Bounds::new(
            self.origin + point(px(x * k), px(y * k)),
            size(px(w.max(0.0) * k), px(h.max(0.0) * k)),
        )
    }

    fn fill(&mut self, x: f32, y: f32, w: f32, h: f32, color: impl Into<Background>) {
        let bounds = self.bounds(x, y, w, h);
        self.window.paint_quad(fill(bounds, color));
    }

    fn block(
        &mut self,
        at: (f32, f32, f32, f32),
        radius: f32,
        color: impl Into<Background>,
        border: Option<Hsla>,
    ) {
        let bounds = self.bounds(at.0, at.1, at.2, at.3);
        let radius = px(radius.min(at.2 / 2.0) * self.scale);
        self.window.paint_quad(quad(
            bounds,
            radius,
            color,
            px(if border.is_some() { 1.0 } else { 0.0 }),
            border.unwrap_or_default(),
            BorderStyle::default(),
        ));
    }

    /// A line of dashes down from `top`.
    fn dashes(&mut self, x: f32, top: f32, height: f32, color: Hsla) {
        let mut line = PathBuilder::fill();
        let mut y = top;
        while y < top + height {
            let dash = self.bounds(x, y, 1.0, 3.0_f32.min(top + height - y));
            line.move_to(dash.origin);
            line.line_to(dash.top_right());
            line.line_to(dash.bottom_right());
            line.line_to(dash.bottom_left());
            line.close();
            y += 6.0;
        }
        if let Ok(line) = line.build() {
            self.window.paint_path(line, color);
        }
    }

    fn shape(&self, text: String, size: f32, medium: bool, color: Hsla) -> ShapedLine {
        let mut font = font(tokens::MONO);
        if medium {
            font.weight = FontWeight::MEDIUM;
        }
        let run = TextRun {
            len: text.len(),
            font,
            color: color.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
            letter_spacing: None,
        };
        self.window
            .text_system()
            .shape_line(text.into(), px(size * self.scale), &[run], None)
    }

    /// Write on a line `height` high from `y`. `align` is the share of the text
    /// that lies left of `x`.
    fn write(&mut self, line: &ShapedLine, x: f32, y: f32, height: f32, align: f32) {
        let k = self.scale;
        let at = self.origin + point(px(x * k) - line.width * align, px(y * k));
        let painted = line.paint(at, px(height * k), self.window, self.cx);
        if let Err(why) = painted {
            tracing::debug!("nebula: the name of a bar was not drawn: {why}");
        }
    }

    fn text(&mut self, text: String, x: f32, y: f32, height: f32, align: f32, color: Hsla) {
        let line = self.shape(text, TEXT, false, color);
        self.write(&line, x, y, height, align);
    }

    fn clipped(&mut self, x: f32, y: f32, w: f32, h: f32, draw: impl FnOnce(&mut Pen<'_>)) {
        let mask = ContentMask {
            bounds: self.bounds(x, y, w, h),
        };
        let (scale, origin) = (self.scale, self.origin);
        let cx = &mut *self.cx;
        self.window.with_content_mask(Some(mask), |window| {
            draw(&mut Pen {
                window,
                cx,
                scale,
                origin,
            });
        });
    }
}

impl Scene {
    /// Lines of time and the starts of builds, on a plot `width` wide.
    fn backdrop(&self, pen: &mut Pen<'_>, width: f32, top: f32, height: f32) {
        let line = self.over(0.06);
        for back in ticks(self.shown, width, self.now) {
            let x = self
                .shown
                .x_of(self.now.saturating_sub(back), GUTTER, width);
            pen.fill(x, top, 1.0, height, line);
        }
        let starts = self.data.sessions.iter().map(|s| s.start_ns);
        for start in starts.filter(|at| (self.shown.from()..=self.shown.to).contains(at)) {
            let x = self.shown.x_of(start, GUTTER, width) - 1.5;
            pen.dashes(x, top, height, self.over(0.28));
        }
    }

    /// A line through the time under the pointer.
    fn crosshair(&self, pen: &mut Pen<'_>, width: f32, height: f32) {
        let Some(pointer) = self.pointer else {
            return;
        };
        let x = (pointer.x - pen.origin.x).as_f32() / pen.scale;
        if (GUTTER..=GUTTER + width).contains(&x) {
            pen.fill(x, 0.0, 1.0, height, self.over(0.16));
        }
    }

    /// The color of text, seen through to this share on the bare ground. What
    /// scrolls is opaque; see [`super::parts::area`].
    fn over(&self, share: f32) -> Hsla {
        mix(self.tone.background, self.tone.foreground, share)
    }

    fn color(&self, job: &Job) -> Hsla {
        self.tone.job(job, self.data.color(job.part()))
    }

    /// One job, or several short ones that share a bar. `cell` is the width of
    /// a character.
    fn bar(&self, pen: &mut Pen<'_>, bar: &Bar, y: f32, width: f32, cell: f32, hovered: bool) {
        let jobs = &self.data.jobs;
        let (edge, far) = (GUTTER, GUTTER + width);
        let at = |t: u64| self.shown.x_of(t, GUTTER, width);
        // The bar as far as it is on screen; the times in it keep their places.
        let x = at(bar.start_ns).max(edge - 4.0);
        let w = at(bar.end_ns).min(far + 4.0) - x;
        let job = &jobs[bar.named];
        let shared = bar.jobs.len() > 1;
        let running = job.end_ns.is_none() && !shared;
        let solid = self.color(job);
        let ground = if shared {
            mix(self.tone.background, solid, 0.46)
        } else {
            solid
        };
        let other = |picked: &str| bar.jobs.iter().all(|at| jobs[*at].part() != picked);
        let alpha = if self.picked.as_deref().is_some_and(other) {
            0.15
        } else {
            1.0
        };
        let h = ROW - 4.0;
        let wide = (w - if w > 4.0 { 1.0 } else { 0.0 }).max(1.5);
        let lit = (!shared)
            .then(|| self.flash.get(&told_apart(job)))
            .flatten();
        let lit = 0.6 * lit.copied().unwrap_or(0.0);
        // How a color looks on a bar: lit up, pointed at and dimmed.
        let hovered = if hovered { 0.14 } else { 0.0 };
        let see = |color: Hsla| {
            let color = mix(mix(color, white(), hovered), white(), lit);
            mix(self.tone.background, color, alpha)
        };
        let light = |share: f32| see(mix(ground, white(), share));
        pen.block((x, y, wide, h), 3.0, see(ground), None);
        let fetching = job.run_ns.filter(|_| !shared && w > 3.0).map(at);
        let fetching = fetching.filter(|end| end - at(job.start_ns) >= 1.0);
        if let Some(end) = fetching {
            let part = (end - x).min(wide);
            pen.block((x, y, part, h), 3.0, see(hex(FETCHING)), None);
        }
        // A compile that came here after it failed on the cluster.
        if !shared && job.redo {
            let mark = (x, y, 4.0_f32.min(wide), h);
            pen.block(mark, 3.0, see(self.tone.warn), None);
        }
        // A light edge along the top gives the bar some depth.
        if wide > 4.0 {
            pen.fill(x + 1.0, y, wide - 2.0, 1.0, light(0.14));
        }
        if running {
            let moved = self.moved;
            let tail = (wide / 3.0).min(26.0);
            pen.clipped(x, y, wide - tail, h, |pen| {
                // The stripes are drawn from the corner of what they fill, so
                // moving that moves them.
                let stripes = pattern_slash(light(0.1), 5.0 * pen.scale, 7.0 * pen.scale);
                pen.fill(x - 24.0 + moved, y, wide + 24.0, h, stripes);
            });
            let head = linear_gradient(
                90.0,
                linear_color_stop(light(0.04), 0.0),
                linear_color_stop(light(0.32), 1.0),
            );
            pen.fill(x + wide - tail, y, tail, h, head);
        }
        if shared {
            let gap = if (bar.jobs.len() as f32) * 2.0 < w {
                1.0
            } else {
                0.0
            };
            pen.clipped(x, y, wide, h, |pen| {
                for job in bar.jobs.iter().map(|at| &jobs[*at]) {
                    let from = at(job.start_ns);
                    let long = (at(job.end(self.now)) - from - gap).max(1.0);
                    pen.fill(from, y + h - 4.0, long, 4.0, see(self.color(job)));
                }
            });
        }
        if let Some(pointer) = self.pointer {
            let across = (pointer.x - pen.origin.x).as_f32() / pen.scale;
            if (x..x + wide).contains(&across) {
                pen.fill(across, y, 1.0, h, light(0.16));
            }
        }
        // The name stays in sight when the bar began before the window.
        let text = x.max(edge);
        let room = x + wide - text - 8.0;
        if room >= NAME_PX {
            let letters = (room / cell) as usize;
            let name = if shared {
                let took = |at: &usize| (jobs[*at].unit(), jobs[*at].took(self.now));
                names(bar.jobs.iter().map(took).collect(), letters)
            } else {
                fit(job.unit(), letters)
            };
            let on_fetching = fetching.is_some_and(|end| end - text > room / 2.0);
            let ink = ink_on(if on_fetching { hex(FETCHING) } else { ground });
            let y = if shared { y - 2.0 } else { y };
            pen.text(name, text + 4.0, y, h, 0.0, mix(see(ground), ink, alpha));
        }
        if running || hovered > 0.0 {
            let edge = self.over(alpha);
            pen.block((x, y, wide, h), 3.0, transparent_black(), Some(edge));
        }
    }

    /// The square with a lane's number, coloured by the load of its core.
    fn number(&self, pen: &mut Pen<'_>, lane: &Lane, y: f32) {
        let color = match lane.load {
            Some(load) => heat(f32::from(load) / 100.0),
            None => self.tone.border,
        };
        let edge = mix(self.tone.border, self.tone.foreground, 0.06);
        let edge = lane.load.is_none().then_some(edge);
        pen.block((16.0, y, 40.0, ROW - 4.0), 4.0, color, edge);
        let ink = match lane.load {
            Some(_) => ink_on(color),
            None => self.tone.foreground,
        };
        let tag = pen.shape(lane.tag.clone(), TEXT, true, ink);
        pen.write(&tag, 36.0, y, ROW - 4.0, 0.5);
    }

    fn machine(
        &self,
        machine: &Machine,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<Hit> {
        let visible = window.content_mask().bounds;
        let mut pen = Pen::new(window, cx, bounds.origin);
        let k = pen.scale;
        let full = bounds.size.width.as_f32() / k;
        let width = (full - GUTTER - MARGIN).max(50.0);
        let all = ROW * machine.lanes.len() as f32;
        let mut hits = Vec::new();
        // Only the rows on screen are drawn.
        let above = (visible.top() - bounds.top()).as_f32() / k / ROW;
        let below = (visible.bottom() - bounds.top()).as_f32() / k / ROW;
        let first = (above.floor().max(0.0) as usize).min(machine.lanes.len());
        let last = (below.ceil().max(0.0) as usize).min(machine.lanes.len());
        let tint = mix(self.tone.background, hex(0x38bdf8), 0.055);
        for at in (first..last).filter(|at| at % 2 == 1) {
            pen.fill(0.0, at as f32 * ROW, full, ROW, tint);
        }
        let (top, height) = (first as f32 * ROW, (last - first) as f32 * ROW);
        self.backdrop(&mut pen, width, top, height);
        // Each bar draws its own part of it.
        self.crosshair(&mut pen, width, all);
        let cell = pen
            .shape("0".to_owned(), TEXT, false, black())
            .width
            .as_f32()
            / k;
        for (at, lane) in machine.lanes.iter().enumerate().take(last).skip(first) {
            let y = at as f32 * ROW + 2.0;
            self.number(&mut pen, lane, y);
            hits.push(Hit {
                bounds: pen.bounds(16.0, y, 40.0, ROW - 4.0),
                what: What::Number {
                    place: lane.place.clone(),
                    said: lane.said.clone(),
                },
            });
            let bars = bars(&self.data.jobs, &lane.jobs, self.shown, width, self.now);
            pen.clipped(GUTTER, y - 2.0, width, ROW, |pen| {
                for bar in bars {
                    let of_time = |t: u64| self.shown.x_of(t, GUTTER, width);
                    let x = of_time(bar.start_ns).max(GUTTER);
                    let right = of_time(bar.end_ns).min(GUTTER + width);
                    let hit = Hit {
                        bounds: pen.bounds(x, y, (right - x).max(3.0), ROW - 4.0),
                        what: What::Bar {
                            bar,
                            place: lane.place.clone(),
                        },
                    };
                    let hovered = self.hover.as_ref().is_some_and(|h| h.same(&hit.what));
                    if let What::Bar { bar, .. } = &hit.what {
                        self.bar(pen, bar, y, width, cell, hovered);
                    }
                    hits.push(hit);
                }
            });
        }
        let muted = mix(self.tone.muted, self.tone.background, 0.15);
        for back in ticks(self.shown, width, self.now) {
            let x = self
                .shown
                .x_of(self.now.saturating_sub(back), GUTTER, width);
            let align = if x < GUTTER + 30.0 {
                0.0
            } else if x > GUTTER + width - 30.0 {
                1.0
            } else {
                0.5
            };
            pen.text(ago(back), x, all, AXIS, align, muted);
        }
        hits
    }

    /// How many lanes were busy, over the same time as the lanes below.
    fn strip(&self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) -> Hit {
        let mut pen = Pen::new(window, cx, bounds.origin);
        let full = bounds.size.width.as_f32() / pen.scale;
        let width = (full - GUTTER - MARGIN).max(50.0);
        let (running, slots) = self.data.use_of_lanes();
        let capacity = slots.max(1);
        let n = ((width / 3.0) as usize).max(20);
        // Whole parts of time, so that the shape does not shimmer as it moves.
        let step = (self.shown.span / n as u64).max(1);
        let from = self.shown.from() / step * step;
        let (top, base) = (8.0, STRIP - 6.0);
        let count = n + 2;
        let to = from + step * count as u64;
        // The use is known up to now.
        let known = (self.now.saturating_sub(from).div_ceil(step) as usize).min(count);
        let x = self.shown.x_of(from + step / 2, GUTTER, width);
        let per = width * step as f32 / self.shown.span.max(1) as f32;
        let parts = |here: bool| -> Vec<f32> {
            let place = if here { Place::Here } else { Place::Cluster };
            let jobs = self.data.jobs.iter().filter(|job| job.place == place);
            let mut use_of = busy(jobs, from, to, count, self.now);
            use_of.truncate(known);
            use_of.iter().map(|v| v / capacity as f32).collect()
        };
        let (there, here) = (parts(false), parts(true));
        pen.clipped(GUTTER, 0.0, width, STRIP, |pen| {
            self.backdrop(pen, width, 0.0, STRIP);
            let plot = |values: &[f32], pen: &Pen<'_>| {
                let wide = per * values.len().saturating_sub(1) as f32;
                pen.bounds(x, top, wide, base - top)
            };
            // The line rests where nothing was busy.
            let line = |at: &[Point<Pixels>], values: &[f32], color, pen: &mut Pen<'_>| {
                let mut from = 0;
                for i in 1..=values.len() {
                    let idle = |i: usize| values[i] <= 0.0;
                    if i == values.len() || (idle(i) && idle(i - 1)) {
                        paint_line(pen.window, &at[from..i], color);
                        from = i;
                    }
                }
            };
            let area = plot(&there, pen);
            let at = points(area, &there);
            // A path has one color, so a narrow column for each step grades it.
            let blue = hex(SERIES[0]);
            for (left, right) in at.iter().zip(at.iter().skip(1)) {
                let step = (right.x - left.x) / 2.0;
                for (x, y) in [
                    (left.x, left.y * 0.75 + right.y * 0.25),
                    (left.x + step, left.y * 0.25 + right.y * 0.75),
                ] {
                    let column = Bounds::from_corners(point(x, y), point(x + step, area.bottom()));
                    if column.size.height <= px(0.0) {
                        continue;
                    }
                    let high = column.size.height / area.size.height;
                    let grade = linear_gradient(
                        180.0,
                        linear_color_stop(blue.opacity(0.08 + 0.42 * high), 0.0),
                        linear_color_stop(blue.opacity(0.08), 1.0),
                    );
                    pen.window.paint_quad(fill(column, grade));
                }
            }
            line(&at, &there, hex(USE_LINE), pen);
            if here.iter().any(|v| *v > 0.0) {
                let area = plot(&here, pen);
                let at = points(area, &here);
                paint_ground(pen.window, area, &at, hex(HERE).opacity(0.18));
                line(&at, &here, hex(HERE), pen);
            }
            let line = self.tone.foreground.opacity(0.18);
            let mut dash = GUTTER;
            while dash < GUTTER + width {
                pen.fill(dash, top - 1.0, 2.0, 1.0, line);
                dash += 6.0;
            }
        });
        let quiet = mix(self.tone.muted, self.tone.background, 0.36);
        // Where nothing was seen yet, say so, not to look broken.
        if let Some(oldest) = self.data.sessions.first().map(|s| s.start_ns) {
            let gap = self.shown.x_of(oldest, GUTTER, width) - GUTTER;
            if gap > 260.0 {
                let said = format!("no compiles seen before {}", clock(oldest));
                let x = GUTTER + gap.min(width) / 2.0;
                pen.text(said, x, 0.0, STRIP, 0.5, quiet);
            }
        }
        // The same count as at the top of the window and each machine's head.
        let figure = pen.shape(running.to_string(), 18.0, true, self.tone.foreground);
        pen.write(&figure, 36.0, 14.0, 24.0, 0.5);
        let muted = mix(self.tone.muted, self.tone.background, 0.15);
        pen.text(format!("of {slots}"), 36.0, 37.0, 16.0, 0.5, muted);
        self.crosshair(&mut pen, width, STRIP);
        Hit {
            bounds: pen.bounds(GUTTER, 0.0, width, STRIP),
            what: What::Strip { shown: self.shown },
        }
    }
}

impl ClusterView {
    /// Glide to another time: `span` long, up to `end` or, without one, now.
    pub(super) fn choose(&mut self, span: u64, end: Option<u64>) {
        let (shown, _) = self.look.shown(now_ns());
        self.look.glide = Some((shown, Instant::now()));
        self.look.span = span;
        self.look.end = end;
    }

    /// Zoom the time in view by `factor`, holding the moment under `x` where it
    /// is. Pointed past the plot, its nearer end is held.
    fn zoom_at(&mut self, factor: f64, x: Pixels) {
        let now = now_ns();
        let (left, width) = self.look.plot.get();
        let at = f64::from(((x.as_f32() - left) / width.max(1.0)).clamp(0.0, 1.0));
        let end = self.look.end.unwrap_or(now);
        let (span, end) = zoomed(self.look.span, end, factor, at, now);
        self.look.span = span;
        self.look.end = end;
        self.look.glide = None;
    }

    fn wheel(&mut self, event: &ScrollWheelEvent, cx: &mut Context<Self>) {
        // Wheel up, or fingers apart, zooms in.
        let delta = match event.delta {
            ScrollDelta::Pixels(by) => -by.y.as_f32(),
            ScrollDelta::Lines(by) => -by.y * 33.0,
        };
        // A pinch comes in small steps, a wheel in large ones.
        let rate = if delta.abs() < 50.0 { 0.01 } else { 0.0025 };
        self.zoom_at(f64::from(delta * rate).exp(), event.position.x);
        cx.notify();
    }

    /// Point out one build on the lanes, or none when it was pointed out.
    fn pick(&mut self, build: &str, cx: &mut Context<Self>) {
        let again = self.look.picked.as_deref() == Some(build);
        self.look.picked = (!again).then(|| build.to_owned());
        cx.notify();
    }

    fn hit(&self) -> Option<Hit> {
        let pointer = self.look.pointer?;
        let hits = self.look.hits.borrow();
        let found = hits.values().flatten();
        found
            .filter(|hit| hit.bounds.contains(&pointer))
            .last()
            .cloned()
    }

    /// What a click on the lanes does.
    fn press(&mut self, data: &Data, cx: &mut Context<Self>) {
        let Some(hit) = self.hit() else {
            return;
        };
        match hit.what {
            What::Number { .. } => return,
            What::Strip { shown } => {
                let when = shown.at(self.share_of(&hit.bounds));
                let span = (shown.span / 6).max(15 * SECOND);
                self.choose(span, Some(now_ns().min(when + span / 2)));
            }
            What::Bar { bar, .. } if bar.jobs.len() > 1 => {
                let around = (bar.end_ns - bar.start_ns) / 10;
                let span = (bar.end_ns - bar.start_ns + 2 * around).max(NARROWEST);
                self.choose(span, Some(bar.start_ns.saturating_sub(around) + span));
            }
            What::Bar { bar, .. } => {
                let job = &data.jobs[bar.jobs[0]];
                // A failed one opens its record; any other points its build out.
                let known = job
                    .trouble
                    .as_ref()
                    .filter(|key| data.trouble(key).is_some());
                match known {
                    Some(key) => self.open_trouble(key.clone(), cx),
                    None => self.pick(&job.part().to_owned(), cx),
                }
            }
        }
        cx.notify();
    }

    /// Where the pointer is over something, from its left to its right.
    fn share_of(&self, bounds: &Bounds<Pixels>) -> f32 {
        let x = self.look.pointer.map_or(px(0.0), |p| p.x);
        (x - bounds.left()).as_f32() / bounds.size.width.as_f32().max(1.0)
    }

    fn told(&self, data: &Data, hit: &Hit) -> Option<Vec<TipLine>> {
        let (say, now) = (|text: String| TipLine::say(text), now_ns());
        Some(match &hit.what {
            What::Number { place, said } => vec![say(place.clone()), say(said.clone())],
            What::Bar { bar, place } => data.told(&bar.jobs, place, now),
            What::Strip { shown } => {
                let when = shown.at(self.share_of(&hit.bounds));
                if when > now {
                    return None;
                }
                let count = |place| {
                    let jobs = data.jobs.iter().filter(move |job| job.place == place);
                    jobs.filter(|j| j.start_ns <= when && j.end(now) > when)
                        .count()
                };
                vec![
                    say(format!("{} · {}", clock(when), ago(now - when))),
                    say(format!(
                        "{} lanes busy on the cluster",
                        count(Place::Cluster)
                    )),
                    say(format!("{} compiles on this machine", count(Place::Here))),
                    say("Click to zoom in.".to_owned()),
                ]
            }
        })
    }

    fn tip(&self, data: &Data, hit: Option<&Hit>, cx: &App) -> Option<impl IntoElement> {
        let lines = self.told(data, hit?)?;
        let at = self.look.pointer?;
        let tone = tones(cx);
        let radius = cx.theme().radius;
        let lines = lines.into_iter().enumerate().map(move |(n, line)| {
            let el = match (n, line.severity, line.code) {
                (0, ..) => div().text_sm().font_semibold().text_color(tone.foreground),
                (_, Some(severity), _) => div().pt(d(3.0)).text_color(tone.of(severity)),
                (_, None, true) => div()
                    .pt(d(3.0))
                    .font_family(tokens::MONO)
                    .text_color(tone.foreground),
                _ => div().text_color(tone.muted),
            };
            el.child(line.text)
        });
        Some(deferred(
            anchored()
                .position(at + point(px(14.0), px(18.0)))
                .snap_to_window_with_margin(px(6.0))
                .child(
                    v_flex()
                        .max_w(d(560.0))
                        .gap(px(1.0))
                        .px(d(10.0))
                        .py(d(8.0))
                        .rounded(radius)
                        .bg(tone.background.opacity(0.95))
                        .border_1()
                        .border_color(tone.border)
                        .shadow_lg()
                        .text_xs()
                        .children(lines),
                ),
        ))
    }

    /// The choice of time, and what the colours of the numbers say.
    fn time_bar(&self, now: u64, cx: &mut Context<Self>) -> Div {
        let tone = tones(cx);
        let spans = SPANS.map(|(title, seconds)| {
            let span = seconds * SECOND;
            Button::new(title)
                .small()
                .ghost()
                .selected(self.look.end.is_none() && self.look.span == span)
                .label(title)
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.choose(span, None);
                    cx.notify();
                }))
        });
        let steps = [0.0, 0.25, 0.5, 0.75, 1.0]
            .map(|load| div().size(d(10.0)).rounded(d(3.0)).bg(heat(load)));
        let key = h_flex()
            .flex_none()
            .gap(d(12.0))
            .text_xs()
            .text_color(tone.muted)
            .child("Core idle")
            .children(steps)
            .child("full");
        chrome::header(cx)
            .px(d(12.0))
            .child(div().text_sm().child("Window"))
            .children(spans)
            .child(chrome::divider(cx))
            .child(key)
            .child(div().flex_1())
            .when_some(self.look.end, |bar, end| {
                let back = ago(now.saturating_sub(end));
                bar.child(
                    div()
                        .text_xs()
                        .text_color(tone.muted)
                        .child(format!("Zoomed in, ending {back}")),
                )
                .child(
                    Button::new("nebula-lanes-follow")
                        .small()
                        .outline()
                        .label("Follow the builds")
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.choose(view.look.span, None);
                            cx.notify();
                        })),
                )
            })
    }

    /// What the colours and shapes of the lanes mean. A click on a build points
    /// it out.
    fn legend(&self, data: &Data, from: u64, now: u64, cx: &mut Context<Self>) -> Div {
        let tone = tones(cx);
        let mut in_view: Vec<&str> = Vec::new();
        // The newest first, as the row can hold only so many.
        for job in data.jobs.iter().rev() {
            if job.end(now) >= from && !in_view.contains(&job.part()) {
                in_view.push(job.part());
            }
        }
        let builds = in_view.into_iter().enumerate().map(|(n, build)| {
            let picked = self.look.picked.as_deref() == Some(build);
            let name = build.to_owned();
            h_flex()
                .id(("nebula-lane-build", n))
                .flex_none()
                .gap(d(4.0))
                .h(d(22.0))
                .px(d(8.0))
                .rounded(cx.theme().radius)
                .cursor_pointer()
                .when(picked, |el| {
                    el.bg(tone.hover).font_medium().text_color(tone.foreground)
                })
                .hover(move |s| s.bg(tone.hover))
                .child(swatch(data.color(build)))
                .child(build.to_owned())
                .tooltip(move |window, cx| {
                    let said = if picked {
                        "Show every build alike"
                    } else {
                        "Point this build out"
                    };
                    Tooltip::new(said).build(window, cx)
                })
                .on_click(cx.listener(move |view, _, _, cx| view.pick(&name, cx)))
        });
        let builds: Vec<_> = builds.collect();
        let cached = data.jobs.iter().any(|job| job.place == Place::Cache);
        let note = |said: &'static str| div().flex_none().child(said);
        chrome::header(cx)
            .px(d(12.0))
            .text_xs()
            .text_color(tone.muted)
            .whitespace_nowrap()
            .child(
                h_flex()
                    .id("nebula-lane-builds")
                    .min_w_0()
                    .gap(d(8.0))
                    .overflow_x_scroll()
                    .children(builds),
            )
            .child(note("Outlined: running"))
            .child(note("Grey: fetching inputs"))
            .child(note("Pale: short jobs together, click to zoom in"))
            .when(cached, |bar| {
                bar.child(
                    h_flex()
                        .flex_none()
                        .gap(d(4.0))
                        .child(swatch(hex(CACHE)))
                        .child("From cache"),
                )
            })
            .child(note("Amber: failed or given up, then run again").text_color(tone.warn))
            .child(note("Red: failed").text_color(tone.bad))
            .child(div().flex_1())
            .child(note("Ctrl + scroll or pinch zooms the time"))
    }

    /// Where the jobs of the picked build ran, and what kept some here.
    fn picked_build(&self, data: &Data, cx: &App) -> Option<Div> {
        let picked = self.look.picked.as_deref()?;
        let tone = tones(cx);
        let mine = || data.jobs.iter().filter(|job| job.part() == picked);
        let listed = |of: Vec<(&str, usize)>| {
            let last = of.len().saturating_sub(1);
            h_flex()
                .flex_none()
                .gap_1()
                .children(of.into_iter().enumerate().map(move |(at, (name, n))| {
                    let dot = if at < last { " ·" } else { "" };
                    h_flex()
                        .gap_1()
                        .child(name.to_owned())
                        .child(
                            div()
                                .font_medium()
                                .text_color(tone.foreground)
                                .child(n.to_string()),
                        )
                        .child(dot)
                }))
        };
        let mut kept: HashMap<&str, usize> = HashMap::new();
        for job in mine() {
            if let Some(why) = &job.kept {
                *kept.entry(&why.why).or_default() += 1;
            }
        }
        let mut kept: Vec<_> = kept.into_iter().collect();
        kept.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        Some(
            chrome::header(cx)
                .px(d(12.0))
                .text_xs()
                .overflow_hidden()
                .whitespace_nowrap()
                .child(div().flex_none().font_semibold().child(picked.to_owned()))
                .child(listed(spread(data, mine())))
                .when(!kept.is_empty(), |bar| {
                    bar.child(
                        h_flex()
                            .text_color(tone.muted)
                            .gap_1()
                            .child("Kept on this machine:")
                            .child(listed(kept)),
                    )
                }),
        )
    }

    /// A machine's head, and its lanes under it when it is open.
    fn machine_panel(&self, at: usize, scene: &Scene, cx: &mut Context<Self>) -> Option<Div> {
        let machine = scene.data.machines.get(at)?;
        let tone = scene.tone;
        let open = !self.look.folded.contains(&machine.key);
        let agents: Vec<_> = machine
            .agents
            .iter()
            .map(|at| &scene.data.agents[*at])
            .collect();
        let key = machine.key.clone();
        let head = chrome::header(cx)
            .id(("nebula-machine", at))
            .px(d(12.0))
            .bg(tone.surface)
            .when(!open, |el| el.border_b_0())
            .cursor_pointer()
            .child(fold(open).text_color(tone.muted))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .font_semibold()
                    .child(machine.name.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .font_family(tokens::MONO)
                    .text_color(tone.muted)
                    .child(machine.note.clone()),
            )
            .children((!agents.is_empty()).then(|| machine_state(&agents, cx).text_sm()))
            .on_click(cx.listener(move |view, _, _, cx| {
                if !view.look.folded.remove(&key) {
                    view.look.folded.insert(key.clone());
                }
                cx.notify();
            }));
        let height = ROW * machine.lanes.len() as f32 + AXIS;
        let drawing = scene.clone();
        let hits = self.look.hits.clone();
        Some(
            v_flex()
                .w_full()
                .flex_none()
                .border_1()
                .border_color(tone.border)
                .rounded(cx.theme().radius)
                .overflow_hidden()
                .child(head)
                .when(open, |el| {
                    el.child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, _, window, cx| {
                                let Some(machine) = drawing.data.machines.get(at) else {
                                    return;
                                };
                                let found = drawing.machine(machine, bounds, window, cx);
                                // A lane scrolled out of sight is not pointed at.
                                let seen = window.content_mask().bounds;
                                let found = found.into_iter().map(|hit| Hit {
                                    bounds: hit.bounds.intersect(&seen),
                                    ..hit
                                });
                                hits.borrow_mut()
                                    .insert(machine.key.clone(), found.collect());
                            },
                        )
                        .w_full()
                        .h(d(height)),
                    )
                }),
        )
    }

    /// Draw again soon when something on the lanes moves by itself.
    fn keep_moving(&mut self, data: &Data, gliding: bool, window: &Window, cx: &mut Context<Self>) {
        if gliding {
            window.request_animation_frame();
            return;
        }
        let lit = self.look.ended.values().any(|at| at.elapsed() < FLASH);
        let running = data.jobs.iter().rev().any(|job| job.end_ns.is_none());
        if (lit || running) && !window.is_window_minimized() {
            self.look.next_frame = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(FRAME).await;
                // The view may be gone by then.
                let _ = this.update(cx, |_, cx| cx.notify());
            }));
        }
    }

    pub(super) fn lanes(
        &mut self,
        data: &Rc<Data>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let now = now_ns();
        let (shown, gliding) = self.look.shown(now);
        if !gliding {
            self.look.glide = None;
        }
        self.keep_moving(data, gliding, window, cx);
        let hit = self.hit();
        // What is folded or gone is not drawn, and is not to be pointed at.
        self.look.hits.borrow_mut().clear();
        let flash = self.look.ended.iter().filter_map(|(key, at)| {
            let left = 1.0 - at.elapsed().as_secs_f32() / FLASH.as_secs_f32();
            (left > 0.0).then(|| (key.clone(), left))
        });
        let scene = Scene {
            data: data.clone(),
            tone: tones(cx),
            shown,
            now,
            picked: self.look.picked.clone(),
            pointer: self.look.pointer,
            hover: hit.as_ref().map(|hit| hit.what.clone()),
            flash: Rc::new(flash.collect()),
            moved: (now / 1_000_000 % 540) as f32 / 45.0,
        };
        // The embedded lanes have no head above them that says it.
        let lost = data.lost.as_ref();
        let lost = lost.filter(|_| self.embedded || data.status.is_none());
        let lost = lost.map(|why| {
            let said = format!("No contact with the cluster: {why}");
            chrome::message(Severity::Error, said, cx)
        });
        let machines: Vec<_> = (0..data.machines.len())
            .filter_map(|at| self.machine_panel(at, &scene, cx))
            .collect();
        let body = if machines.is_empty() {
            chrome::empty_state(
                IconName::Server,
                "No agents",
                "Start an agent and give it the coordinators' addresses.",
                cx,
            )
            .into_any_element()
        } else {
            let list = v_flex().p(d(12.0)).gap(d(12.0)).children(machines);
            page("nebula-cluster-lanes", list)
        };
        let ground = mix(scene.tone.background, scene.tone.foreground, 0.012);
        let (drawing, hits) = (scene.clone(), self.look.hits.clone());
        let strip = div()
            .w_full()
            .flex_none()
            // In line with the lanes, which are inside a panel and its edge.
            .px(d(13.0))
            .bg(ground)
            .border_b_1()
            .border_color(scene.tone.border)
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, cx| {
                        let hit = drawing.strip(bounds, window, cx);
                        hits.borrow_mut().insert("strip".to_owned(), vec![hit]);
                    },
                )
                .w_full()
                .h(d(STRIP)),
            );
        let tip = self.tip(data, hit.as_ref(), cx);
        let pressable = hit.is_some_and(|hit| !matches!(hit.what, What::Number { .. }));
        let (plot, view, pressed) = (self.look.plot.clone(), cx.entity(), data.clone());
        v_flex()
            .id("nebula-lanes-of-cluster")
            .relative()
            .size_full()
            .when(pressable, |el| el.cursor_pointer())
            .on_mouse_move(cx.listener(|view, event: &MouseMoveEvent, _, cx| {
                view.look.pointer = Some(event.position);
                cx.notify();
            }))
            .on_hover(cx.listener(|view, over: &bool, _, cx| {
                if !over {
                    view.look.pointer = None;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |view, _, _, cx| view.press(&pressed, cx)))
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        let scale = window.rem_size().as_f32() / 14.0;
                        let left = bounds.left().as_f32() + (GUTTER + 13.0) * scale;
                        let gone = (GUTTER + MARGIN + 26.0) * scale;
                        plot.set((left, bounds.size.width.as_f32() - gone));
                        // Before the list below it sees the wheel, and scrolls.
                        window.on_mouse_event(move |event: &ScrollWheelEvent, phase, _, cx| {
                            let zooms = event.modifiers.control || event.modifiers.platform;
                            if phase == DispatchPhase::Capture
                                && zooms
                                && bounds.contains(&event.position)
                            {
                                cx.stop_propagation();
                                view.update(cx, |view, cx| view.wheel(event, cx));
                            }
                        });
                    },
                )
                .absolute()
                .size_full(),
            )
            .children(lost)
            .child(self.time_bar(now, cx))
            .child(self.legend(data, shown.from(), now, cx))
            .children(self.picked_build(data, cx))
            .child(strip)
            .child(div().flex_1().min_h_0().child(body))
            .children(tip)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: GPUI's `test` macro would replace `#[test]`.
    use super::{bars, fit, names, ticks, zoomed, Job, Place, Shown, NARROWEST, SECOND};

    #[test]
    fn short_jobs_share_a_bar_and_long_ones_keep_their_own() {
        // 1000 px show 1000 ns, so a nanosecond is a pixel.
        let job = |title: &str, start, end| Job::new(Place::Cluster, title, start, Some(end));
        let jobs = [
            job("a", 0, 10),
            job("b", 11, 50),
            job("c", 52, 60),
            job("long", 62, 400),
            job("d", 401, 410),
            job("far", 700, 710),
        ];
        let shown = Shown {
            span: 1000,
            to: 1000,
        };
        let all: Vec<usize> = (0..jobs.len()).collect();
        let bars = bars(&jobs, &all, shown, 1000.0, 1000);
        let spans: Vec<_> = bars.iter().map(|b| (b.jobs.len(), b.named)).collect();
        assert_eq!(spans, [(3, 1), (1, 3), (1, 4), (1, 5)]);
        assert_eq!((bars[0].start_ns, bars[0].end_ns), (0, 60));
    }

    #[test]
    fn a_shared_bar_says_the_names_it_has_room_for() {
        let jobs = || vec![("cc", 3), ("syn", 9), ("serde", 5), ("quote", 1)];
        assert_eq!(names(jobs(), 6), "syn +3");
        assert_eq!(names(jobs(), 14), "syn, serde +2");
        assert_eq!(names(jobs(), 60), "syn, serde, cc, quote");
        assert_eq!(fit("serde_json", 6), "serde…");
    }

    #[test]
    fn a_zoom_holds_the_moment_under_the_pointer() {
        let (now, end) = (10_000 * SECOND, 9_000 * SECOND);
        let (span, to) = zoomed(1_000 * SECOND, end, 0.5, 0.25, now);
        // A quarter into the time is 8250 s, before and after.
        assert_eq!((span, to), (500 * SECOND, Some(8_625 * SECOND)));
        // At the present it goes on following, and has its limits.
        let (span, to) = zoomed(1_000 * SECOND, now, 0.5, 1.0, now);
        assert_eq!((span, to), (500 * SECOND, None));
        assert_eq!(zoomed(SECOND, now, 0.001, 1.0, now).0, NARROWEST);
    }

    #[test]
    fn times_are_marked_in_round_steps_from_now() {
        let now = 1_000_000 * SECOND;
        let shown = Shown {
            span: 120 * SECOND,
            to: now,
        };
        let marks: Vec<u64> = ticks(shown, 1_200.0, now)
            .iter()
            .map(|t| t / SECOND)
            .collect();
        assert_eq!(marks, [0, 15, 30, 45, 60, 75, 90, 105, 120]);
    }
}
