//! The lanes of a recording, grouped by machine and laid out into rows.

use std::collections::{BTreeMap, HashSet};

use profiling_store::Recording;
use pulsar_nebula::proto::LaneKind;
use pulsar_nebula::record::{self, RunningJob};

/// The height of a machine's header row.
pub const MACHINE: f32 = 26.0;
/// The height of a lane.
pub const LANE: f32 = 30.0;

/// One lane of a machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LaneRow {
    /// The recording's process of the machine.
    pub process: u32,
    pub kind: LaneKind,
    pub index: u32,
    /// The track of its jobs; `None` while only a running job is on it.
    pub jobs: Option<u32>,
    /// The track of its jobs' steps.
    pub steps: Option<u32>,
    /// Every second lane of a machine is tinted.
    pub tinted: bool,
}

impl LaneRow {
    /// "CPU 3".
    pub fn label(&self) -> String {
        format!("{} {}", self.kind.label(), self.index + 1)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowKind {
    Machine {
        process: u32,
        name: String,
        lanes: usize,
        folded: bool,
    },
    Lane(LaneRow),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub kind: RowKind,
    /// Top, in pixels from the top of the scrolled content.
    pub y: f32,
    pub height: f32,
}

#[derive(Clone, Debug, Default)]
pub struct Layout {
    pub rows: Vec<Row>,
    pub height: f32,
}

/// The name of a machine: what its recording calls it.
pub fn machine_name(recording: &Recording, process: u32) -> String {
    match recording.processes.get(&process) {
        Some(&name) => recording.string(name).to_owned(),
        None => format!("Machine {}", process.saturating_sub(1)),
    }
}

/// The rows of the lanes the recording has and those a running job is on,
/// CPU lanes before GPU lanes within each machine.
pub fn build(recording: &Recording, running: &[RunningJob], folded: &HashSet<u32>) -> Layout {
    // (jobs track, steps track) by machine and lane.
    type Tracks = (Option<u32>, Option<u32>);
    let mut machines: BTreeMap<u32, BTreeMap<(LaneKind, u32), Tracks>> = BTreeMap::new();
    for (id, lane) in recording.lanes.iter().enumerate() {
        let Some(key) = record::lane_of_thread(lane.thread_id) else {
            continue;
        };
        let id = id as u32;
        machines
            .entry(lane.process_id)
            .or_default()
            .insert(key, (recording.track(id, 0), recording.track(id, 1)));
    }
    for job in running {
        machines
            .entry(record::process_id(job.machine))
            .or_default()
            .entry((job.lane, job.index))
            .or_default();
    }
    let mut out = Layout::default();
    for (process, lanes) in machines {
        let closed = folded.contains(&process);
        let name = machine_name(recording, process);
        out.push(
            RowKind::Machine {
                process,
                name,
                lanes: lanes.len(),
                folded: closed,
            },
            MACHINE,
        );
        if closed {
            continue;
        }
        for (at, ((kind, index), (jobs, steps))) in lanes.into_iter().enumerate() {
            out.push(
                RowKind::Lane(LaneRow {
                    process,
                    kind,
                    index,
                    jobs,
                    steps,
                    tinted: at % 2 == 1,
                }),
                LANE,
            );
        }
    }
    out
}

impl Layout {
    fn push(&mut self, kind: RowKind, height: f32) {
        self.rows.push(Row {
            kind,
            y: self.height,
            height,
        });
        self.height += height;
    }

    /// The rows that show between `top` and `bottom` (content coordinates).
    pub fn visible(&self, top: f32, bottom: f32) -> impl Iterator<Item = &Row> {
        let from = self.rows.partition_point(|r| r.y + r.height <= top);
        self.rows[from..].iter().take_while(move |r| r.y < bottom)
    }

    /// The row of the lane whose jobs are on `track`.
    pub fn row_of_track(&self, track: u32) -> Option<&Row> {
        self.rows
            .iter()
            .find(|r| matches!(&r.kind, RowKind::Lane(lane) if lane.jobs == Some(track)))
    }
}
