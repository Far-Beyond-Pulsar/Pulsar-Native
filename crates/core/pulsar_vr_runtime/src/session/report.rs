//! What the headset's thread tells the profiler: what its scopes are, its
//! frames and their budget, and the runtime's display predictions. All of it
//! is free while nothing records.

use std::time::Instant;

use profiling::{Declaration, ScopeCategory as Category};

/// The frame stream the headset's frames, and both eyes' GPU work, belong to.
pub(super) const STREAM: &str = "VR headset";

/// The eyes' names, left first: their GPU lanes.
pub(super) const EYE_VIEWS: [&str; 2] = ["Left eye", "Right eye"];

const SCOPES: [(&str, Category); 12] = [
    ("VR::wait for headset (xrWaitFrame)", Category::IdleWait),
    ("VR::wait for GPU locks", Category::LockWait),
    // The wait for the runtime's swapchain.
    ("VR::acquire headset image", Category::IdleWait),
    ("VR::xrBeginFrame", Category::Runtime),
    ("VR::locate eyes (xrLocateViews)", Category::Runtime),
    ("VR::read controllers", Category::Runtime),
    ("VR::release headset image", Category::Runtime),
    ("VR::xrEndFrame", Category::Runtime),
    ("VR::record eyes", Category::Rendering),
    ("VR::record left eye", Category::Rendering),
    ("VR::record right eye", Category::Rendering),
    ("VR::mirror", Category::Rendering),
];

/// Declare what the thread's scopes are doing, once as it starts.
pub(super) fn declare_scopes() {
    for (name, category) in SCOPES {
        profiling::declare(Declaration::Scope {
            name: name.into(),
            category,
        });
    }
}

/// The session's frames, as the profiler is told of them.
#[derive(Default)]
pub(super) struct Report {
    period_ns: u64,
}

impl Report {
    /// The runtime asked for a frame, and shows one every `period_ns`.
    /// `display_unix_ns` gives this one's predicted display time on the
    /// profiler's clock, where the runtime can convert it.
    pub fn asked(
        &mut self,
        period_ns: u64,
        should_render: bool,
        display_unix_ns: impl FnOnce() -> Option<u64>,
    ) {
        if period_ns > 0 && period_ns != self.period_ns {
            self.period_ns = period_ns;
            profiling::declare(Declaration::Stream {
                stream: STREAM.into(),
                budget_ns: period_ns,
            });
        }
        if !profiling::is_profiling_enabled() {
            return;
        }
        let Some(predicted_display_ns) = display_unix_ns() else {
            return;
        };
        profiling::submit_record(profiling::Record::Headset(
            profiling::records::HeadsetFrame {
                t_ns: profiling::now_ns(),
                process_id: std::process::id(),
                predicted_display_ns,
                predicted_period_ns: period_ns,
                should_render,
            },
        ));
    }

    /// A frame submitted to the headset is over. `began` is when the runtime's
    /// pacing wait returned: the wait is idle time, so counting it would make
    /// every frame as long as the display's period.
    pub fn frame_over(&self, began: Instant) {
        profiling::record_frame(STREAM, began.elapsed().as_secs_f32() * 1_000.0);
        // Video memory at this frame, while a recording asks for it.
        engine_backend::services::vram_capture::sample_frame();
    }
}
