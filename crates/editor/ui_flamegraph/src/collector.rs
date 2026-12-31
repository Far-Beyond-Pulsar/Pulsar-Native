//! The recording thread: drains scope events and records from this process's
//! profiler or another process's shared-memory ring and streams them into a
//! recording file as they arrive. Memory does not grow with the length of the
//! recording; everything lost on the way is written down as a gap.

// The real disk, not a project provider: see architecture/std-fs-allowed.txt.
#![allow(clippy::disallowed_methods)]

use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use profiling::records::{GapRecord, ProcessRecord, Record};
use profiling::remote::TargetConnection;
use profiling_store::{Writer, WriterStats};

/// How often the producer queue or the ring is drained. At the ring's 32 MiB
/// this keeps up with several million events a second.
const POLL: Duration = Duration::from_millis(4);
/// How often partial chunks and the file reach the disk.
const FLUSH_EVERY: Duration = Duration::from_secs(1);

/// Where a recording's events come from.
pub(crate) enum Source {
    /// This process's own instrumentation queue.
    Local,
    /// Another process, through its shared-memory ring
    /// (`profiling::remote`).
    Remote(TargetConnection),
}

/// What a recording in progress has done so far.
#[derive(Clone, Debug, Default)]
pub struct LiveStats {
    pub written: WriterStats,
    /// Why writing stopped, if it did.
    pub error: Option<String>,
    /// A remote target stopped answering.
    pub target_lost: bool,
}

pub(crate) struct Collector {
    stop: Arc<AtomicBool>,
    stats: Arc<Mutex<LiveStats>>,
    thread: Mutex<Option<std::thread::JoinHandle<io::Result<WriterStats>>>>,
    remote: bool,
}

pub(crate) struct Options {
    pub uncap_frame_rate: bool,
    pub memory_capture: bool,
    /// Names the recorded process in the recording.
    pub process_name: String,
    pub process_id: u32,
}

impl Collector {
    /// Start recording `source` into a new file at `path`. Fails when the
    /// file cannot be made or the target cannot be claimed (another viewer is
    /// recording it).
    pub fn start(mut source: Source, path: &Path, options: Options) -> Result<Self, String> {
        let mut writer =
            Writer::create(path).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        writer.record(&Record::Process(ProcessRecord {
            process_id: options.process_id,
            name: options.process_name.clone(),
        }));
        let remote = matches!(source, Source::Remote(_));
        match &mut source {
            Source::Local => {
                // Profiling is only live while a recording runs: enabling it
                // here is what keeps `profile_scope!` free otherwise.
                // A borrower of the events gives way.
                engine_backend::services::scope_tap::recording_started();
                profiling::clear_events();
                profiling::set_memory_capture(options.memory_capture);
                profiling::enable_profiling();
                // What producers declared before now goes into this recording
                // too (a remote target sends its own when it starts).
                profiling::submit_declarations();
            }
            Source::Remote(connection) => {
                connection.request_memory_capture(options.memory_capture);
                if let Err(error) = connection.start_recording(options.uncap_frame_rate) {
                    drop(writer);
                    let _ = std::fs::remove_file(path);
                    return Err(error);
                }
                tracing::info!(pid = connection.pid(), "recording another process");
            }
        }
        let stop = Arc::new(AtomicBool::new(false));
        let stats = Arc::new(Mutex::new(LiveStats::default()));
        let thread = editor_task_queue::spawn_thread(
            editor_task_queue::ThreadSpec::new(
                "profiler recorder",
                editor_task_queue::ThreadRole::Io,
            )
            .owner("ui_flamegraph"),
            {
                let stop = Arc::clone(&stop);
                let stats = Arc::clone(&stats);
                move || run(source, writer, &stop, &stats)
            },
        )
        .map_err(|e| {
            if !remote {
                profiling::disable_profiling();
            }
            format!("could not start the recorder thread: {e}")
        })?;
        Ok(Self {
            stop,
            stats,
            thread: Mutex::new(Some(thread)),
            remote,
        })
    }

    pub fn is_remote(&self) -> bool {
        self.remote
    }

    pub fn stats(&self) -> LiveStats {
        self.stats.lock().clone()
    }

    /// Stop, write what is left and the index, and close the file. Waits for
    /// the recorder thread: call it off the UI thread.
    pub fn finish(&self) -> Result<WriterStats, String> {
        self.stop.store(true, Ordering::Release);
        let thread = self
            .thread
            .lock()
            .take()
            .ok_or_else(|| "the recording was already finished".to_owned())?;
        thread
            .join()
            .map_err(|_| "the recorder thread panicked".to_owned())?
            .map_err(|e| e.to_string())
    }
}

impl Drop for Collector {
    fn drop(&mut self) {
        // The thread sees the flag, finishes the file and exits on its own.
        self.stop.store(true, Ordering::Release);
        if !self.remote {
            profiling::disable_profiling();
        }
    }
}

struct Drain {
    events: Vec<profiling::ProfileEvent>,
    records: Vec<Record>,
    dropped_seen: u64,
    last_ns: u64,
    target_pid: u32,
}

impl Drain {
    /// Move what is waiting into `writer`; returns how much there was.
    fn pass(&mut self, source: &mut Source, writer: &mut Writer) -> usize {
        let dropped = match source {
            Source::Local => {
                let profiler = profiling::init_profiler();
                profiler.drain_pending(&mut self.events);
                profiling::drain_records(&mut self.records);
                profiler.dropped_event_count()
            }
            Source::Remote(connection) => {
                connection.read_batch(&mut self.events, &mut self.records);
                connection.dropped()
            }
        };
        let now = profiling::now_ns();
        if dropped > self.dropped_seen {
            let what = match source {
                Source::Local => "recorder fell behind: producer queue full",
                Source::Remote(_) => "recorder fell behind: shared-memory ring full",
            };
            self.records.push(Record::Gap(GapRecord {
                start_ns: self.last_ns,
                end_ns: now,
                process_id: self.target_pid,
                lost: dropped - self.dropped_seen,
                what: what.into(),
            }));
            self.dropped_seen = dropped;
        }
        self.last_ns = now;
        let count = self.events.len() + self.records.len();
        for event in self.events.drain(..) {
            writer.event(&event);
        }
        for record in self.records.drain(..) {
            writer.record(&record);
        }
        count
    }
}

fn run(
    mut source: Source,
    mut writer: Writer,
    stop: &AtomicBool,
    stats: &Mutex<LiveStats>,
) -> io::Result<WriterStats> {
    let mut drain = Drain {
        events: Vec::new(),
        records: Vec::new(),
        dropped_seen: match &source {
            Source::Local => profiling::init_profiler().dropped_event_count(),
            Source::Remote(connection) => connection.dropped(),
        },
        last_ns: profiling::now_ns(),
        target_pid: match &source {
            Source::Local => std::process::id(),
            Source::Remote(connection) => connection.pid(),
        },
    };
    let mut flushed = Instant::now();
    while !stop.load(Ordering::Acquire) {
        std::thread::sleep(POLL);
        drain.pass(&mut source, &mut writer);
        if flushed.elapsed() >= FLUSH_EVERY {
            writer.flush_stale();
            flushed = Instant::now();
            let target_lost = match &source {
                Source::Local => false,
                Source::Remote(connection) => {
                    connection.heartbeat_age_ms() > profiling::remote::STALE_AFTER_MS
                }
            };
            *stats.lock() = LiveStats {
                written: writer.stats(),
                error: writer.error().map(|e| e.to_string()),
                target_lost,
            };
        }
        if writer.error().is_some() {
            // The disk is full or gone: stop recording rather than drop
            // silently.
            break;
        }
    }
    match &mut source {
        Source::Local => {
            profiling::disable_profiling();
            profiling::set_memory_capture(false);
        }
        Source::Remote(connection) => connection.stop_recording(),
    }
    // A remote target sends what it still holds before it says it stopped;
    // keep reading until then so the ring does not fill behind us.
    let deadline = Instant::now() + Duration::from_millis(500);
    while matches!(&source, Source::Remote(c) if c.is_streaming()) && Instant::now() < deadline {
        std::thread::sleep(POLL);
        drain.pass(&mut source, &mut writer);
    }
    // Scopes that closed while stopping are still in the queue.
    drain.pass(&mut source, &mut writer);
    let error = writer
        .error()
        .map(|e| io::Error::new(e.kind(), e.to_string()));
    let result = writer.finish();
    match error {
        Some(e) => Err(e),
        None => {
            if let Ok(s) = &result {
                stats.lock().written = *s;
            }
            result
        }
    }
}
