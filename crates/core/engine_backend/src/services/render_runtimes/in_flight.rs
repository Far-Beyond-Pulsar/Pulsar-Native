//! How far a runtime may run ahead of the GPU.
//!
//! An output that is a texture (an editor viewport, an offscreen image) has no
//! swapchain to push back, so a scheduler that only paces by the clock keeps
//! submitting while the GPU falls behind. Every queued frame then holds its
//! upload staging, command memory and the bind groups and buffers it replaced,
//! until the process runs out of memory or the device out of descriptors.
//! A runtime therefore starts a frame only while fewer than
//! `rendering.frames_in_flight` of its frames are still on the GPU.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Frames of one runtime the GPU may still be working on when the next starts
/// (the project's `rendering.frames_in_flight`, 2 unless set).
fn most_in_flight() -> usize {
    use crate::subsystems::render::helio_renderer::project_settings;
    (project_settings::renderer().number("frames_in_flight") as usize).max(1)
}

/// One runtime's submitted frames that the GPU has not finished.
#[derive(Default)]
pub(super) struct FramesInFlight {
    count: Mutex<Arc<AtomicUsize>>,
}

impl FramesInFlight {
    fn count(&self) -> Arc<AtomicUsize> {
        Arc::clone(&self.count.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Whether another frame may start. Polls the device (never waits) only
    /// when the runtime is at its limit.
    pub(super) fn has_room(&self, device: &wgpu::Device) -> bool {
        let count = self.count();
        let most = most_in_flight();
        if count.load(Ordering::Acquire) < most {
            return true;
        }
        // Runs the completion callbacks of what the GPU has finished.
        let _ = device.poll(wgpu::PollType::Poll);
        count.load(Ordering::Acquire) < most
    }

    /// Count the frame just submitted to `queue` until the GPU finishes it.
    pub(super) fn submitted(&self, queue: &wgpu::Queue) {
        let done = self.begin();
        queue.on_submitted_work_done(move || {
            done();
            // Whoever polls the device first runs this: often the window's
            // compositor, sooner than the scheduler's own next look.
            super::global().wake();
        });
    }

    /// One more frame in flight; the returned call ends it.
    fn begin(&self) -> impl FnOnce() + Send + 'static {
        let count = self.count();
        count.fetch_add(1, Ordering::AcqRel);
        move || {
            count.fetch_sub(1, Ordering::AcqRel);
        }
    }

    /// Forget every frame (the output's device is gone). Completions that
    /// still arrive count against the old record.
    pub(super) fn reset(&self) {
        *self.count.lock().unwrap_or_else(|e| e.into_inner()) = Arc::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_completion_after_a_reset_does_not_count_against_the_new_frames() {
        let frames = FramesInFlight::default();
        let old = frames.begin();
        let finished = frames.begin();
        assert_eq!(frames.count().load(Ordering::Acquire), 2);
        finished();
        assert_eq!(frames.count().load(Ordering::Acquire), 1);
        frames.reset();
        let new = frames.begin();
        old();
        assert_eq!(frames.count().load(Ordering::Acquire), 1);
        new();
        assert_eq!(frames.count().load(Ordering::Acquire), 0);
    }
}
