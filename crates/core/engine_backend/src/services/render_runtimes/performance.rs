//! A plain-data reading of how the runtimes are doing, for tools that print
//! it (the MCP `show_performance` tool, and so `pulsar show performance` in a
//! command-line client). It reads what the runtimes and their renderers
//! already publish and counts nothing of its own.
use crate::clock::Instant;
use std::sync::atomic::Ordering;
use std::time::Duration;

use super::service::RenderRuntimes;
use crate::subsystems::render::DrawnResolution;

/// One runtime at the moment it was read.
#[derive(Debug, Clone, PartialEq)]
pub struct RuntimePerformance {
    pub id: u64,
    pub label: String,
    /// The runtime's state, as the Renderers view words it.
    pub state: String,
    /// Frames drawn since the runtime started.
    pub frames: u64,
    /// CPU time of the last frame, in milliseconds.
    pub last_frame_cpu_ms: f64,
    /// Frames per second over the measuring window; `None` when the renderer's
    /// statistics could not be read (it was drawing for the whole wait).
    pub fps: Option<f64>,
    /// Mean CPU time recording and submitting a frame over the window.
    pub mean_frame_cpu_ms: Option<f64>,
    /// The GPU time of the renderer's latest measured frame, when the device
    /// reports timestamps.
    pub gpu_ms: Option<f64>,
    /// The GPU time of each render pass of that frame, in graph order; empty
    /// when the device reports no timestamps.
    pub passes: Vec<(String, f64)>,
    /// Bytes the device's allocator holds, when the backend reports it.
    pub gpu_memory_bytes: Option<u64>,
    /// The internal and output resolutions and the upscaling preset.
    pub resolution: Option<DrawnResolution>,
    /// The newest frame's named statistics (`helio::stats`), by name.
    pub stats: Vec<(String, u64)>,
    /// The renderer's active render-graph warnings.
    pub warnings: Vec<String>,
}

/// How the renderer's statistics are taken: the scheduler holds a renderer's
/// lock for each frame, so the lock is tried between frames for a while.
const LOCK_TRIES: usize = 40;
const LOCK_WAIT: Duration = Duration::from_millis(5);

impl RenderRuntimes {
    /// Every runtime's performance, with rates measured over `window`.
    /// Blocks the calling thread for about that long, so call it off the UI
    /// thread.
    pub fn performance(&self, window: Duration) -> Vec<RuntimePerformance> {
        let runtimes: Vec<_> = self
            .runtimes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect();
        let feeds: Vec<_> = runtimes
            .iter()
            .map(|runtime| {
                (0..LOCK_TRIES)
                    .find_map(|_| match runtime.renderer.try_lock() {
                        Ok(renderer) => Some(renderer.stats_feed()),
                        Err(_) => {
                            std::thread::sleep(LOCK_WAIT);
                            None
                        }
                    })
                    .flatten()
            })
            .collect();
        let before: Vec<_> = feeds
            .iter()
            .map(|feed| feed.as_ref().map(|feed| feed.latest().tally))
            .collect();
        let started = Instant::now();
        std::thread::sleep(window);
        let elapsed = started.elapsed().as_secs_f64();

        runtimes
            .iter()
            .zip(feeds.iter().zip(before))
            .map(|(runtime, (feed, before))| {
                let label = runtime
                    .description
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .label
                    .clone();
                let latest = feed.as_ref().map(|feed| feed.latest());
                let (fps, mean_cpu) = match (&before, &latest) {
                    (Some(before), Some(now)) => {
                        let frames = now.tally.frames.saturating_sub(before.frames);
                        let busy = now.tally.busy.saturating_sub(before.busy);
                        (
                            Some(frames as f64 / elapsed.max(f64::EPSILON)),
                            (frames > 0).then(|| busy.as_secs_f64() * 1000.0 / frames as f64),
                        )
                    }
                    _ => (None, None),
                };
                let details = latest.as_ref().and_then(|stats| stats.details.clone());
                RuntimePerformance {
                    id: runtime.id,
                    label,
                    state: runtime.state().label(),
                    frames: runtime.frames.load(Ordering::Relaxed),
                    last_frame_cpu_ms: runtime.frame_us.load(Ordering::Relaxed) as f64 / 1000.0,
                    fps,
                    mean_frame_cpu_ms: mean_cpu,
                    gpu_ms: details
                        .as_ref()
                        .and_then(|d| d.profiler.as_ref())
                        .and_then(|p| p.total_gpu_ms)
                        .map(f64::from),
                    passes: details
                        .as_ref()
                        .and_then(|d| d.profiler.as_ref())
                        .map(|p| {
                            p.render_metrics
                                .iter()
                                .filter_map(|m| Some((m.name.to_string(), f64::from(m.gpu_ms?))))
                                .collect()
                        })
                        .unwrap_or_default(),
                    gpu_memory_bytes: details.as_ref().and_then(|d| d.gpu_memory_bytes),
                    resolution: details.as_ref().and_then(|d| d.resolution),
                    stats: details
                        .as_ref()
                        .and_then(|d| d.frame_stats.as_ref())
                        .map(|stats| {
                            let mut all: Vec<(String, u64)> =
                                stats.iter().map(|(name, n)| (name.to_owned(), n)).collect();
                            all.sort();
                            all
                        })
                        .unwrap_or_default(),
                    warnings: details.map(|d| d.warnings.clone()).unwrap_or_default(),
                }
            })
            .collect()
    }
}
