//! The session screen: the frame strip, the lanes with their memory counters
//! and sync arrows, the Frame / Span / Memory details and the analysis tabs.
//!
//! The view never reads the recording on the UI thread beyond what is in
//! memory: spans the timeline lacks are drawn from a coarser level while a
//! background task loads them, and every panel query is a cancellable task
//! ([`jobs`]).

mod gpu;
pub mod interpret;
pub mod jobs;
pub mod layout;
mod panels;
pub mod queries;
pub mod strip;
pub mod style;
pub(crate) mod tables;
pub use tables::count;
pub mod time;
pub mod timeline;
mod timeline_surface;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use editor_task_queue::{TaskDescription, TaskDuration};
use gpui::prelude::FluentBuilder;
use gpui::*;
use profiling_store::{Recording, Request};
use serde::{Deserialize, Serialize};
use ui::PixelsExt as _;
use ui::{
    h_flex,
    input::{InputEvent, InputState},
    menu::PopupMenuItem,
    scroll::ScrollbarState,
    v_flex, ActiveTheme,
};
use ui_common::in_task::InTask as _;

use jobs::Job;
use layout::Layout;
use queries::{
    LinkSource, MemoryChange, MemoryDetails, RangeStats, SpanDetails, SpanRef, SyncEdge, TreeRow,
};
use style::Palette;
use tables::{BottomTab, TableState};
use time::{MaxPyramid, Window as TimeWindow, BUDGETS};

const SIDE_DEFAULT: f32 = 330.0;
const BOTTOM_DEFAULT: f32 = 190.0;
/// Chunks one loader task reads before the view paints again.
const LOAD_BATCH: usize = 96;
/// Memory steps at least this large are marked on the video curve.
const MEMORY_MARK: u64 = 48 << 20;
const SAVE_DELAY: std::time::Duration = std::time::Duration::from_millis(600);

/// What the toolbar asks the window for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionEvent {
    /// Back to the start screen.
    NewRecording,
    Open,
    ExportCsv,
    ExportChromeTrace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SideTab {
    Frame,
    Span,
    Memory,
}

/// How the user left the docks.
#[derive(Clone, Copy, Serialize, Deserialize, Debug, PartialEq)]
#[serde(default)]
pub struct DockLayout {
    pub side_width: f32,
    pub bottom_height: f32,
    pub side_open: bool,
    pub bottom_open: bool,
    pub sync_arrows: bool,
}

impl Default for DockLayout {
    fn default() -> Self {
        Self {
            side_width: SIDE_DEFAULT,
            bottom_height: BOTTOM_DEFAULT,
            side_open: true,
            bottom_open: true,
            sync_arrows: true,
        }
    }
}

fn dock_file() -> Option<std::path::PathBuf> {
    engine_state::get_project_path()
        .map(|p| std::path::PathBuf::from(p).join(".pulsar/flamegraph_layout.json"))
}

enum Drag {
    Pan {
        x: f32,
        y: f32,
        window: TimeWindow,
        scroll: f32,
        moved: bool,
    },
    Strip {
        anchor: usize,
    },
    Side,
    Bottom,
}

#[derive(Clone, Debug, PartialEq)]
struct Hover {
    /// In window coordinates.
    at: Point<Pixels>,
    title: String,
    lines: Vec<String>,
    /// The timeline item: (track, scope id, start).
    item: Option<(u32, u64, u64)>,
}

/// The range key of a panel query: stream, first and last frame, budget.
type RangeKey = (usize, usize, usize, usize);

pub struct SessionView {
    recording: Arc<Recording>,
    layout: Rc<Layout>,
    folded: layout::Folds,
    gpu_notes: HashMap<u32, &'static str>,
    stream: usize,
    pyramids: Vec<Arc<MaxPyramid>>,
    medians: Vec<u64>,
    budget: usize,
    /// The selected frames, `a..=b`.
    selected_frames: (usize, usize),
    strip: strip::StripView,
    time: TimeWindow,
    scroll_y: f32,
    selected: Option<SpanRef>,
    hover: Option<Hover>,
    side_tab: SideTab,
    bottom_tab: BottomTab,
    docks: DockLayout,
    search: Entity<InputState>,
    filter: String,
    table: TableState,
    drag: Option<Drag>,
    painted: Rc<RefCell<timeline::Painted>>,
    /// The surface the timeline is drawn into.
    graph: Rc<RefCell<timeline_surface::GraphState>>,
    /// Redraws the rest of the window once a pan or zoom pauses.
    settle: Option<Task<()>>,
    strip_bounds: Rc<Cell<Bounds<Pixels>>>,
    memory_marks: Arc<Vec<(u64, i64)>>,
    // Chunk loading.
    wanted: Vec<Request>,
    loader: Option<Task<()>>,
    // Panel queries.
    stats: Job<RangeKey, RangeStats>,
    span: Job<(u32, u64), SpanDetails>,
    edges: Job<(usize, usize, usize), Vec<SyncEdge>>,
    span_edges: Job<(u32, u64), Vec<SyncEdge>>,
    tree: Job<(usize, usize, usize, Option<(u32, u64)>), (Vec<TreeRow>, bool)>,
    memory: Job<(usize, usize, usize), MemoryDetails>,
    changes: Job<(usize, usize, usize), (Vec<MemoryChange>, bool)>,
    side_scroll: ScrollHandle,
    side_scrollbar: ScrollbarState,
    layout_save: Option<Task<()>>,
    focus: FocusHandle,
    _search: Subscription,
}

impl EventEmitter<SessionEvent> for SessionView {}

impl Focusable for SessionView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// The stream a viewer most likely means: the headset's, else the game's,
/// else the viewport's, else the one with most frames.
fn preferred_stream(recording: &Recording) -> usize {
    let name = |i: usize| {
        recording
            .string(recording.streams[i].name)
            .to_ascii_lowercase()
    };
    if let Some(i) = (0..recording.streams.len())
        .find(|&i| time::is_headset_stream(&name(i)) && recording.streams[i].frames.len() > 1)
    {
        return i;
    }
    for wanted in ["game", "viewport"] {
        if let Some(i) = (0..recording.streams.len())
            .find(|&i| name(i).contains(wanted) && recording.streams[i].frames.len() > 1)
        {
            return i;
        }
    }
    (0..recording.streams.len())
        .max_by_key(|&i| recording.streams[i].frames.len())
        .unwrap_or(0)
}

/// Large steps of video memory, for the markers on its curve.
fn memory_marks(recording: &Recording) -> Vec<(u64, i64)> {
    let mut out = Vec::new();
    for series in &recording.memory {
        // A step is marked where its frame began: at the sample before it.
        let mut previous: Option<(u64, u64)> = None;
        for point in &series.points {
            let Some(v) = point.video_allocated else {
                continue;
            };
            if let Some((at, p)) = previous {
                if p.abs_diff(v) >= MEMORY_MARK {
                    out.push((at, v as i64 - p as i64));
                }
            }
            previous = Some((point.t_ns, v));
        }
    }
    out.sort_unstable();
    out
}

impl SessionView {
    pub fn new(
        recording: Arc<Recording>,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Filter by name"));
        let subscription =
            cx.subscribe(&search, |this: &mut Self, input, event: &InputEvent, cx| {
                if let InputEvent::Change = event {
                    this.filter = input.read(cx).text().to_string().to_lowercase();
                    this.table.invalidate();
                    cx.notify();
                }
            });
        let stream = preferred_stream(&recording);
        let pyramids: Vec<Arc<MaxPyramid>> = recording
            .streams
            .iter()
            .map(|s| Arc::new(MaxPyramid::of_stream(s)))
            .collect();
        let medians = recording
            .streams
            .iter()
            .map(|s| time::median(&s.frames.iter().map(|f| f.cost_ns()).collect::<Vec<_>>()))
            .collect();
        let budget = time::default_budget(&recording, stream);
        // Open on the worst frame: usually why the recording was made.
        let frames = recording.streams.get(stream).map_or(0, |s| s.frames.len());
        let worst = pyramids
            .get(stream)
            .and_then(|p| p.arg_max(0, frames))
            .unwrap_or(0);
        let mut gpu_notes = HashMap::new();
        for lane in 0..recording.lanes.len() as u32 {
            if let Some(note) = layout::gpu_placement(&recording, lane) {
                gpu_notes.insert(lane, note);
            }
        }
        let folded = layout::Folds::default();
        let layout = Rc::new(layout::build(&recording, &folded, &gpu_notes));
        let marks = Arc::new(memory_marks(&recording));
        let time = TimeWindow::new(recording.totals.t_min, recording.totals.t_max);
        let docks = DockLayout::default();
        let mut this = Self {
            layout,
            folded,
            gpu_notes,
            stream,
            pyramids,
            medians,
            budget,
            selected_frames: (worst, worst),
            strip: strip::StripView::around(worst, frames),
            time,
            scroll_y: 0.0,
            selected: None,
            hover: None,
            side_tab: SideTab::Frame,
            bottom_tab: BottomTab::Functions,
            docks,
            search,
            filter: String::new(),
            table: TableState::new(),
            drag: None,
            painted: Rc::default(),
            graph: Rc::default(),
            settle: None,
            strip_bounds: Rc::default(),
            memory_marks: marks,
            wanted: Vec::new(),
            loader: None,
            stats: Job::default(),
            span: Job::default(),
            edges: Job::default(),
            span_edges: Job::default(),
            tree: Job::default(),
            memory: Job::default(),
            changes: Job::default(),
            side_scroll: ScrollHandle::new(),
            side_scrollbar: ScrollbarState::default(),
            layout_save: None,
            focus: cx.focus_handle(),
            _search: subscription,
            recording,
        };
        this.fit();
        if let Some(path) = dock_file() {
            cx.in_task(
                TaskDescription::new("Read profiler layout", "profiler", TaskDuration::Short),
                move |_| {
                    engine_fs::virtual_fs::read_to_string(&path)
                        .ok()
                        .and_then(|t| serde_json::from_str::<DockLayout>(&t).ok())
                },
                |this: &mut Self, saved, cx| {
                    if let Some(saved) = saved {
                        this.docks = saved;
                        cx.notify();
                    }
                },
            )
            .detach();
        }
        this.refresh_queries(cx);
        this
    }

    pub fn recording(&self) -> &Arc<Recording> {
        &self.recording
    }

    fn stream_frames(&self) -> usize {
        self.recording
            .streams
            .get(self.stream)
            .map_or(0, |s| s.frames.len())
    }

    fn budget_ms(&self) -> f64 {
        BUDGETS[self.budget].ms
    }

    /// Where the selected frames lie on each processor, or the whole
    /// recording when it has no frames.
    fn selection_windows(&self) -> queries::FrameWindows {
        let (a, b) = self.selected_frames;
        queries::frame_windows(&self.recording, self.stream, a, b).unwrap_or_else(|| {
            let totals = &self.recording.totals;
            queries::FrameWindows::only((totals.t_min, totals.t_max + 1))
        })
    }

    /// The selected frames' CPU parts: what links and moments are matched
    /// against.
    fn selection_range(&self) -> (u64, u64) {
        self.selection_windows().cpu
    }

    fn session_length(&self) -> f64 {
        (self.recording.totals.t_max - self.recording.totals.t_min).max(1_000) as f64 * 1.1
    }

    /// Show the selected frames with a little room around them.
    fn fit(&mut self) {
        let (a, b) = self.selected_frames;
        // A headset frame's image reaches the display a couple of refreshes
        // later.
        let extra = if a == b && !self.recording.headset.is_empty() {
            self.recording
                .headset
                .first()
                .map_or(0, |h| h.predicted_period_ns * 2)
        } else {
            0
        };
        self.time = match self
            .recording
            .streams
            .get(self.stream)
            .and_then(|s| time::fit_frames(s, a, b, extra))
        {
            Some(w) => w,
            None => TimeWindow::new(self.recording.totals.t_min, self.recording.totals.t_max),
        };
    }

    fn fit_all(&mut self) {
        self.time = TimeWindow::new(self.recording.totals.t_min, self.recording.totals.t_max);
    }

    pub fn select_frames(&mut self, a: usize, b: usize, cx: &mut Context<Self>) {
        let last = self.stream_frames().saturating_sub(1);
        let (a, b) = (a.min(last), b.min(last));
        let (a, b) = (a.min(b), a.max(b));
        if self.selected_frames == (a, b) && self.selected.is_none() {
            return;
        }
        self.selected_frames = (a, b);
        self.selected = None;
        if self.side_tab == SideTab::Span {
            self.side_tab = SideTab::Frame;
        }
        self.strip = self.strip.showing(b, self.stream_frames());
        self.fit();
        self.table.invalidate();
        self.refresh_queries(cx);
        cx.notify();
    }

    pub fn step_frame(&mut self, by: isize, cx: &mut Context<Self>) {
        let at = self.selected_frames.1.saturating_add_signed(by);
        self.select_frames(at, at, cx);
    }

    pub fn next_spike(&mut self, cx: &mut Context<Self>) {
        let Some(stream) = self.recording.streams.get(self.stream) else {
            return;
        };
        let median = self.medians.get(self.stream).copied().unwrap_or(0);
        let durations: Vec<u64> = stream.frames.iter().map(|f| f.cost_ns()).collect();
        if let Some(i) = time::next_spike(&durations, median, self.selected_frames.1) {
            self.select_frames(i, i, cx);
        }
    }

    pub fn set_stream(&mut self, stream: usize, cx: &mut Context<Self>) {
        if stream == self.stream || stream >= self.recording.streams.len() {
            return;
        }
        // Keep looking at the same moment.
        let (t, _) = self.selection_range();
        self.stream = stream;
        let frames = &self.recording.streams[stream].frames;
        let at = self.recording.streams[stream]
            .frame_at(t)
            .unwrap_or(0)
            .min(frames.len().saturating_sub(1));
        self.selected_frames = (at, at);
        self.budget = time::default_budget(&self.recording, stream);
        self.strip = strip::StripView::around(at, frames.len());
        self.selected = None;
        self.fit();
        self.stats.reset();
        self.table.invalidate();
        self.refresh_queries(cx);
        cx.notify();
    }

    pub fn select_span(&mut self, span: SpanRef, cx: &mut Context<Self>) {
        self.selected = Some(span);
        self.side_tab = SideTab::Span;
        // Bring the frame it belongs to into the selection, and the span
        // into view.
        let (a, b) = self.selected_frames;
        let (t0, t1) = self.selection_windows().bounds();
        if span.end_ns() < t0 || span.start_ns > t1 {
            if let Some(i) = self
                .recording
                .streams
                .get(self.stream)
                .and_then(|s| s.frame_at(span.start_ns))
            {
                if i < a || i > b {
                    self.selected_frames = (i, i);
                    self.strip = self.strip.showing(i, self.stream_frames());
                    self.fit();
                }
            }
        }
        if (span.end_ns() as f64) < self.time.start || span.start_ns as f64 > self.time.end {
            let pad = (span.duration_ns / 2).max(2_000_000);
            self.time = TimeWindow::new(span.start_ns.saturating_sub(pad), span.end_ns() + pad);
        }
        self.table.invalidate();
        self.refresh_queries(cx);
        cx.notify();
    }

    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        self.selected = None;
        let b = self.selected_frames.1;
        self.selected_frames = (b, b);
        if self.side_tab == SideTab::Span {
            self.side_tab = SideTab::Frame;
        }
        self.fit();
        self.table.invalidate();
        self.refresh_queries(cx);
        cx.notify();
    }

    /// Start the queries the visible panels need and do not have.
    fn refresh_queries(&mut self, cx: &mut Context<Self>) {
        let (a, b) = self.selected_frames;
        let stream = self.stream;
        let budget = self.budget;
        let recording = &self.recording;
        let windows = self.selection_windows();
        let (t0, t1) = windows.cpu;

        let r = Arc::clone(recording);
        let budget_ms = self.budget_ms();
        self.stats.ensure(
            (stream, a, b, budget),
            "Profile frame statistics",
            cx,
            move |p| queries::range_stats(&r, stream, a, b, budget_ms, p),
            |v: &mut Self| &mut v.stats,
        );
        {
            let r = Arc::clone(recording);
            self.edges.ensure(
                (stream, a, b),
                "Profile sync links",
                cx,
                move |p| queries::sync_edges(&r, t0, t1, 40_000_000, p).map(Some),
                |v: &mut Self| &mut v.edges,
            );
        }
        if let Some(span) = self.selected {
            let r = Arc::clone(recording);
            self.span.ensure(
                (span.track, span.scope_id),
                "Profile span details",
                cx,
                move |p| queries::span_details(&r, span, p),
                |v: &mut Self| &mut v.span,
            );
            // The chain through the selection can reach past the frame.
            let r = Arc::clone(recording);
            self.span_edges.ensure(
                (span.track, span.scope_id),
                "Profile span links",
                cx,
                move |p| {
                    queries::sync_edges(
                        &r,
                        span.start_ns.saturating_sub(20_000_000),
                        span.end_ns() + 20_000_000,
                        40_000_000,
                        p,
                    )
                    .map(Some)
                },
                |v: &mut Self| &mut v.span_edges,
            );
        } else {
            self.span.reset();
            self.span_edges.reset();
        }
        if self.bottom_tab == BottomTab::CallTree && self.docks.bottom_open {
            let root = self.selected;
            let r = Arc::clone(recording);
            self.tree.ensure(
                (stream, a, b, root.map(|s| (s.track, s.scope_id))),
                "Profile call tree",
                cx,
                move |p| queries::call_tree(&r, windows, root, p),
                |v: &mut Self| &mut v.tree,
            );
        }
        if self.side_tab == SideTab::Memory && self.docks.side_open {
            let r = Arc::clone(recording);
            self.memory.ensure(
                (stream, a, b),
                "Profile memory at frame",
                cx,
                move |_| queries::memory_details(&r, stream, a, b).map(Some),
                |v: &mut Self| &mut v.memory,
            );
        }
        if self.bottom_tab == BottomTab::MemoryChanges && self.docks.bottom_open {
            let r = Arc::clone(recording);
            self.changes.ensure(
                (stream, a, b),
                "Profile memory changes",
                cx,
                move |_| queries::memory_changes(&r, stream, a, b).map(Some),
                |v: &mut Self| &mut v.changes,
            );
        }
    }

    /// The links to draw, and the scopes that stay bright.
    fn arrows(&self) -> (Arc<Vec<SyncEdge>>, Arc<HashSet<u64>>) {
        let Some(selected) = self.selected else {
            let edges = match self.edges.value() {
                Some(all)
                    if self.docks.sync_arrows
                        && self.selected_frames.0 == self.selected_frames.1 =>
                {
                    // Without a selection only what was recorded is drawn:
                    // guesses would clutter.
                    let (t0, t1) = self.selection_range();
                    Arc::new(
                        all.iter()
                            .filter(|e| {
                                e.source != LinkSource::Inferred
                                    && e.from.start_ns >= t0
                                    && e.from.start_ns < t1
                            })
                            .take(60)
                            .cloned()
                            .collect(),
                    )
                }
                _ => Arc::default(),
            };
            return (edges, Arc::default());
        };
        let empty = Vec::new();
        let all = self.span_edges.value().map_or(&empty, |a| a.as_ref());
        let mut related: HashSet<u64> = HashSet::from([selected.scope_id]);
        let mut used = Vec::new();
        // Follow the chain up (what the selection waited on) and down (what
        // it released), each in its own direction.
        for up in [true, false] {
            let mut frontier = vec![selected.scope_id];
            let mut seen = HashSet::from([selected.scope_id]);
            while let Some(at) = frontier.pop() {
                for e in all {
                    let (here, other) = if up {
                        (e.to.scope_id, e.from.scope_id)
                    } else {
                        (e.from.scope_id, e.to.scope_id)
                    };
                    if here == at && seen.insert(other) && seen.len() < 24 {
                        related.insert(other);
                        used.push(e.clone());
                        frontier.push(other);
                    }
                }
            }
        }
        if let Some(details) = self.span.value() {
            related.extend(details.children.iter().map(|c| c.scope_id));
        }
        if !self.docks.sync_arrows {
            used.clear();
        }
        (Arc::new(used), Arc::new(related))
    }

    /// What the selected frames handed to others, by a recorded link: a
    /// frame's GPU passes run after the frame's CPU part has ended.
    fn frame_work(&self) -> Arc<HashSet<u64>> {
        let (t0, t1) = self.selection_range();
        let linked = self.edges.value().map(|all| {
            all.iter()
                .filter(|e| {
                    e.source == LinkSource::Recorded
                        && e.from.start_ns >= t0
                        && e.from.start_ns <= t1
                })
                .map(|e| e.to.scope_id)
                .collect()
        });
        Arc::new(linked.unwrap_or_default())
    }

    // ---- loading ------------------------------------------------------------

    /// Take what the last paint was missing and load it in the background,
    /// one batch at a time; the newest paint's wishes replace the queue.
    fn request(&mut self, missing: Vec<Request>, cx: &mut Context<Self>) {
        self.wanted = missing;
        self.load_next(cx);
    }

    fn load_next(&mut self, cx: &mut Context<Self>) {
        if self.loader.is_some() || self.wanted.is_empty() {
            return;
        }
        let batch: Vec<Request> = self
            .wanted
            .drain(..self.wanted.len().min(LOAD_BATCH))
            .collect();
        let recording = Arc::clone(&self.recording);
        self.loader = Some(cx.in_task(
            TaskDescription::new("Load profile spans", "profiler", TaskDuration::Short),
            move |_| {
                let mut failed = None;
                for request in &batch {
                    if let Err(e) = recording.load(request) {
                        failed = Some(e.to_string());
                    }
                }
                failed
            },
            |this: &mut Self, failed, cx| {
                this.loader = None;
                if let Some(e) = failed {
                    // A block that cannot be read would be asked for again
                    // on every paint: say so and stop asking.
                    tracing::error!("profiler: cannot read the recording: {e}");
                    this.wanted.clear();
                    return;
                }
                this.load_next(cx);
                cx.notify();
            },
        ));
    }

    // ---- docks ------------------------------------------------------------

    fn save_docks(&mut self, cx: &mut Context<Self>) {
        let Some(path) = dock_file() else {
            return;
        };
        let docks = self.docks;
        // Debounced: a resize drag changes it on every mouse move.
        // Replacing the pending task drops its timer, so only the last
        // change is written.
        self.layout_save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            let _ = this.update(cx, |_, cx| {
                cx.in_task(
                    TaskDescription::new("Save profiler layout", "profiler", TaskDuration::Short),
                    move |_| {
                        let text =
                            serde_json::to_string_pretty(&docks).map_err(|e| e.to_string())?;
                        engine_fs::virtual_fs::write_file(&path, text.as_bytes())
                            .map_err(|e| e.to_string())
                    },
                    |_: &mut Self, result: Result<(), String>, _| {
                        if let Err(e) = result {
                            tracing::warn!("profiler layout not saved: {e}");
                        }
                    },
                )
                .detach();
            });
        }));
    }

    // ---- pointer ------------------------------------------------------------

    fn canvas_point(&self, at: Point<Pixels>) -> (f32, f32, f32) {
        let b = self.painted.borrow().bounds;
        (
            (at.x - b.origin.x).as_f32(),
            (at.y - b.origin.y).as_f32(),
            b.size.width.as_f32(),
        )
    }

    fn max_scroll(&self) -> f32 {
        let h = self.painted.borrow().bounds.size.height.as_f32() - timeline::RULER;
        (self.layout.height - h).max(0.0)
    }

    fn timeline_move(
        &mut self,
        at: Point<Pixels>,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let (x, y, width) = self.canvas_point(at);
        if let Some(Drag::Pan {
            x: x0,
            y: y0,
            window: from,
            scroll,
            moved,
        }) = &mut self.drag
        {
            let (dx, dy) = (x - *x0, y - *y0);
            let started = !*moved && dx.abs() + dy.abs() > 4.0;
            if started {
                *moved = true;
            }
            if *moved {
                let ns = -f64::from(dx / (width - timeline::GUTTER).max(1.0)) * from.len();
                let panned = from.pan_by(ns);
                let scroll = *scroll - dy;
                self.time = panned.clamp(self.recording.totals.t_min, self.recording.totals.t_max);
                self.scroll_y = scroll.clamp(0.0, self.max_scroll());
                // Once, as the drag starts: the cursor changes and any
                // tooltip goes.
                if self.hover.take().is_some() || started {
                    cx.notify();
                }
                self.redraw_graph(window, cx);
                return;
            }
        }
        if x > timeline::GUTTER && timeline::on_frame_row(y) {
            let hover = self.frame_hover(at, x, width);
            if hover != self.hover {
                self.hover = hover;
                cx.notify();
            }
            return;
        }
        let hit = (x > timeline::GUTTER)
            .then(|| self.painted.borrow().hit(x, y))
            .flatten();
        let hover = hit.map(|h| {
            let track = self.recording.tracks[h.track as usize];
            let lane = layout::lane_title(&self.recording, track.lane);
            let i = h.item;
            let name = self.recording.string(i.name).to_owned();
            let frame = self
                .recording
                .streams
                .get(self.stream)
                .map(|s| {
                    let track_name = self.recording.lanes[track.lane as usize].track_name;
                    let on_gpu = layout::is_gpu_track(self.recording.string(track_name));
                    time::frame_position(s, i.start_ns, on_gpu)
                });
            let unplaced = layout::position_unknown(self.gpu_notes.get(&track.lane).copied());
            let mut lines = Vec::new();
            let title = if i.count > 1 {
                lines.push(format!(
                    "{} spans, {} busy of {}",
                    i.count,
                    time::ms(i.busy_ns),
                    time::ms(i.end_ns - i.start_ns)
                ));
                lines.push(format!("longest: {name} ({})", time::ms(i.longest_ns)));
                format!("{} spans", i.count)
            } else {
                lines.push(time::ms(i.end_ns - i.start_ns));
                name
            };
            if unplaced {
                lines.push("Position unknown: only the duration was measured".to_owned());
            } else {
                lines.push(match frame {
                    Some(f) => format!("{lane} · {f}"),
                    None => lane,
                });
            }
            Hover {
                at,
                title,
                lines,
                item: Some((h.track, i.scope_id, i.start_ns)),
            }
        });
        if hover != self.hover {
            self.hover = hover;
            cx.notify();
        }
    }

    /// The frame of the chosen stream at a point on the frame row. Bars
    /// alternate between the row's two tracks, so the point's track decides
    /// between frames covering one moment.
    fn frame_at_x(&self, x: f32, y: f32, width: f32) -> Option<usize> {
        let plot = (width - timeline::GUTTER).max(1.0);
        let t = self.time.start + f64::from((x - timeline::GUTTER) / plot) * self.time.len();
        let t = t.max(0.0) as u64;
        let stream = self.recording.streams.get(self.stream)?;
        let track = timeline::frame_track(y);
        stream
            .frames_covering(t)
            .find(|i| i % 2 == track)
            .or_else(|| stream.frames_covering(t).next())
    }

    /// Where a frame begins and ends, to the microsecond.
    fn frame_hover(&self, at: Point<Pixels>, x: f32, width: f32) -> Option<Hover> {
        let (_, y, _) = self.canvas_point(at);
        let i = self.frame_at_x(x, y, width)?;
        let frames = &self.recording.streams.get(self.stream)?.frames;
        let frame = frames[i];
        let origin = self.recording.totals.t_min;
        let stamp = |t: u64| format!("{:.3} ms", t.saturating_sub(origin) as f64 / 1.0e6);
        let mut lines = time::frame_times(&frame)
            .into_iter()
            .map(|(label, value)| format!("{label} {value}"))
            .collect::<Vec<_>>();
        lines.push(format!("Begins at {}", stamp(frame.bounds_start_ns())));
        lines.push(format!("Ends at {}", stamp(frame.bounds_end_ns())));
        if let Some(next) = frames.get(i + 1) {
            lines.push(format!(
                "Next frame begins {} after this one began",
                time::ms(next.start_ns.saturating_sub(frame.start_ns))
            ));
        }
        Some(Hover {
            at,
            title: format!(
                "{} frame {i}",
                layout::stream_title(&self.recording, self.stream)
            ),
            lines,
            item: None,
        })
    }

    fn timeline_up(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let moved = match self.drag.take() {
            Some(Drag::Pan { moved, .. }) => moved,
            other => {
                self.drag = other;
                return;
            }
        };
        if moved {
            // What the rest of the window says about the view.
            cx.notify();
            return;
        }
        let (x, y, width) = self.canvas_point(at);
        if x > timeline::GUTTER && timeline::on_frame_row(y) {
            if let Some(i) = self.frame_at_x(x, y, width) {
                self.select_frames(i, i, cx);
            }
            return;
        }
        if x < timeline::GUTTER {
            if let Some(key) = timeline::fold_at(&self.layout, y, self.scroll_y) {
                self.folded.click(key, &self.recording);
                self.layout = Rc::new(layout::build(
                    &self.recording,
                    &self.folded,
                    &self.gpu_notes,
                ));
                self.scroll_y = self.scroll_y.min(self.max_scroll());
                cx.notify();
            }
            return;
        }
        let hit = self.painted.borrow().hit(x, y);
        match hit {
            // A merged run: zoom into it, there is no one span to pick.
            Some(h) if h.item.count > 1 => {
                let pad = (h.item.end_ns - h.item.start_ns) / 4 + 1_000;
                self.time =
                    TimeWindow::new(h.item.start_ns.saturating_sub(pad), h.item.end_ns + pad);
                cx.notify();
            }
            Some(h) => self.select_span(SpanRef::of_item(h.track, &h.item), cx),
            None => {
                if self.selected.is_some() {
                    self.selected = None;
                    if self.side_tab == SideTab::Span {
                        self.side_tab = SideTab::Frame;
                    }
                    self.table.invalidate();
                    self.refresh_queries(cx);
                    cx.notify();
                }
            }
        }
    }

    fn timeline_wheel(
        &mut self,
        event: &ScrollWheelEvent,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let (x, _, width) = self.canvas_point(event.position);
        let delta = event.delta.pixel_delta(window.line_height());
        let (dx, dy) = (delta.x.as_f32(), delta.y.as_f32());
        if event.modifiers.shift || x < timeline::GUTTER {
            let by = if dy != 0.0 { dy } else { dx };
            self.scroll_y = (self.scroll_y - by).clamp(0.0, self.max_scroll());
        } else if dx.abs() > dy.abs() {
            let ns = -f64::from(dx / (width - timeline::GUTTER).max(1.0)) * self.time.len();
            self.time = self
                .time
                .pan_by(ns)
                .clamp(self.recording.totals.t_min, self.recording.totals.t_max);
        } else {
            let at = f64::from((x - timeline::GUTTER) / (width - timeline::GUTTER).max(1.0));
            let factor = (f64::from(-dy) * 0.0025).exp();
            self.time = self
                .time
                .zoom(factor, at.clamp(0.0, 1.0), self.session_length())
                .clamp(self.recording.totals.t_min, self.recording.totals.t_max);
        }
        if self.hover.take().is_some() {
            cx.notify();
        }
        self.redraw_graph(window, cx);
        self.settle_later(cx);
    }

    /// The frame (or the worst frame under a pixel) at a window position over
    /// the strip.
    fn strip_frame(&self, at: Point<Pixels>) -> Option<usize> {
        let b = self.strip_bounds.get();
        let x = (at.x - b.origin.x).as_f32() - timeline::GUTTER;
        let plot = b.size.width.as_f32() - timeline::GUTTER;
        let frames = self.stream_frames();
        if frames == 0 {
            return None;
        }
        let (a, end) = self.strip.frames_at(x.clamp(0.0, plot - 1.0), plot, frames);
        self.pyramids.get(self.stream)?.arg_max(a, end)
    }

    fn strip_move(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let over_plot = (at.x - self.strip_bounds.get().origin.x).as_f32() > timeline::GUTTER;
        let Some(i) = self.strip_frame(at) else {
            return;
        };
        if let Some(Drag::Strip { anchor }) = self.drag {
            self.select_frames(anchor.min(i), anchor.max(i), cx);
        }
        let hover = over_plot.then(|| {
            let frame = self.recording.streams[self.stream].frames[i];
            let severity = time::severity(frame.cost_ns(), self.budget_ms());
            let mut lines = vec![format!(
                "{} {}",
                time::ms(frame.cost_ns()),
                match severity {
                    time::Severity::Within => "✓ within budget",
                    time::Severity::Over => "▲ over budget",
                    time::Severity::FarOver => "× over 2× budget",
                }
            )];
            let memory = queries::memory_at(&self.recording, self.stream, i, i);
            if let Some(m) = memory.first() {
                let mut parts = Vec::new();
                if let Some(v) = m.video {
                    parts.push(format!("Video {}", time::bytes(v)));
                }
                if let Some(v) = m.process {
                    parts.push(format!("Process {}", time::bytes(v)));
                }
                if !parts.is_empty() {
                    lines.push(parts.join(" · "));
                }
            }
            Hover {
                at,
                title: format!("Frame {i}"),
                lines,
                item: None,
            }
        });
        if hover != self.hover {
            self.hover = hover;
            cx.notify();
        }
    }

    fn drag_move(&mut self, at: Point<Pixels>, window: &mut gpui::Window, cx: &mut Context<Self>) {
        match self.drag {
            Some(Drag::Side) => {
                let width = window.viewport_size().width - at.x;
                self.docks.side_width = (width.as_f32() - 3.0).clamp(270.0, 640.0);
                cx.notify();
            }
            Some(Drag::Bottom) => {
                let height = window.viewport_size().height - at.y;
                let room = (window.viewport_size().height.as_f32() - 340.0).max(120.0);
                self.docks.bottom_height = (height.as_f32() - 26.0).clamp(80.0, room);
                cx.notify();
            }
            _ => {}
        }
    }

    fn drag_end(&mut self, cx: &mut Context<Self>) {
        if matches!(self.drag, Some(Drag::Side | Drag::Bottom)) {
            self.save_docks(cx);
        }
        self.drag = None;
    }

    fn key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.control || event.keystroke.modifiers.alt {
            return;
        }
        match event.keystroke.key.as_str() {
            "left" => self.step_frame(-1, cx),
            "right" => self.step_frame(1, cx),
            "f" => {
                self.fit();
                cx.notify();
            }
            "a" => {
                self.fit_all();
                cx.notify();
            }
            "escape" => self.clear_selection(cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    // ---- elements -----------------------------------------------------------

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::new(cx.theme());
        let (border, muted) = (p.border, p.muted);
        let this = cx.entity();
        let label = |s: &str| {
            div()
                .text_size(px(style::TEXT))
                .text_color(muted)
                .child(s.to_owned())
                .into_any_element()
        };
        let separator = move || {
            div()
                .w(px(1.0))
                .h(px(18.0))
                .mx_1()
                .bg(border)
                .flex_shrink_0()
        };
        let button = |id: &'static str, text: &'static str, cx: &App| {
            style::control(id, false, &p, cx).child(style::caption(text))
        };

        let streams: Vec<String> = (0..self.recording.streams.len())
            .map(|i| layout::stream_title(&self.recording, i))
            .collect();
        let stream_name = layout::stream_title(&self.recording, self.stream);
        let current = self.stream;
        let entity = this.clone();
        let stream_menu = style::control("profiler-stream", false, &p, cx)
            .child(style::choice(stream_name.into(), 130.0))
            .dropdown_menu_with_anchor(Corner::TopLeft, move |menu, _, _| {
                streams.iter().enumerate().fold(menu, |menu, (i, name)| {
                    let entity = entity.clone();
                    menu.item(
                        PopupMenuItem::new(name.clone())
                            .checked(i == current)
                            .on_click(move |_, _, cx| {
                                entity.update(cx, |this, cx| this.set_stream(i, cx));
                            }),
                    )
                })
            });
        let budget = self.budget;
        let entity = this.clone();
        let budget_menu = style::control("profiler-budget", false, &p, cx)
            .child(style::choice(
                format!("{} · {:.1} ms", BUDGETS[budget].label, BUDGETS[budget].ms).into(),
                104.0,
            ))
            .dropdown_menu_with_anchor(Corner::TopLeft, move |menu, _, _| {
                BUDGETS.iter().enumerate().fold(menu, |menu, (i, b)| {
                    let entity = entity.clone();
                    menu.item(
                        PopupMenuItem::new(format!("{} · {:.1} ms", b.label, b.ms))
                            .checked(i == budget)
                            .on_click(move |_, _, cx| {
                                entity.update(cx, |this, cx| {
                                    this.budget = i;
                                    this.table.invalidate();
                                    this.refresh_queries(cx);
                                    cx.notify();
                                });
                            }),
                    )
                })
            });
        let export_entity = this.clone();
        let export = style::control("profiler-export", false, &p, cx)
            .child(style::choice("Export".into(), 0.0))
            .dropdown_menu_with_anchor(Corner::TopRight, move |menu, _, _| {
                [
                    ("Function statistics (CSV)", SessionEvent::ExportCsv),
                    ("Chrome trace (JSON)", SessionEvent::ExportChromeTrace),
                ]
                .into_iter()
                .fold(menu, |menu, (text, event)| {
                    let entity = export_entity.clone();
                    menu.item(PopupMenuItem::new(text).on_click(move |_, _, cx| {
                        entity.update(cx, |_, cx| cx.emit(event));
                    }))
                })
            });

        h_flex()
            .w_full()
            .flex_shrink_0()
            .gap_1p5()
            .px_3()
            .h(px(39.0))
            .items_center()
            .border_b_1()
            .border_color(border)
            .overflow_hidden()
            .whitespace_nowrap()
            .child(
                button("profiler-new", "Record", cx)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(SessionEvent::NewRecording))),
            )
            .child(
                button("profiler-open", "Open", cx)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(SessionEvent::Open))),
            )
            .child(export)
            .child(separator())
            .child(label("Frames of"))
            .child(stream_menu)
            .child(label("budget"))
            .child(budget_menu)
            .child(separator())
            .child(
                style::control("profiler-prev", false, &p, cx)
                    .tooltip("Previous frame (←)")
                    .child(style::triangle(false, p.foreground))
                    .on_click(cx.listener(|v, _, _, cx| v.step_frame(-1, cx))),
            )
            .child(
                style::control("profiler-next", false, &p, cx)
                    .tooltip("Next frame (→)")
                    .child(style::triangle(true, p.foreground))
                    .on_click(cx.listener(|v, _, _, cx| v.step_frame(1, cx))),
            )
            .child(
                button("profiler-spike", "Next spike", cx)
                    .on_click(cx.listener(|v, _, _, cx| v.next_spike(cx))),
            )
            .child(
                button("profiler-fit", "Fit", cx).on_click(cx.listener(|v, _, _, cx| {
                    v.fit();
                    cx.notify();
                })),
            )
            .child(separator())
            .child(
                style::control("profiler-sync", self.docks.sync_arrows, &p, cx)
                    .child(style::caption("Sync arrows"))
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.docks.sync_arrows = !v.docks.sync_arrows;
                        v.save_docks(cx);
                        v.refresh_queries(cx);
                        cx.notify();
                    })),
            )
            .child(div().flex_1())
            .child(
                style::control("profiler-analysis", self.docks.bottom_open, &p, cx)
                    .child(style::caption("Analysis"))
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.docks.bottom_open = !v.docks.bottom_open;
                        v.save_docks(cx);
                        v.refresh_queries(cx);
                        cx.notify();
                    })),
            )
            .child(
                style::control("profiler-details", self.docks.side_open, &p, cx)
                    .child(style::caption("Details"))
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.docks.side_open = !v.docks.side_open;
                        v.save_docks(cx);
                        v.refresh_queries(cx);
                        cx.notify();
                    })),
            )
    }

    fn strip_element(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let scene = strip::StripScene {
            recording: Arc::clone(&self.recording),
            pyramid: self.pyramids.get(self.stream).cloned().unwrap_or_default(),
            stream: self.stream,
            view: self.strip,
            stream_title: layout::stream_title(&self.recording, self.stream),
            budget_ms: self.budget_ms(),
            selected: self.selected_frames,
            palette: Palette::new(cx.theme()),
        };
        let bounds = Rc::clone(&self.strip_bounds);
        div()
            .id("profiler-strip")
            .w_full()
            .h(px(strip::HEIGHT))
            .flex_shrink_0()
            .cursor_crosshair()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, e: &MouseDownEvent, window, cx| {
                    window.focus(&v.focus, cx);
                    let x = (e.position.x - v.strip_bounds.get().origin.x).as_f32();
                    if x < timeline::GUTTER {
                        return;
                    }
                    if let Some(i) = v.strip_frame(e.position) {
                        v.drag = Some(Drag::Strip { anchor: i });
                        v.select_frames(i, i, cx);
                    }
                }),
            )
            .on_mouse_move(cx.listener(|v, e: &MouseMoveEvent, _, cx| v.strip_move(e.position, cx)))
            .on_hover(cx.listener(|v, over: &bool, _, cx| {
                if !over && v.hover.as_ref().is_some_and(|h| h.item.is_none()) {
                    v.hover = None;
                    cx.notify();
                }
            }))
            .on_scroll_wheel(cx.listener(|v, e: &ScrollWheelEvent, window, cx| {
                let frames = v.stream_frames();
                let b = v.strip_bounds.get();
                let plot = (b.size.width.as_f32() - timeline::GUTTER).max(1.0);
                let x = (e.position.x - b.origin.x).as_f32() - timeline::GUTTER;
                let delta = e.delta.pixel_delta(window.line_height());
                if e.modifiers.shift || delta.x.as_f32().abs() > delta.y.as_f32().abs() {
                    let by = if delta.x.as_f32() != 0.0 {
                        delta.x
                    } else {
                        delta.y
                    };
                    let frames_per_px = v.strip.count as f32 / plot;
                    v.strip = v.strip.pan((-by.as_f32() * frames_per_px) as isize, frames);
                } else {
                    let factor = (f64::from(-delta.y.as_f32()) * 0.004).exp();
                    v.strip = v
                        .strip
                        .zoom(factor, f64::from((x / plot).clamp(0.0, 1.0)), frames);
                }
                cx.notify();
            }))
            .child(
                canvas(
                    move |_, _, _| {},
                    move |b, _, window, cx| {
                        bounds.set(b);
                        strip::paint(&scene, b, window, cx);
                    },
                )
                .size_full(),
            )
    }

    fn timeline_scene(&self, cx: &App) -> timeline::Scene {
        let (edges, related) = self.arrows();
        timeline::Scene {
            recording: Arc::clone(&self.recording),
            layout: Rc::clone(&self.layout),
            window: self.time,
            scroll_y: self.scroll_y,
            palette: Palette::new(cx.theme()),
            stream: self.stream,
            selected_frames: self.selected_frames,
            selection: Some(self.selection_windows()),
            selected: self.selected,
            hover: self.hover.as_ref().and_then(|h| h.item),
            edges,
            related,
            frame_work: self.frame_work(),
            filter: self.filter.clone(),
            memory_marks: Arc::clone(&self.memory_marks),
        }
    }

    fn timeline_element(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let surface = self.graph.borrow_mut().surface(window);
        let scene = self.timeline_scene(cx);
        let painted = Rc::clone(&self.painted);
        let graph = Rc::clone(&self.graph);
        let view = cx.entity();
        let pointer = if matches!(self.drag, Some(Drag::Pan { moved: true, .. })) {
            CursorStyle::ClosedHand
        } else {
            CursorStyle::Arrow
        };
        div()
            .id("profiler-timeline")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .cursor(pointer)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, e: &MouseDownEvent, window, cx| {
                    window.focus(&v.focus, cx);
                    let (x, y, _) = v.canvas_point(e.position);
                    if e.click_count == 2 && x > timeline::GUTTER {
                        // Zoom to the span under a double click.
                        if let Some(h) = v.painted.borrow().hit(x, y) {
                            let pad = (h.item.end_ns - h.item.start_ns) / 6 + 1_000;
                            v.time = TimeWindow::new(
                                h.item.start_ns.saturating_sub(pad),
                                h.item.end_ns + pad,
                            );
                            cx.notify();
                            return;
                        }
                    }
                    v.drag = Some(Drag::Pan {
                        x,
                        y,
                        window: v.time,
                        scroll: v.scroll_y,
                        moved: false,
                    });
                }),
            )
            .on_mouse_move(cx.listener(|v, e: &MouseMoveEvent, window, cx| {
                if !matches!(v.drag, Some(Drag::Strip { .. } | Drag::Side | Drag::Bottom)) {
                    v.timeline_move(e.position, window, cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|v, e: &MouseUpEvent, _, cx| v.timeline_up(e.position, cx)),
            )
            .on_hover(cx.listener(|v, over: &bool, _, cx| {
                if !over && v.hover.is_some() {
                    v.hover = None;
                    cx.notify();
                }
            }))
            .on_scroll_wheel(
                cx.listener(|v, e: &ScrollWheelEvent, window, cx| v.timeline_wheel(e, window, cx)),
            )
            .relative()
            .children(surface.map(|surface| gpui::wgpu_surface(surface).absolute().size_full()))
            .child(
                canvas(
                    move |_, _, _| {},
                    move |bounds, _, window, cx| {
                        let mut graph = graph.borrow_mut();
                        graph.prepare(bounds, window);
                        let (result, missing, complete) = graph.draw(&scene, window);
                        *painted.borrow_mut() = result;
                        if !complete {
                            // The surface is being resized: draw again when
                            // it has its size.
                            window.request_animation_frame();
                        }
                        if !missing.is_empty() {
                            let view = view.clone();
                            // Not while painting: the load notifies the view.
                            window.defer(cx, move |_, cx| {
                                view.update(cx, |v, cx| v.request(missing, cx));
                            });
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
    }

    fn status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (danger, warning) = (theme.red, theme.yellow);
        let (a, b) = self.selected_frames;
        let frames = self.stream_frames();
        let selection = if frames == 0 {
            "No frames".to_owned()
        } else if a == b {
            let frame = self.recording.streams[self.stream].frames[a];
            let times = time::frame_times(&frame)
                .into_iter()
                .map(|(label, value)| format!("{label} {value}"))
                .collect::<Vec<_>>()
                .join(" · ");
            format!("Frame {a} of {} · {times}", frames - 1)
        } else {
            let (t0, t1) = self.selection_windows().bounds();
            format!("Frames {a}–{b} · {}", time::ms(t1 - t0))
        };
        let totals = &self.recording.totals;
        let p = Palette::new(theme);
        h_flex()
            .w_full()
            .h(px(24.0))
            .flex_shrink_0()
            .px_3()
            .gap_4()
            .items_center()
            .border_t_1()
            .border_color(theme.border)
            .text_size(px(style::SMALL))
            .text_color(p.muted)
            .overflow_hidden()
            .whitespace_nowrap()
            .child(selection)
            .child(format!("View {}", time::ms(self.time.len() as u64)))
            .when(totals.lost > 0, |bar| {
                bar.child(
                    div()
                        .text_color(danger)
                        .child(format!("⚠ {} records lost while recording", tables::count(totals.lost))),
                )
            })
            .when(self.recording.recovered, |bar| {
                bar.child(div().text_color(warning).child(
                    "⚠ Recording was not finished: only what had reached the disk is shown",
                ))
            })
            .when(self.loader.is_some(), |bar| bar.child("Loading…"))
            .child(div().flex_1())
            .child("Strip: click a frame, drag a range · Timeline: wheel zoom, drag pan, click a lane name to fold · ← → F A Esc")
    }

    fn tooltip(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let hover = self.hover.clone()?;
        if matches!(self.drag, Some(Drag::Pan { moved: true, .. })) {
            return None;
        }
        let p = Palette::new(cx.theme());
        Some(deferred(
            anchored()
                .position(hover.at + point(px(14.0), px(14.0)))
                .snap_to_window_with_margin(px(8.0))
                .child(
                    v_flex()
                        .max_w(px(340.0))
                        .px(px(9.0))
                        .py(px(6.0))
                        .rounded(px(style::RADIUS))
                        .bg(p.tooltip)
                        .border_1()
                        .border_color(p.strong_border)
                        .shadow_lg()
                        .text_size(px(style::TEXT))
                        .line_height(px(16.0))
                        .text_color(p.foreground)
                        .child(div().font_weight(FontWeight::BOLD).child(hover.title))
                        .children(hover.lines.into_iter().enumerate().map(|(i, l)| {
                            // The first line reads as the value; the rest are quiet.
                            div()
                                .text_color(if i == 0 { p.foreground } else { p.muted })
                                .child(l)
                        })),
                ),
        ))
    }
}

impl Render for SessionView {
    fn render(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (background, border, active) =
            (theme.background, theme.border, theme.list_active_border);
        let toolbar = self.toolbar(cx).into_any_element();
        let strip = self.strip_element(cx).into_any_element();
        let timeline = self.timeline_element(window, cx).into_any_element();
        let bottom = self
            .docks
            .bottom_open
            .then(|| self.bottom_panel(cx).into_any_element());
        let side = self
            .docks
            .side_open
            .then(|| self.side_panel(cx).into_any_element());
        let status = self.status_bar(cx).into_any_element();
        let tooltip = self.tooltip(cx);
        let (side_width, bottom_height) = (self.docks.side_width, self.docks.bottom_height);

        v_flex()
            .id("profiler-session")
            .track_focus(&self.focus)
            .size_full()
            .bg(background)
            .on_key_down(cx.listener(|v, e: &KeyDownEvent, window, cx| {
                // Typing in the filter box is not a shortcut.
                if v.focus.is_focused(window) {
                    v.key(e, cx);
                }
            }))
            .on_mouse_move(
                cx.listener(|v, e: &MouseMoveEvent, window, cx| {
                    v.drag_move(e.position, window, cx)
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|v, _: &MouseUpEvent, _, cx| v.drag_end(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|v, _: &MouseUpEvent, _, cx| v.drag_end(cx)),
            )
            .child(toolbar)
            .child(strip)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .child(v_flex().flex_1().min_w_0().child(timeline).when_some(
                        bottom,
                        |column, bottom| {
                            column
                                .child(
                                    div()
                                        .id("profiler-hsplit")
                                        .h(px(5.0))
                                        .flex_shrink_0()
                                        .border_t_1()
                                        .border_color(border)
                                        .cursor_row_resize()
                                        .hover(move |s| s.bg(active))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|v, _: &MouseDownEvent, _, _| {
                                                v.drag = Some(Drag::Bottom);
                                            }),
                                        ),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .h(px(bottom_height))
                                        .flex_shrink_0()
                                        .child(bottom),
                                )
                        },
                    ))
                    .when_some(side, |row, side| {
                        row.child(
                            div()
                                .id("profiler-vsplit")
                                .w(px(5.0))
                                .flex_shrink_0()
                                .border_l_1()
                                .border_color(border)
                                .cursor_col_resize()
                                .hover(move |s| s.bg(active))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|v, _: &MouseDownEvent, _, _| {
                                        v.drag = Some(Drag::Side)
                                    }),
                                ),
                        )
                        .child(
                            div()
                                .w(px(side_width))
                                .flex_shrink_0()
                                .min_h_0()
                                .child(side),
                        )
                    }),
            )
            .child(status)
            .when_some(tooltip, |view, tooltip| view.child(tooltip))
    }
}
