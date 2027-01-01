//! A flight's long frames: which they are, and what the CPU profiler saw in
//! the worst of them.

use std::collections::HashMap;

use profiling::ProfileEvent;

/// The interval over which a frame is long, unless a flight says otherwise:
/// one refresh of a 60 Hz display, in milliseconds.
pub const DEFAULT_LIMIT_MS: f32 = 16.7;
/// The long frames whose scopes are kept: the longest ones.
pub const MAX_SCOPED_FRAMES: usize = 64;
/// The dearest scopes kept of each thread in a frame.
pub const SCOPES_PER_THREAD: usize = 12;
/// The scopes of one frame looked at; past this many the rest are counted.
const MAX_EVENTS_PER_FRAME: usize = 8192;

/// The indices of the frames whose `intervals` are over `limit_ms`, in order.
pub fn over_limit(intervals: impl IntoIterator<Item = f32>, limit_ms: f32) -> Vec<usize> {
    intervals
        .into_iter()
        .enumerate()
        .filter(|(_, interval)| *interval > limit_ms)
        .map(|(frame, _)| frame)
        .collect()
}

/// What one scope name cost a thread within a frame.
#[derive(Clone, Debug, PartialEq)]
pub struct ScopeTime {
    pub name: String,
    /// Without the scopes inside it, in milliseconds.
    pub self_ms: f32,
    /// With them.
    pub total_ms: f32,
    pub count: u32,
}

/// A thread's dearest scopes within a frame, by [`ScopeTime::self_ms`].
#[derive(Clone, Debug, PartialEq)]
pub struct ThreadScopes {
    pub thread: String,
    pub scopes: Vec<ScopeTime>,
}

/// What the CPU profiler saw during one long frame.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameScopes {
    pub frame: usize,
    /// The busiest first.
    pub threads: Vec<ThreadScopes>,
    /// Scopes past the most looked at.
    pub dropped: usize,
}

/// A scope clipped to a frame.
struct Clipped {
    name: String,
    thread_id: u64,
    scope_id: u64,
    parent: Option<u64>,
    ns: u64,
}

/// A long frame whose scopes are being gathered.
struct Window {
    frame: usize,
    interval_ms: f32,
    from_ns: u64,
    to_ns: u64,
    threads: HashMap<u64, String>,
    scopes: Vec<Clipped>,
    dropped: usize,
}

impl Window {
    fn add(&mut self, events: &[ProfileEvent]) {
        for event in events {
            // GPU passes are reported by the frame's own GPU times.
            if event.thread_id == 0 && event.thread_name.as_deref() == Some("GPU") {
                continue;
            }
            let from = event.start_ns.max(self.from_ns);
            let to = event
                .start_ns
                .saturating_add(event.duration_ns)
                .min(self.to_ns);
            if to <= from {
                continue;
            }
            if self.scopes.len() >= MAX_EVENTS_PER_FRAME {
                self.dropped += 1;
                continue;
            }
            self.threads.entry(event.thread_id).or_insert_with(|| {
                event
                    .thread_name
                    .clone()
                    .unwrap_or_else(|| format!("thread {}", event.thread_id))
            });
            self.scopes.push(Clipped {
                name: event.name.clone(),
                thread_id: event.thread_id,
                scope_id: event.scope_id,
                parent: event.parent_scope_id,
                ns: to - from,
            });
        }
    }

    fn finish(self) -> FrameScopes {
        let by_id: HashMap<u64, u64> = self
            .scopes
            .iter()
            .map(|scope| (scope.scope_id, scope.thread_id))
            .collect();
        let mut children: HashMap<u64, u64> = HashMap::new();
        for scope in &self.scopes {
            // A parent on another thread did not wait while its child ran.
            if let Some(parent) = scope.parent {
                if by_id.get(&parent) == Some(&scope.thread_id) {
                    *children.entry(parent).or_default() += scope.ns;
                }
            }
        }
        let ms = |ns: u64| (ns as f64 * 1.0e-6) as f32;
        let mut sums: HashMap<(u64, &str), (u64, u64, u32)> = HashMap::new();
        for scope in &self.scopes {
            let inside = children.get(&scope.scope_id).copied().unwrap_or(0);
            let sum = sums.entry((scope.thread_id, &scope.name)).or_default();
            sum.0 += scope.ns.saturating_sub(inside);
            sum.1 += scope.ns;
            sum.2 += 1;
        }
        let mut threads: HashMap<u64, (u64, Vec<ScopeTime>)> = HashMap::new();
        for ((thread, name), (own, total, count)) in sums {
            let entry = threads.entry(thread).or_default();
            entry.0 += own;
            entry.1.push(ScopeTime {
                name: name.to_owned(),
                self_ms: ms(own),
                total_ms: ms(total),
                count,
            });
        }
        let mut threads: Vec<(u64, u64, Vec<ScopeTime>)> = threads
            .into_iter()
            .map(|(id, (busy, scopes))| (busy, id, scopes))
            .collect();
        threads.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        FrameScopes {
            frame: self.frame,
            threads: threads
                .into_iter()
                .map(|(_, id, mut scopes)| {
                    scopes.sort_by(|a, b| {
                        b.self_ms
                            .total_cmp(&a.self_ms)
                            .then_with(|| a.name.cmp(&b.name))
                    });
                    scopes.truncate(SCOPES_PER_THREAD);
                    ThreadScopes {
                        thread: self.threads.get(&id).cloned().unwrap_or_default(),
                        scopes,
                    }
                })
                .collect(),
            dropped: self.dropped,
        }
    }
}

/// A frame whose length became known: the profiler's clock at its start and
/// at the next one's.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ClosedFrame {
    pub frame: usize,
    pub from_ns: u64,
    pub to_ns: u64,
    pub interval_ms: f32,
}

/// Gathers the scopes of a flight's longest frames as they come in. A frame's
/// length is known a frame after it was drawn, so the scopes of the call
/// before are held; one that ends later still is added when it does.
#[derive(Default)]
pub(crate) struct SpikeRecorder {
    before: Vec<ProfileEvent>,
    windows: Vec<Window>,
}

impl SpikeRecorder {
    /// Take the scopes finished since the last call, and judge the frame that
    /// call was made in.
    pub fn observe(
        &mut self,
        events: Vec<ProfileEvent>,
        closed: Option<ClosedFrame>,
        limit_ms: f32,
    ) {
        if let Some(earliest) = events.iter().map(|event| event.start_ns).min() {
            for window in &mut self.windows {
                if earliest < window.to_ns {
                    window.add(&events);
                }
            }
        }
        if let Some(closed) = closed.filter(|closed| closed.interval_ms > limit_ms) {
            if self.make_room(closed.interval_ms) {
                let mut window = Window {
                    frame: closed.frame,
                    interval_ms: closed.interval_ms,
                    from_ns: closed.from_ns,
                    to_ns: closed.to_ns,
                    threads: HashMap::new(),
                    scopes: Vec::new(),
                    dropped: 0,
                };
                window.add(&self.before);
                window.add(&events);
                self.windows.push(window);
            }
        }
        self.before = events;
    }

    /// Whether a frame of `interval_ms` is among the longest so far, making
    /// room for it.
    fn make_room(&mut self, interval_ms: f32) -> bool {
        if self.windows.len() < MAX_SCOPED_FRAMES {
            return true;
        }
        let shortest = self
            .windows
            .iter()
            .enumerate()
            .min_by(|a, b| a.1.interval_ms.total_cmp(&b.1.interval_ms));
        match shortest {
            Some((at, window)) if window.interval_ms < interval_ms => {
                self.windows.swap_remove(at);
                true
            }
            _ => false,
        }
    }

    /// The kept frames' scopes, in the frames' order.
    pub fn finish(mut self) -> Vec<FrameScopes> {
        self.windows.sort_by_key(|window| window.frame);
        self.windows.into_iter().map(Window::finish).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;

    fn event(
        name: &str,
        thread: u64,
        id: u64,
        parent: Option<u64>,
        start_ms: u64,
        ms: u64,
    ) -> ProfileEvent {
        ProfileEvent {
            scope_id: id,
            parent_scope_id: parent,
            name: name.into(),
            thread_id: thread,
            thread_name: Some(format!("t{thread}")),
            process_id: 1,
            parent_name: None,
            start_ns: start_ms * MS,
            duration_ns: ms * MS,
            depth: 0,
            location: None,
            metadata: None,
            track_name: None,
        }
    }

    fn closed(frame: usize, from_ms: u64, to_ms: u64) -> Option<ClosedFrame> {
        Some(ClosedFrame {
            frame,
            from_ns: from_ms * MS,
            to_ns: to_ms * MS,
            interval_ms: (to_ms - from_ms) as f32,
        })
    }

    #[test]
    fn a_frame_over_the_limit_is_one_strictly_longer() {
        assert_eq!(over_limit([10.0, 16.7, 16.8, 40.0], 16.7), [2, 3]);
        assert!(over_limit([], 16.7).is_empty());
    }

    #[test]
    fn a_long_frames_scopes_are_clipped_to_it_from_before_and_after() {
        let mut recorder = SpikeRecorder::default();
        // Drawn within frame 3, held until its length is known.
        recorder.observe(
            vec![
                event("child", 1, 2, Some(1), 102, 30),
                event("over before", 1, 9, None, 50, 10),
            ],
            None,
            16.7,
        );
        recorder.observe(
            vec![event("parent", 1, 1, None, 100, 40)],
            closed(3, 100, 150),
            16.7,
        );
        // A worker's job that ends frames later still ran during it.
        recorder.observe(
            vec![
                event("job", 2, 5, Some(1), 140, 60),
                event("later", 1, 6, None, 160, 5),
            ],
            closed(4, 150, 160),
            16.7,
        );
        let frames = recorder.finish();
        assert_eq!(frames.len(), 1, "frame 4 is within the limit");
        assert_eq!(frames[0].frame, 3);
        let threads = &frames[0].threads;
        assert_eq!(threads[0].thread, "t1");
        let names: Vec<(&str, f32, f32)> = threads[0]
            .scopes
            .iter()
            .map(|s| (s.name.as_str(), s.self_ms, s.total_ms))
            .collect();
        assert_eq!(names, [("child", 30.0, 30.0), ("parent", 10.0, 40.0)]);
        assert_eq!(threads[1].scopes[0].total_ms, 10.0);
    }

    #[test]
    fn only_the_longest_frames_and_dearest_scopes_are_kept() {
        let mut recorder = SpikeRecorder::default();
        let frames = MAX_SCOPED_FRAMES + 3;
        for frame in 0..frames {
            let from = frame as u64 * 1000;
            // Each longer than the one before.
            let events = (0..SCOPES_PER_THREAD as u64 + 4)
                .map(|i| event(&format!("s{i:02}"), 1, i + 1, None, from, i + 1))
                .collect();
            recorder.observe(events, closed(frame, from, from + 20 + frame as u64), 16.7);
        }
        let kept = recorder.finish();
        assert_eq!(kept.len(), MAX_SCOPED_FRAMES);
        assert_eq!(kept[0].frame, 3);
        assert_eq!(kept[0].threads[0].scopes.len(), SCOPES_PER_THREAD);
        assert_eq!(kept[0].threads[0].scopes[0].name, "s15");
    }
}
