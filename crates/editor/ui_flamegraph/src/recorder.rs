//! The one recorder: what the profiler window's Record button and the
//! `profile_start` / `profile_stop` MCP tools both drive.
//!
//! A recording is a [`Collector`] (this editor's own profiler queue, or
//! another process through its shared-memory ring: a game launched by Build &
//! Run, another editor) streaming into a `.pprec` file in the project's
//! `.pulsar/profiling/flamegraph/` as events arrive, so nothing is held in
//! memory and nothing is lost to a cap. One recording runs at a time per editor
//! (a target has one viewer, and the in-process profiler is one queue), so the
//! state is one slot: whoever started it, the other can see and stop it.

// The real disk, not a project provider: see architecture/std-fs-allowed.txt.
#![allow(clippy::disallowed_methods)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use parking_lot::Mutex;
use profiling::remote::{TargetConnection, TargetInfo};

use crate::collector::{Collector, LiveStats, Options, Source};

/// Who started the recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Window,
    Mcp,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct BeginOptions {
    /// Lift the target's frame-rate cap while recording ([`lift_frame_rate_cap`]
    /// for this editor; another process lifts its own).
    pub uncap_frame_rate: bool,
    /// Per-frame video memory: totals, owners and every allocation and free.
    pub capture_memory: bool,
}

struct Active {
    id: u64,
    collector: Arc<Collector>,
    path: PathBuf,
    label: String,
    origin: Origin,
    started: Instant,
    pid: Option<u32>,
    /// Stopped, its last chunks being written: still the running recording
    /// until the file is complete, so nobody reads it half written.
    saving: bool,
}

static ACTIVE: Mutex<Option<Active>> = Mutex::new(None);
static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// What a recording that just started is.
#[derive(Clone, Debug)]
pub struct Started {
    /// Identifies this recording (for [`finish_if`]).
    pub id: u64,
    pub label: String,
    /// The file being written.
    pub path: PathBuf,
    pub remote: bool,
}

/// What a recording that just stopped left behind.
#[derive(Clone, Debug)]
pub struct Finished {
    pub label: String,
    /// The finished file; `None` when writing it failed.
    pub path: Option<PathBuf>,
    pub events: u64,
    /// Records known to be lost on the way.
    pub lost: u64,
    pub seconds: f64,
    /// Writing failed: the file holds only what reached the disk.
    pub save_error: Option<String>,
}

/// The running recording, for `profile_status` and the window.
#[derive(Clone, Debug)]
pub struct Running {
    pub id: u64,
    pub label: String,
    pub origin: Origin,
    pub seconds: f64,
    pub path: PathBuf,
    pub pid: Option<u32>,
    /// Stopped and being written to its file.
    pub saving: bool,
    pub stats: LiveStats,
}

/// Lift (or restore) this editor's frame-rate cap, both halves of it: the pace
/// the viewports aim for and vsync on the windows, which would otherwise hold
/// every frame to the display's refresh.
fn lift_frame_rate_cap(lifted: bool) {
    profiling::set_uncap_frame_rate(lifted);
    gpui::render_stats::set_uncapped_presentation(lifted);
}

/// The profiler window closed: a recording it started must not leave the
/// editor uncapped with nobody watching. One the MCP tools started keeps its
/// own until it ends.
pub fn window_closed() {
    if ACTIVE
        .lock()
        .as_ref()
        .is_some_and(|a| a.origin == Origin::Window)
    {
        lift_frame_rate_cap(false);
    }
}

pub fn running() -> Option<Running> {
    ACTIVE.lock().as_ref().map(|a| Running {
        id: a.id,
        label: a.label.clone(),
        origin: a.origin,
        seconds: a.started.elapsed().as_secs_f64(),
        path: a.path.clone(),
        pid: a.pid,
        saving: a.saving,
        stats: a.collector.stats(),
    })
}

/// Start recording `target` (`None`: this editor, in-process). Fails when a
/// recording is already running or the target cannot be claimed.
pub fn begin(
    target: Option<TargetInfo>,
    options: BeginOptions,
    origin: Origin,
) -> Result<Started, String> {
    let mut slot = ACTIVE.lock();
    if let Some(active) = slot.as_ref() {
        return Err(format!(
            "a recording of {} is already running (started from {}, {:.0} s ago); stop it first",
            active.label,
            if active.origin == Origin::Mcp {
                "MCP"
            } else {
                "the Profiler window"
            },
            active.started.elapsed().as_secs_f64()
        ));
    }
    let (source, label, name, pid) = match &target {
        None => (
            Source::Local,
            "this editor".to_owned(),
            "This editor".to_owned(),
            None,
        ),
        Some(target) => {
            let connection = TargetConnection::open(&target.path)
                .map_err(|e| format!("cannot open {}: {e}", target.path.display()))?;
            (
                Source::Remote(connection),
                format!("{} (pid {})", target.name, target.pid),
                target.name.clone(),
                Some(target.pid),
            )
        }
    };
    let project = engine_state::get_project_path();
    let path = crate::library::new_recording_path(project.as_deref())
        .map_err(|e| format!("cannot create the recordings folder: {e}"))?;
    let collector = Collector::start(
        source,
        &path,
        Options {
            uncap_frame_rate: options.uncap_frame_rate,
            memory_capture: options.capture_memory,
            process_name: name,
            process_id: pid.unwrap_or_else(std::process::id),
        },
    )?;
    let id = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let started = Started {
        id,
        label: label.clone(),
        path: path.clone(),
        remote: collector.is_remote(),
    };
    tracing::info!("profiler: recording {label} into {}", path.display());
    // A remote target got the option with its recording request.
    if !started.remote {
        lift_frame_rate_cap(options.uncap_frame_rate);
    }
    *slot = Some(Active {
        id,
        collector: Arc::new(collector),
        path,
        label,
        origin,
        started: Instant::now(),
        pid,
        saving: false,
    });
    Ok(started)
}

/// [`finish`] the recording `id` if it is still the running one (a timer
/// that outlived a manual stop must not stop the next recording).
pub fn finish_if(id: u64) -> Option<Finished> {
    if ACTIVE
        .lock()
        .as_ref()
        .is_none_or(|a| a.id != id || a.saving)
    {
        return None;
    }
    finish().ok()
}

/// Stop the running recording and complete its file. Waits for the recorder
/// thread: call it off the UI thread.
pub fn finish() -> Result<Finished, String> {
    let (collector, path, label, started) = {
        let mut slot = ACTIVE.lock();
        let active = slot
            .as_mut()
            .filter(|a| !a.saving)
            .ok_or_else(|| "nothing is recording".to_owned())?;
        active.saving = true;
        (
            Arc::clone(&active.collector),
            active.path.clone(),
            active.label.clone(),
            active.started,
        )
    };
    // Restore the normal frame-rate cap before anything slow.
    lift_frame_rate_cap(false);
    let seconds = started.elapsed().as_secs_f64();
    let result = collector.finish();
    // Only now is the recording over: its file is complete.
    *ACTIVE.lock() = None;
    let (events, lost, path, save_error) = match result {
        Ok(stats) => {
            tracing::info!(
                "profiler: saved {} events ({} lost) to {}",
                stats.events,
                stats.lost,
                path.display()
            );
            (stats.events, stats.lost, Some(path), None)
        }
        Err(e) => {
            tracing::error!("profiler: the recording could not be completed: {e}");
            // What reached the disk still opens (recovered by its blocks).
            let stats = collector.stats().written;
            let kept = path.exists().then_some(path);
            (stats.events, stats.lost, kept, Some(e))
        }
    };
    Ok(Finished {
        label,
        path,
        events,
        lost,
        seconds,
        save_error,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use profiling::remote::{self, TargetDescription};
    use std::time::Duration;

    /// The recorder is one slot: tests that record take turns.
    static TURN: Mutex<()> = Mutex::new(());

    /// Both halves of the cap follow an uncapped recording of this editor,
    /// whoever started it, and closing the profiler window does not cut short
    /// one the MCP tools started.
    #[test]
    fn an_uncapped_recording_lifts_the_cap_until_it_ends() {
        let _turn = TURN.lock();
        let lifted = || {
            let paced = !profiling::uncap_frame_rate();
            assert_eq!(paced, !gpui::render_stats::uncapped_presentation());
            !paced
        };
        let uncapped = BeginOptions {
            uncap_frame_rate: true,
            ..Default::default()
        };
        for (options, origin, during, window_closed_during) in [
            (uncapped, Origin::Mcp, true, true),
            (uncapped, Origin::Window, true, false),
            (BeginOptions::default(), Origin::Window, false, false),
        ] {
            begin(None, options, origin).unwrap();
            assert_eq!(lifted(), during, "{origin:?} recording");
            window_closed();
            assert_eq!(lifted(), window_closed_during, "{origin:?}, window closed");
            let finished = finish().unwrap();
            assert!(!lifted(), "{origin:?} finished");
            let _ = std::fs::remove_file(finished.path.unwrap());
        }
    }

    /// A recording of another target through shared memory ends as a file
    /// with its spans and frame stream.
    #[test]
    fn a_remote_target_is_recorded_to_a_file() {
        let _turn = TURN.lock();
        let dir = tempfile::tempdir().unwrap();
        let publisher = remote::serve_in(
            dir.path(),
            TargetDescription {
                kind: "game".into(),
                name: "g".into(),
                project: String::new(),
            },
            1 << 20,
            remote::std_thread,
        )
        .unwrap();
        let target = remote::list_targets_in(dir.path()).pop().expect("listed");
        assert!(target.is_current_process());
        let started = begin(Some(target), BeginOptions::default(), Origin::Mcp).unwrap();
        assert!(started.remote);
        assert!(begin(None, BeginOptions::default(), Origin::Window)
            .unwrap_err()
            .contains("already running"));
        let deadline = Instant::now() + Duration::from_secs(20);
        while running().is_some_and(|r| r.stats.written.frames < 20) {
            assert!(Instant::now() < deadline, "no frames arrived");
            for _ in 0..4 {
                {
                    profiling::profile_scope!("remote_frame");
                    profiling::profile_scope!("remote_work");
                    std::hint::black_box((0..100u64).sum::<u64>());
                }
                profiling::record_frame("Game", 2.0);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let finished = finish().unwrap();
        assert!(finished.save_error.is_none() && finished.events > 40);
        assert!(running().is_none());
        drop(publisher);
        let recording =
            profiling_store::Recording::open(finished.path.as_deref().unwrap()).unwrap();
        assert!(!recording.recovered);
        assert_eq!(recording.string(recording.streams[0].name), "Game");
        assert!(recording.strings.iter().any(|s| &**s == "remote_work"));
        let _ = std::fs::remove_file(finished.path.unwrap());
    }
}
