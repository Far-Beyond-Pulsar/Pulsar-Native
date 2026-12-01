//! What the details panel and the analysis tabs show. Every function here
//! reads the recording and may take a while: the view runs them on the
//! background executor, one at a time per panel, cancelling the previous one.

use std::collections::HashMap;
use std::io;
use std::sync::Arc;

use profiling_store::{AllocKind, Found, Item, LaneAgg, Progress, Recording, Row, StrId};

/// Ranges longer than this are described from per-chunk totals instead of by
/// reading every span (the longest self time, call tree and sync edges need
/// the spans).
pub const SPAN_SCAN_LIMIT_NS: u64 = 12_000_000_000;
/// Sync edges are found for ranges up to this long.
pub const SYNC_LIMIT_NS: u64 = 2_000_000_000;
/// Spans read for sync edges and the call tree at most.
const MAX_SPANS: usize = 120_000;
pub const MAX_TREE_ROWS: usize = 20_000;
/// A wait that ends this soon after another thread's span does was probably
/// released by it.
const INFER_WITHIN_NS: u64 = 400_000;
/// Waits shorter than this are not worth an arrow.
const INFER_MIN_WAIT_NS: u64 = 200_000;

/// One span, enough to name it and find it again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpanRef {
    pub track: u32,
    pub start_ns: u64,
    pub duration_ns: u64,
    pub self_ns: u64,
    pub scope_id: u64,
    pub name: StrId,
}

impl SpanRef {
    pub fn of_row(track: u32, r: &Row) -> Self {
        Self {
            track,
            start_ns: r.start_ns,
            duration_ns: r.duration_ns,
            self_ns: r.self_ns,
            scope_id: r.scope_id,
            name: r.name,
        }
    }

    pub fn of_found(f: &Found) -> Self {
        Self::of_row(f.track, &f.row())
    }

    /// A drawn item standing for one span.
    pub fn of_item(track: u32, i: &Item) -> Self {
        Self {
            track,
            start_ns: i.start_ns,
            duration_ns: i.end_ns - i.start_ns,
            self_ns: 0,
            scope_id: i.scope_id,
            name: i.name,
        }
    }

    pub fn end_ns(&self) -> u64 {
        self.start_ns.saturating_add(self.duration_ns)
    }
}

pub use super::interpret::is_wait;

pub fn is_script(recording: &Recording, name: StrId) -> bool {
    recording.string(name).starts_with("script:")
}

/// How a link was established.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkSource {
    /// The producer recorded it.
    Recorded,
    /// One scope names the other, on another thread, as its parent: recorded
    /// when the work was handed over.
    Parent,
    /// Guessed from timing: the wait ended just as the other span did.
    Inferred,
}

impl LinkSource {
    pub fn is_inferred(self) -> bool {
        self == Self::Inferred
    }

    pub fn describe(self) -> &'static str {
        match self {
            Self::Recorded => "recorded link",
            Self::Parent => "recorded parent",
            Self::Inferred => "inferred from timing",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncEdge {
    pub from: SpanRef,
    pub to: SpanRef,
    pub label: Arc<str>,
    pub source: LinkSource,
}

impl SyncEdge {
    /// How long after the source ended the target started (0 when it
    /// overlaps).
    pub fn gap_ns(&self) -> u64 {
        self.to.start_ns.saturating_sub(self.from.end_ns())
    }
}

/// Every span starting in `[t0, t1]`, `None` when there are too many to hold.
fn spans_in(
    recording: &Recording,
    t0: u64,
    t1: u64,
    progress: &Progress,
) -> io::Result<Option<Vec<SpanRef>>> {
    let mut out = Vec::new();
    for track in 0..recording.tracks.len() as u32 {
        if progress.cancelled() {
            return Ok(None);
        }
        let found = recording.spans_starting_in(track, t0, t1, MAX_SPANS - out.len())?;
        out.extend(found.iter().map(SpanRef::of_found));
        if out.len() >= MAX_SPANS {
            break;
        }
    }
    Ok(Some(out))
}

/// Links whose target is in `[t0, t1]`: recorded ones, cross-thread parents,
/// and inferred wake-ups. `pad` widens where sources are looked for.
pub fn sync_edges(
    recording: &Recording,
    t0: u64,
    t1: u64,
    pad: u64,
    progress: &Progress,
) -> io::Result<Vec<SyncEdge>> {
    if t1.saturating_sub(t0) > SYNC_LIMIT_NS {
        return Ok(Vec::new());
    }
    let from = t0.saturating_sub(pad);
    let Some(spans) = spans_in(recording, from, t1 + pad, progress)? else {
        return Ok(Vec::new());
    };
    let by_id: HashMap<u64, usize> = spans
        .iter()
        .enumerate()
        .map(|(i, s)| (s.scope_id, i))
        .collect();
    let lane = |s: &SpanRef| recording.tracks[s.track as usize].lane;
    let in_range = |s: &SpanRef| s.start_ns <= t1 && s.end_ns() >= t0;
    let mut out = Vec::new();
    let mut linked: std::collections::HashSet<u64> = Default::default();
    for l in recording.links_in(from, t1.saturating_add(pad))? {
        if let (Some(&a), Some(&b)) = (by_id.get(&l.from_scope), by_id.get(&l.to_scope)) {
            if in_range(&spans[b]) || in_range(&spans[a]) {
                linked.insert(l.to_scope);
                out.push(SyncEdge {
                    from: spans[a],
                    to: spans[b],
                    label: recording.shared_string(l.label),
                    source: LinkSource::Recorded,
                });
            }
        }
    }
    // Parents on another lane: the hand-over itself was recorded.
    let spawned: Arc<str> = "spawned".into();
    for track in 0..recording.tracks.len() as u32 {
        if progress.cancelled() {
            return Ok(Vec::new());
        }
        for f in recording.spans_starting_in(track, t0, t1, MAX_SPANS)? {
            let r = f.row();
            if r.parent_scope_id == 0 {
                continue;
            }
            if let Some(&p) = by_id.get(&r.parent_scope_id) {
                let child = SpanRef::of_found(&f);
                if lane(&spans[p]) != lane(&child) && !linked.contains(&child.scope_id) {
                    out.push(SyncEdge {
                        from: spans[p],
                        to: child,
                        label: spawned.clone(),
                        source: LinkSource::Parent,
                    });
                }
            }
        }
    }
    // Waits without a recorded source: the span on another lane that ended
    // closest before the wait did. A GPU pass of unknown position ends where
    // it was drawn, not where it ran, so it releases nothing here.
    let unplaced: std::collections::HashSet<u32> = (0..recording.lanes.len() as u32)
        .filter(|&l| super::layout::position_unknown(super::layout::gpu_placement(recording, l)))
        .collect();
    let mut ends: Vec<(u64, usize)> = spans
        .iter()
        .enumerate()
        .filter(|(_, s)| !is_wait(recording, s.name) && !unplaced.contains(&lane(s)))
        .map(|(i, s)| (s.end_ns(), i))
        .collect();
    ends.sort_unstable();
    let releases: Arc<str> = "releases wait".into();
    for w in spans
        .iter()
        .filter(|s| in_range(s) && s.duration_ns >= INFER_MIN_WAIT_NS && is_wait(recording, s.name))
    {
        if linked.contains(&w.scope_id) {
            continue;
        }
        let upto = ends.partition_point(|e| e.0 <= w.end_ns() + INFER_WITHIN_NS / 4);
        let best = ends[..upto]
            .iter()
            .rev()
            .take_while(|e| e.0 + INFER_WITHIN_NS >= w.end_ns())
            .map(|e| spans[e.1])
            .filter(|s| lane(s) != lane(w) && s.end_ns() > w.start_ns)
            // The outermost, longest one: the work that took the time.
            .max_by_key(|s| s.duration_ns);
        if let Some(source) = best {
            out.push(SyncEdge {
                from: source,
                to: *w,
                label: releases.clone(),
                source: LinkSource::Inferred,
            });
        }
    }
    out.sort_by_key(|e| e.to.start_ns);
    Ok(out)
}

// ---- the selected frame or range --------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LaneBusy {
    pub lane: u32,
    /// Own time of scopes that are not waits, per frame.
    pub busy_ns: u64,
    /// Own time of waiting scopes, per frame.
    pub wait_ns: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryAt {
    pub process_id: u32,
    pub video: Option<u64>,
    pub reserved: Option<u64>,
    pub process: Option<u64>,
    pub video_delta: Option<i64>,
    pub process_delta: Option<i64>,
}

#[derive(Clone, Debug, Default)]
pub struct RangeStats {
    pub frames: usize,
    pub average_ns: u64,
    pub median_ns: u64,
    pub p95_ns: u64,
    pub worst_ns: u64,
    pub over_budget: usize,
    pub lanes: Vec<LaneBusy>,
    pub memory: Vec<MemoryAt>,
    /// The longest own time: spans for short ranges, else the longest calls.
    pub longest: Vec<SpanRef>,
    /// `longest` came from per-chunk totals: it is by duration, one per name.
    pub longest_by_duration: bool,
    /// Totals per lane and name over the range (the Functions tab).
    pub totals: Vec<LaneAgg>,
}

/// Where a range of frames lies on each processor. A pipelined renderer runs a
/// frame's GPU part after its CPU part, beside the next frames' CPU parts, so
/// one window cannot hold exactly a frame's work: each lane is measured over
/// its own processor's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameWindows {
    /// From the start of the first frame to the end of the last one's CPU part.
    pub cpu: (u64, u64),
    /// The frames' GPU parts: empty when the stream reports GPU parts but
    /// these frames have none, and the CPU window when it reports none at all
    /// (nothing then says which GPU work is whose).
    pub gpu: (u64, u64),
}

impl FrameWindows {
    /// One window for both processors.
    pub fn only(window: (u64, u64)) -> Self {
        Self {
            cpu: window,
            gpu: window,
        }
    }

    pub fn of_lane(&self, recording: &Recording, lane: u32) -> (u64, u64) {
        if is_gpu_lane(recording, lane) {
            self.gpu
        } else {
            self.cpu
        }
    }

    /// Everything the frames cover, first work to last.
    pub fn bounds(&self) -> (u64, u64) {
        if self.gpu.1 <= self.gpu.0 {
            self.cpu
        } else {
            (self.cpu.0.min(self.gpu.0), self.cpu.1.max(self.gpu.1))
        }
    }
}

fn is_gpu_lane(recording: &Recording, lane: u32) -> bool {
    let track = recording.lanes[lane as usize].track_name;
    super::layout::is_gpu_track(recording.string(track))
}

pub fn frame_windows(
    recording: &Recording,
    stream: usize,
    a: usize,
    b: usize,
) -> Option<FrameWindows> {
    let cpu = frame_range(recording, stream, a, b)?;
    let stream = recording.streams.get(stream)?;
    if !stream.has_gpu {
        return Some(FrameWindows::only(cpu));
    }
    let gpu = stream.frames[a..=b]
        .iter()
        .filter_map(|f| f.gpu())
        .reduce(|x, y| (x.0.min(y.0), x.1.max(y.1)))
        .unwrap_or((0, 0));
    Some(FrameWindows { cpu, gpu })
}

/// The CPU time from the start of frame `a` to the end of frame `b`, exactly
/// as the producer marked them. What happens between two frames belongs to
/// neither: nothing here stretches a frame to reach the next one.
pub fn frame_range(recording: &Recording, stream: usize, a: usize, b: usize) -> Option<(u64, u64)> {
    let frames = &recording.streams.get(stream)?.frames;
    let first = frames.get(a)?;
    let last = frames.get(b)?;
    Some((first.start_ns, last.end_ns().max(first.start_ns + 1)))
}

/// The memory totals at the end of the frame `b`, against the frame before
/// `a` (or the previous one for a single frame).
pub fn memory_at(recording: &Recording, stream: usize, a: usize, b: usize) -> Vec<MemoryAt> {
    let Some(frames) = recording.streams.get(stream).map(|s| &s.frames) else {
        return Vec::new();
    };
    let Some(last) = frames.get(b) else {
        return Vec::new();
    };
    let base = if a == b { a.saturating_sub(1) } else { a };
    let base_end = frames.get(base).map_or(0, |f| f.end_ns());
    recording
        .memory
        .iter()
        .filter_map(|series| {
            let now = series.at(last.end_ns())?;
            let was = series.at(base_end);
            let delta = |a: Option<u64>, b: Option<u64>| Some(a? as i64 - b? as i64);
            Some(MemoryAt {
                process_id: series.process_id,
                video: now.video_allocated,
                reserved: now.video_reserved,
                process: now.process_private,
                video_delta: delta(now.video_allocated, was.and_then(|w| w.video_allocated)),
                process_delta: delta(now.process_private, was.and_then(|w| w.process_private)),
            })
        })
        .collect()
}

pub fn range_stats(
    recording: &Recording,
    stream: usize,
    a: usize,
    b: usize,
    budget_ms: f64,
    progress: &Progress,
) -> io::Result<Option<RangeStats>> {
    let Some(frames) = recording.streams.get(stream).map(|s| &s.frames) else {
        return Ok(None);
    };
    let Some(windows) = frame_windows(recording, stream, a, b) else {
        return Ok(None);
    };
    let (t0, t1) = windows.cpu;
    // Each processor's lanes over its own window.
    let parts = [(false, windows.cpu), (true, windows.gpu)]
        .into_iter()
        .filter(|(_, (from, to))| to > from);
    let mut durations: Vec<u64> = frames[a..=b].iter().map(|f| f.cost_ns()).collect();
    durations.sort_unstable();
    let n = durations.len();
    let budget_ns = (budget_ms * 1.02 * 1.0e6) as u64;
    let mut totals = Vec::new();
    for (gpu, (from, to)) in parts.clone() {
        let Some(part) = recording.aggregate(from, to, progress, |lane| {
            is_gpu_lane(recording, lane) == gpu
        })?
        else {
            return Ok(None);
        };
        totals.extend(part);
    }
    let mut lanes: HashMap<u32, LaneBusy> = HashMap::new();
    for t in &totals {
        let l = lanes.entry(t.lane).or_insert(LaneBusy {
            lane: t.lane,
            ..Default::default()
        });
        if is_wait(recording, t.agg.name) {
            l.wait_ns += t.agg.self_ns / n as u64;
        } else {
            l.busy_ns += t.agg.self_ns / n as u64;
        }
    }
    let mut lanes: Vec<LaneBusy> = lanes.into_values().collect();
    lanes.sort_by_key(|l| std::cmp::Reverse((l.busy_ns, l.lane)));

    const TOP: usize = 5;
    let by_duration = t1 - t0 > SPAN_SCAN_LIMIT_NS;
    let longest = if by_duration {
        let mut rows: Vec<&LaneAgg> = totals
            .iter()
            .filter(|t| !is_wait(recording, t.agg.name))
            .collect();
        rows.sort_by_key(|t| std::cmp::Reverse(t.agg.max_ns));
        rows.truncate(TOP);
        rows.iter()
            .map(|t| {
                let track = recording.track(t.lane, 0).unwrap_or(0);
                SpanRef {
                    track,
                    start_ns: t.agg.max_start_ns,
                    duration_ns: t.agg.max_ns,
                    self_ns: t.agg.max_ns,
                    scope_id: t.agg.max_scope_id,
                    name: t.agg.name,
                }
            })
            .collect()
    } else {
        let mut top: Vec<SpanRef> = Vec::new();
        let waits: std::collections::HashSet<StrId> = totals
            .iter()
            .map(|t| t.agg.name)
            .filter(|&name| is_wait(recording, name))
            .collect();
        for (gpu, (from, to)) in parts {
            let done = recording.for_each_span(
                from,
                to,
                progress,
                |lane| is_gpu_lane(recording, lane) == gpu,
                |track, _, r| {
                    if top.len() == TOP && r.self_ns <= top[TOP - 1].self_ns {
                        return;
                    }
                    if waits.contains(&r.name) {
                        return;
                    }
                    let at = top.partition_point(|s| s.self_ns >= r.self_ns);
                    top.insert(at, SpanRef::of_row(track, r));
                    top.truncate(TOP);
                },
            )?;
            if !done {
                return Ok(None);
            }
        }
        top
    };
    Ok(Some(RangeStats {
        frames: n,
        average_ns: durations.iter().sum::<u64>() / n as u64,
        median_ns: durations[n / 2],
        p95_ns: durations[(n - 1) * 95 / 100],
        worst_ns: durations[n - 1],
        over_budget: durations.iter().filter(|&&d| d > budget_ns).count(),
        lanes,
        memory: memory_at(recording, stream, a, b),
        longest,
        longest_by_duration: by_duration,
        totals,
    }))
}

// ---- one span -----------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct History {
    pub calls: u64,
    /// From a histogram: right to within a quarter octave.
    pub median_ns: u64,
    pub p95_ns: u64,
    pub worst_ns: u64,
}

#[derive(Clone, Debug)]
pub struct SpanDetails {
    pub span: SpanRef,
    pub location: Option<String>,
    pub metadata: Option<String>,
    pub parent_scope_id: u64,
    /// Enclosing spans on the same lane, outermost first.
    pub stack: Vec<SpanRef>,
    pub children: Vec<SpanRef>,
    /// Links into and out of this span.
    pub edges: Vec<SyncEdge>,
    pub history: History,
}

pub fn span_details(
    recording: &Recording,
    span: SpanRef,
    progress: &Progress,
) -> io::Result<Option<SpanDetails>> {
    let track = recording.tracks[span.track as usize];
    let found = recording.span_by_id(span.track, span.scope_id, span.start_ns, span.end_ns())?;
    let Some(found) = found else {
        return Ok(None);
    };
    let row = found.row();
    let span = SpanRef::of_found(&found);
    let stack = recording
        .ancestors(track.lane, track.depth, span.start_ns)?
        .iter()
        .map(SpanRef::of_found)
        .collect();
    let children = match recording.track(track.lane, track.depth + 1) {
        Some(below) => recording
            .spans_starting_in(below, span.start_ns, span.end_ns(), 200)?
            .iter()
            .map(SpanRef::of_found)
            .collect(),
        None => Vec::new(),
    };
    let pad = 50_000_000;
    let edges = if span.duration_ns <= SYNC_LIMIT_NS {
        sync_edges(recording, span.start_ns, span.end_ns(), pad, progress)?
            .into_iter()
            .filter(|e| e.from.scope_id == span.scope_id || e.to.scope_id == span.scope_id)
            .collect()
    } else {
        Vec::new()
    };
    if progress.cancelled() {
        return Ok(None);
    }
    let history = recording
        .histograms
        .get(&(track.lane, span.name))
        .map(|h| History {
            calls: h.count(),
            median_ns: h.quantile(0.5),
            p95_ns: h.quantile(0.95),
            worst_ns: h.quantile(1.0),
        })
        .unwrap_or_default();
    Ok(Some(SpanDetails {
        span,
        location: Some(recording.string(row.location))
            .filter(|l| !l.is_empty())
            .map(str::to_owned),
        metadata: found.chunk.metadata_of(&row).map(str::to_owned),
        parent_scope_id: row.parent_scope_id,
        stack,
        children,
        edges,
        history,
    }))
}

// ---- the call tree --------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TreeRow {
    pub span: SpanRef,
    pub lane: u32,
    pub depth: u32,
}

/// The spans under `root` (or of the whole range), lane by lane in call
/// order. The flag says rows were cut off.
pub fn call_tree(
    recording: &Recording,
    windows: FrameWindows,
    root: Option<SpanRef>,
    progress: &Progress,
) -> io::Result<Option<(Vec<TreeRow>, bool)>> {
    let (windows, only_lane, min_depth) = match root {
        Some(r) => {
            let t = recording.tracks[r.track as usize];
            let own = FrameWindows::only((r.start_ns, r.end_ns()));
            (own, Some(t.lane), t.depth)
        }
        None => (windows, None, 0),
    };
    if windows.cpu.1.saturating_sub(windows.cpu.0) > SPAN_SCAN_LIMIT_NS {
        return Ok(Some((Vec::new(), true)));
    }
    let mut rows: Vec<TreeRow> = Vec::new();
    let mut cut = false;
    for (id, track) in recording.tracks.iter().enumerate() {
        if progress.cancelled() {
            return Ok(None);
        }
        if only_lane.is_some_and(|l| l != track.lane) || track.depth < min_depth {
            continue;
        }
        let (from, to) = windows.of_lane(recording, track.lane);
        if to <= from {
            continue;
        }
        let found = recording.spans_starting_in(id as u32, from, to, MAX_TREE_ROWS + 1)?;
        cut |= found.len() > MAX_TREE_ROWS;
        rows.extend(found.iter().map(|f| TreeRow {
            span: SpanRef::of_found(f),
            lane: track.lane,
            depth: track.depth - min_depth,
        }));
    }
    rows.sort_by_key(|r| (r.lane, r.span.start_ns, r.depth));
    if rows.len() > MAX_TREE_ROWS {
        rows.truncate(MAX_TREE_ROWS);
        cut = true;
    }
    Ok(Some((rows, cut)))
}

// ---- video memory ------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnerMemory {
    pub owner: Arc<str>,
    pub bytes: u64,
    /// Against the base frame.
    pub delta: i64,
    pub allocations: usize,
}

#[derive(Clone, Debug, Default)]
pub struct MemoryDetails {
    pub frame: usize,
    pub base_frame: usize,
    /// Largest first.
    pub owners: Vec<OwnerMemory>,
    /// The largest single allocations at the frame, for the map.
    pub largest: Vec<(Arc<str>, Arc<str>, u64)>,
    /// Where the numbers come from; `None` when the recording has no video
    /// memory detail.
    pub from_allocations: bool,
}

pub fn memory_details(
    recording: &Recording,
    stream: usize,
    a: usize,
    b: usize,
) -> io::Result<MemoryDetails> {
    let mut out = MemoryDetails {
        frame: b,
        base_frame: if a == b { a.saturating_sub(1) } else { a },
        ..Default::default()
    };
    let Some(frames) = recording.streams.get(stream).map(|s| &s.frames) else {
        return Ok(out);
    };
    let (Some(now), Some(base)) = (frames.get(b), frames.get(out.base_frame)) else {
        return Ok(out);
    };
    let mut owners: HashMap<StrId, (u64, u64, usize)> = HashMap::new();
    if recording.has_allocations() {
        out.from_allocations = true;
        let live = recording.allocations_at(now.end_ns())?;
        for a in live.values() {
            let o = owners.entry(a.owner).or_default();
            o.0 += a.size;
            o.2 += 1;
        }
        for a in recording.allocations_at(base.end_ns())?.values() {
            owners.entry(a.owner).or_default().1 += a.size;
        }
        let mut largest: Vec<_> = live.into_values().collect();
        largest.sort_by_key(|a| std::cmp::Reverse((a.size, a.id)));
        largest.truncate(200);
        out.largest = largest
            .into_iter()
            .map(|a| {
                (
                    recording.shared_string(a.owner),
                    recording.shared_string(a.label),
                    a.size,
                )
            })
            .collect();
    } else {
        // Owner totals sampled by the producer, without single allocations.
        for series in &recording.memory {
            for &(owner, bytes) in series.owners_at(now.end_ns()).unwrap_or(&[]) {
                owners.entry(owner).or_default().0 += bytes;
            }
            for &(owner, bytes) in series.owners_at(base.end_ns()).unwrap_or(&[]) {
                owners.entry(owner).or_default().1 += bytes;
            }
        }
    }
    out.owners = owners
        .into_iter()
        .map(|(owner, (bytes, was, allocations))| OwnerMemory {
            owner: match recording.shared_string(owner) {
                s if s.is_empty() => "Unscoped".into(),
                s => s,
            },
            bytes,
            delta: bytes as i64 - was as i64,
            allocations,
        })
        .collect();
    out.owners
        .sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.owner.cmp(&b.owner)));
    Ok(out)
}

#[derive(Clone, Debug)]
pub struct MemoryChange {
    pub frame: usize,
    pub owner: Arc<str>,
    pub label: Arc<str>,
    /// Positive for an allocation, negative for a free.
    pub delta: i64,
}

pub const MAX_CHANGES: usize = 20_000;

/// Allocations and frees in the range (a single frame also shows the three
/// before it). The flag says rows were cut off.
pub fn memory_changes(
    recording: &Recording,
    stream: usize,
    a: usize,
    b: usize,
) -> io::Result<(Vec<MemoryChange>, bool)> {
    let from = if a == b { a.saturating_sub(3) } else { a };
    let Some(s) = recording.streams.get(stream) else {
        return Ok((Vec::new(), false));
    };
    let Some((start, t1)) = frame_range(recording, stream, from, b) else {
        return Ok((Vec::new(), false));
    };
    // Memory is read when a frame ends, so what was allocated since the frame
    // before ended counts toward this one.
    let t0 = from
        .checked_sub(1)
        .and_then(|i| s.frames.get(i))
        .map_or(start, |f| f.end_ns() + 1);
    let mut events = recording.alloc_events_in(t0, t1)?;
    let cut = events.len() > MAX_CHANGES;
    events.truncate(MAX_CHANGES);
    let rows = events
        .iter()
        .map(|e| MemoryChange {
            frame: s
                .frames
                .partition_point(|f| f.end_ns() < e.t_ns)
                .min(s.frames.len().saturating_sub(1)),
            owner: recording.shared_string(e.owner),
            label: recording.shared_string(e.label),
            delta: if e.kind == AllocKind::Free {
                -(e.size as i64)
            } else {
                e.size as i64
            },
        })
        .collect();
    Ok((rows, cut))
}
