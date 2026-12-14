//! GPU passes placed by their own timestamps, for a device whose clock was
//! calibrated (`services::gpu_clock`), and the recorded link from the CPU
//! scope that submitted each frame.

use std::collections::VecDeque;

use crate::services::gpu_clock::Calibration;

use super::core::GpuProfilerData;

/// Submissions remembered while their GPU results are read back.
const REMEMBERED: usize = 32;
/// Nesting rows overlapping passes (async compute) spread over at most.
const MAX_ROWS: usize = 6;

/// How a frame was submitted, as seen by the CPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Submit {
    /// The scope open around the render call, to link the GPU passes from.
    pub scope: Option<u64>,
    /// When the render call returned, on the profiler's clock: inside the
    /// CPU frame the GPU work belongs to.
    pub at_ns: u64,
}

/// The frames submitted while recording whose GPU timings have not arrived.
#[derive(Default)]
pub(super) struct SubmittedFrames {
    /// (renderer instance, frame index, submission)
    frames: VecDeque<(u64, u64, Submit)>,
}

impl SubmittedFrames {
    pub fn submitted(&mut self, renderer: u64, frame: u64, submit: Submit) {
        if self.frames.len() >= REMEMBERED {
            self.frames.pop_front();
        }
        self.frames.push_back((renderer, frame, submit));
    }

    /// The frame's submission, once: a frame is published when it is taken.
    pub fn take(&mut self, renderer: u64, frame: u64) -> Option<Submit> {
        let at = self
            .frames
            .iter()
            .position(|f| f.0 == renderer && f.1 == frame)?;
        self.frames.remove(at).map(|f| f.2)
    }
}

/// The frame's scopes in ticks and the reading that maps them to wall time.
pub(super) struct Placement<'a> {
    pub spans: &'a [helio::GpuSpanTicks],
    pub period_ns: f32,
    pub calibration: Calibration,
}

fn is_envelope(name: &str) -> bool {
    matches!(
        name,
        "__graph_frame" | "__graph_compute" | "__graph_graphics"
    )
}

/// A GPU frame as it was placed: its scope and the interval its work covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PlacedFrame {
    pub root: u64,
    pub start_ns: u64,
    pub end_ns: u64,
}

/// Emit GPU frame `gpu_frame`'s passes at the times the GPU ran them, or
/// `None` when the spans hold no pass to place. `data` is the latest
/// snapshot: the frame may be older than the newest one it reports.
pub(super) fn visit_calibrated(
    data: &GpuProfilerData,
    gpu_frame: u64,
    placement: &Placement<'_>,
    renderer_id: u64,
    process_id: u32,
    mut next_id: impl FnMut() -> u64,
    mut emit: impl FnMut(profiling::ProfileEvent),
) -> Option<PlacedFrame> {
    let at = |ticks: u64| placement.calibration.unix_of(ticks, placement.period_ns);
    // The frame covers everything timed, envelopes included.
    let begin = placement.spans.iter().map(|s| s.begin).min()?;
    let end = placement.spans.iter().map(|s| s.end).max()?;
    let (start_ns, end_ns) = (at(begin), at(end.max(begin)));
    let metadata = format!(
        "domain=helio;track=gpu;profiler_id={renderer_id};gpu_frame={gpu_frame};\
         read_back_at_frame={};lag_frames={};readback_drops={};query_overflows={};\
         placement=calibrated;deviation_ns={}",
        data.frame_count,
        data.frame_count.saturating_sub(gpu_frame),
        data.readback_drops,
        data.query_overflows,
        placement.calibration.deviation_ns,
    );
    let root = next_id();
    let mut event = |id: u64, parent: Option<u64>, name: &str, start: u64, end: u64, depth: u32| {
        emit(profiling::ProfileEvent {
            scope_id: id,
            parent_scope_id: parent,
            name: name.into(),
            thread_id: 0,
            thread_name: Some("GPU".into()),
            process_id,
            parent_name: None,
            start_ns: start,
            duration_ns: end.saturating_sub(start),
            depth,
            location: None,
            metadata: Some(metadata.clone()),
            track_name: Some("GPU".into()),
        });
    };
    let mut passes: Vec<&helio::GpuSpanTicks> = placement
        .spans
        .iter()
        .filter(|s| !is_envelope(s.name) && s.end >= s.begin)
        .collect();
    passes.sort_by_key(|s| (s.begin, std::cmp::Reverse(s.end)));
    // Passes that really overlapped (compute beside graphics) go on rows of
    // their own: one row never shows two at once.
    let mut rows: Vec<u64> = Vec::new();
    for pass in passes {
        let row = match rows.iter().position(|&busy| busy <= pass.begin) {
            Some(row) => row,
            None if rows.len() < MAX_ROWS => {
                rows.push(0);
                rows.len() - 1
            }
            None => rows.len() - 1,
        };
        rows[row] = pass.end;
        event(
            next_id(),
            Some(root),
            pass.name,
            at(pass.begin),
            at(pass.end),
            1 + row as u32,
        );
    }
    // The frame last, as a real scope ends after what it holds.
    event(root, None, "helio_frame", start_ns, end_ns, 0);
    Some(PlacedFrame {
        root,
        start_ns,
        end_ns,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passes_are_placed_by_their_ticks_and_overlaps_take_their_own_rows() {
        let span = |name, begin, end| helio::GpuSpanTicks { name, begin, end };
        let spans = [
            span("__graph_graphics", 1_000, 5_000),
            span("Shadow", 1_100, 2_000),
            span("GI compute", 1_500, 3_000),
            span("Lighting", 3_100, 4_900),
        ];
        let data = GpuProfilerData {
            frame_count: 21,
            gpu_frame_count: Some(19),
            ..Default::default()
        };
        let placement = Placement {
            spans: &spans,
            period_ns: 2.0,
            calibration: Calibration {
                gpu_ticks: 1_000,
                unix_ns: 1_000_000,
                deviation_ns: 40,
            },
        };
        let mut events = Vec::new();
        let mut id = 10;
        let placed = visit_calibrated(
            &data,
            19,
            &placement,
            7,
            3,
            || {
                id += 1;
                id
            },
            |e| events.push(e),
        )
        .unwrap();
        assert_eq!(events.len(), 4);
        let frame = events.last().unwrap();
        assert_eq!((frame.scope_id, frame.depth), (placed.root, 0));
        assert_eq!(
            (placed.start_ns, placed.end_ns),
            (frame.start_ns, frame.start_ns + frame.duration_ns)
        );
        assert_eq!((frame.start_ns, frame.duration_ns), (1_000_000, 8_000));
        let by = |name: &str| events.iter().find(|e| e.name == name).unwrap();
        assert_eq!((by("Shadow").start_ns, by("Shadow").depth), (1_000_200, 1));
        assert_eq!(by("GI compute").depth, 2, "it overlapped the shadows");
        assert_eq!(by("Lighting").depth, 1);
        assert!(events.iter().all(|e| e
            .metadata
            .as_deref()
            .unwrap()
            .contains("placement=calibrated")));
    }

    #[test]
    fn a_submission_is_found_once_by_renderer_and_frame() {
        let mut s = SubmittedFrames::default();
        let submit = |scope| Submit {
            scope: Some(scope),
            at_ns: scope * 10,
        };
        for frame in 0..40 {
            s.submitted(1, frame, submit(100 + frame));
        }
        assert_eq!(s.take(1, 39), Some(submit(139)));
        assert_eq!(s.take(1, 39), None);
        assert_eq!(s.take(1, 0), None, "old submissions are forgotten");
        assert_eq!(s.take(2, 38), None);
    }
}
