//! The lanes of a recording: grouped by process and domain, built from what
//! the recording holds, folded and laid out into rows.

use std::collections::HashSet;

use profiling_store::{Recording, StrId};

/// Height of one nesting row of a lane.
pub const ROW: f32 = 20.0;
const GROUP: f32 = 19.0;
const LANE_PAD: f32 = 8.0;
const VIDEO_ROW: f32 = 44.0;
const PROCESS_ROW: f32 = 34.0;
const MARK_ROW: f32 = 28.0;
/// Rows a lane shows at first, so a screen holds many lanes.
pub const COMPACT_ROWS: u32 = 3;
/// Rows a fully opened lane shows at most; deeper spans are in the call stack
/// and tree.
const MAX_DEPTH_ROWS: u32 = 24;

/// How many of a lane's nesting rows show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LaneDetail {
    #[default]
    Compact,
    All,
    Folded,
}

/// What the user folded or opened.
#[derive(Clone, Debug, Default)]
pub struct Folds {
    closed: HashSet<FoldKey>,
    lanes: std::collections::HashMap<u32, LaneDetail>,
}

impl Folds {
    pub fn detail(&self, lane: u32) -> LaneDetail {
        self.lanes.get(&lane).copied().unwrap_or_default()
    }

    pub fn is_closed(&self, key: FoldKey) -> bool {
        self.closed.contains(&key)
    }

    /// A click on a group or lane name: a group opens or closes; a lane goes
    /// from a few rows to all of them, to one, and back.
    pub fn click(&mut self, key: FoldKey, recording: &Recording) {
        match key {
            FoldKey::Lane(lane) => {
                let deep = recording.lanes[lane as usize].max_depth >= COMPACT_ROWS;
                let next = match self.detail(lane) {
                    LaneDetail::Compact if deep => LaneDetail::All,
                    LaneDetail::Compact | LaneDetail::All => LaneDetail::Folded,
                    LaneDetail::Folded => LaneDetail::Compact,
                };
                self.lanes.insert(lane, next);
            }
            key => {
                if !self.closed.remove(&key) {
                    self.closed.insert(key);
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FoldKey {
    Group(usize),
    Lane(u32),
    Memory(u32),
}

/// Where a group's lanes come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Domain {
    Cpu,
    Gpu,
    /// The input-latency chain and other logical tracks.
    Track,
    Headset,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RowKind {
    Group {
        title: String,
    },
    Lane {
        lane: u32,
        title: String,
        /// Nesting rows drawn (1 when folded).
        rows: u32,
        folded: bool,
        /// Nesting rows not shown.
        hidden: u32,
        domain: Domain,
        /// Only durations were measured: where its spans are drawn is not
        /// when they ran.
        unplaced: bool,
    },
    /// The video or process memory curve of one process.
    Counter {
        series: usize,
        video: bool,
        title: String,
    },
    /// The headset's display refreshes, from what its runtime predicted.
    Refreshes {
        process_id: u32,
    },
    /// A value a producer or runtime reported over time (a compositor time,
    /// a link latency); there is a lane only when a recording holds it.
    Value {
        process_id: u32,
        name: StrId,
        title: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct LayoutRow {
    pub kind: RowKind,
    /// Top, in pixels from the top of the scrolled content.
    pub y: f32,
    pub height: f32,
    pub fold: Option<FoldKey>,
}

#[derive(Clone, Debug, Default)]
pub struct Layout {
    pub rows: Vec<LayoutRow>,
    pub height: f32,
}

struct LaneGroup {
    title: String,
    domain: Domain,
    lanes: Vec<(u32, String)>,
}

/// A short name of a process: what the recorder or the producer called it.
pub fn process_name(recording: &Recording, pid: u32) -> String {
    match recording.processes.get(&pid) {
        Some(&name) => recording.string(name).to_owned(),
        None => format!("Process {pid}"),
    }
}

/// A frame stream's name as shown: one derived from a known frame loop says
/// so.
pub fn stream_title(recording: &Recording, stream: usize) -> String {
    match recording.streams.get(stream) {
        Some(s) if s.inferred => format!("{} (from scopes)", recording.string(s.name)),
        Some(s) => recording.string(s.name).to_owned(),
        None => "No frames".to_owned(),
    }
}

pub fn lane_title(recording: &Recording, lane: u32) -> String {
    let l = &recording.lanes[lane as usize];
    let track = recording.string(l.track_name);
    if !track.is_empty() {
        // A GPU view's lane is already named for it ("GPU · Left eye").
        return match track {
            "GPU" => "GPU queue".to_owned(),
            other => other.to_owned(),
        };
    }
    let name = recording.string(l.name);
    if !name.is_empty() {
        name.to_owned()
    } else if l.thread_id == 0 {
        "GPU queue".to_owned()
    } else {
        format!("Thread {}", l.thread_id % 100_000)
    }
}

/// A GPU queue's track: `GPU`, or `GPU · <view>` for one view's passes.
pub fn is_gpu_track(track: &str) -> bool {
    track == "GPU" || track.starts_with("GPU ")
}

fn domain_of(recording: &Recording, lane: u32) -> Domain {
    let l = &recording.lanes[lane as usize];
    let track = recording.string(l.track_name);
    if is_gpu_track(track) || (track.is_empty() && l.thread_id == 0) {
        Domain::Gpu
    } else if !track.is_empty() {
        Domain::Track
    } else {
        Domain::Cpu
    }
}

/// What a GPU group is called when only its passes' durations were measured.
pub const UNKNOWN_POSITION: &str = "positions unknown, durations only";

pub fn position_unknown(note: Option<&str>) -> bool {
    note == Some(UNKNOWN_POSITION)
}

/// Whether the GPU lane's spans were placed by estimate rather than from
/// calibrated GPU timestamps, judged from the first of its spans.
pub fn gpu_placement(recording: &Recording, lane: u32) -> Option<&'static str> {
    let track = recording.track(lane, 0)?;
    let chunk = *recording.index[track as usize].raw.chunks.first()?;
    let raw = recording.raw(chunk).ok()?;
    let metadata = raw.rows.iter().find_map(|r| raw.metadata_of(r))?;
    if metadata.contains("placement=calibrated") {
        Some("calibrated clocks")
    } else if metadata.contains("placement=") {
        Some(UNKNOWN_POSITION)
    } else {
        None
    }
}

/// The groups, in the order shown: each process's CPU threads (the process
/// that has most threads first), then its GPU queues and logical tracks.
fn groups(recording: &Recording, gpu_note: impl Fn(u32) -> Option<&'static str>) -> Vec<LaneGroup> {
    let mut pids: Vec<u32> = recording.lanes.iter().map(|l| l.process_id).collect();
    pids.sort_unstable();
    pids.dedup();
    pids.sort_by_key(|&p| {
        std::cmp::Reverse(recording.lanes.iter().filter(|l| l.process_id == p).count())
    });
    let mut out = Vec::new();
    for pid in pids {
        let process = process_name(recording, pid);
        for domain in [Domain::Cpu, Domain::Gpu, Domain::Track] {
            let mut lanes: Vec<(u32, String)> = (0..recording.lanes.len() as u32)
                .filter(|&i| {
                    recording.lanes[i as usize].process_id == pid
                        && domain_of(recording, i) == domain
                })
                .map(|i| (i, lane_title(recording, i)))
                .collect();
            if lanes.is_empty() {
                continue;
            }
            // Named threads first, in the order they first appeared.
            lanes.sort_by_key(|(i, title)| (title.starts_with("Thread "), *i));
            let title = match domain {
                Domain::Cpu => format!("{process} · CPU"),
                Domain::Gpu => match lanes.first().and_then(|l| gpu_note(l.0)) {
                    Some(note) => format!("{process} · GPU · {note}"),
                    None => format!("{process} · GPU"),
                },
                _ => format!("{process} · tracks"),
            };
            out.push(LaneGroup {
                title,
                domain,
                lanes,
            });
        }
    }
    out
}

pub fn build(
    recording: &Recording,
    folds: &Folds,
    gpu_notes: &std::collections::HashMap<u32, &'static str>,
) -> Layout {
    let mut rows = Vec::new();
    let mut y = 0.0;
    let mut push = |kind: RowKind, height: f32, fold: Option<FoldKey>, y: &mut f32| {
        rows.push(LayoutRow {
            kind,
            y: *y,
            height,
            fold,
        });
        *y += height;
    };
    let groups = groups(recording, |lane| gpu_notes.get(&lane).copied());
    let mut group_index = 0;
    for group in &groups {
        let key = FoldKey::Group(group_index);
        group_index += 1;
        push(
            RowKind::Group {
                title: group.title.clone(),
            },
            GROUP,
            Some(key),
            &mut y,
        );
        if folds.is_closed(key) {
            continue;
        }
        for (lane, title) in &group.lanes {
            let lane_key = FoldKey::Lane(*lane);
            let detail = folds.detail(*lane);
            let is_folded = detail == LaneDetail::Folded;
            let depth = recording.lanes[*lane as usize].max_depth + 1;
            let count = match detail {
                LaneDetail::Folded => 1,
                LaneDetail::Compact => depth.min(COMPACT_ROWS),
                LaneDetail::All => depth.min(MAX_DEPTH_ROWS),
            };
            push(
                RowKind::Lane {
                    lane: *lane,
                    title: title.clone(),
                    rows: count,
                    folded: is_folded,
                    hidden: if is_folded { 0 } else { depth - count },
                    domain: group.domain,
                    unplaced: position_unknown(gpu_notes.get(lane).copied()),
                },
                count as f32 * ROW + LANE_PAD,
                Some(lane_key),
                &mut y,
            );
        }
    }
    // The headset lane exists only when a runtime reported frames.
    let mut headset: Vec<u32> = recording.headset.iter().map(|h| h.process_id).collect();
    headset.dedup();
    headset.sort_unstable();
    headset.dedup();
    for pid in headset {
        let key = FoldKey::Group(group_index);
        group_index += 1;
        push(
            RowKind::Group {
                title: format!("{} · headset runtime", process_name(recording, pid)),
            },
            GROUP,
            Some(key),
            &mut y,
        );
        if !folds.is_closed(key) {
            push(
                RowKind::Refreshes { process_id: pid },
                MARK_ROW,
                None,
                &mut y,
            );
        }
    }
    let mut reported: Vec<(u32, StrId, StrId)> = recording
        .counters
        .iter()
        .map(|c| (c.process_id, c.name, c.unit))
        .collect();
    reported.sort_unstable();
    reported.dedup_by_key(|c| (c.0, c.1));
    let mut last_process = None;
    for (process_id, name, unit) in reported {
        if last_process != Some(process_id) {
            last_process = Some(process_id);
            let key = FoldKey::Group(group_index);
            group_index += 1;
            push(
                RowKind::Group {
                    title: format!("{} · reported values", process_name(recording, process_id)),
                },
                GROUP,
                Some(key),
                &mut y,
            );
        }
        let unit = recording.string(unit);
        let title = match unit {
            "" => recording.string(name).to_owned(),
            unit => format!("{} ({unit})", recording.string(name)),
        };
        push(
            RowKind::Value {
                process_id,
                name,
                title,
            },
            PROCESS_ROW,
            None,
            &mut y,
        );
    }
    for (series, memory) in recording.memory.iter().enumerate() {
        let has_video = memory.points.iter().any(|p| p.video_allocated.is_some());
        let has_process = memory.points.iter().any(|p| p.process_private.is_some());
        if !has_video && !has_process {
            continue;
        }
        let key = FoldKey::Memory(memory.process_id);
        push(
            RowKind::Group {
                title: format!("{} · memory", process_name(recording, memory.process_id)),
            },
            GROUP,
            Some(key),
            &mut y,
        );
        if folds.is_closed(key) {
            continue;
        }
        if has_video {
            push(
                RowKind::Counter {
                    series,
                    video: true,
                    title: "Video memory".into(),
                },
                VIDEO_ROW,
                None,
                &mut y,
            );
        }
        if has_process {
            push(
                RowKind::Counter {
                    series,
                    video: false,
                    title: "Process memory".into(),
                },
                PROCESS_ROW,
                None,
                &mut y,
            );
        }
    }
    Layout { rows, height: y }
}

impl Layout {
    /// The rows that show between `top` and `bottom` (content coordinates).
    pub fn visible(&self, top: f32, bottom: f32) -> impl Iterator<Item = &LayoutRow> {
        let from = self.rows.partition_point(|r| r.y + r.height <= top);
        self.rows[from..].iter().take_while(move |r| r.y < bottom)
    }

    pub fn row_at(&self, y: f32) -> Option<&LayoutRow> {
        let i = self.rows.partition_point(|r| r.y + r.height <= y);
        self.rows.get(i).filter(|r| r.y <= y)
    }

    /// The top of a lane's first nesting row, when the lane shows.
    pub fn lane_top(&self, lane: u32) -> Option<(f32, u32)> {
        self.rows.iter().find_map(|r| match r.kind {
            RowKind::Lane { lane: l, rows, .. } if l == lane => Some((r.y + LANE_PAD / 2.0, rows)),
            _ => None,
        })
    }
}

/// The y of the nesting row `depth` within a lane row.
pub fn depth_y(row: &LayoutRow, depth: u32) -> f32 {
    row.y + LANE_PAD / 2.0 + depth as f32 * ROW
}
