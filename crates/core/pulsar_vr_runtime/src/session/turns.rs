//! Taking turns at the GPU with the rest of the editor.
//!
//! Two things the editor's own renderers never run into, which a thread of
//! its own must not:
//!
//! - Renderers of one level share its GPU copy, and the editor draws them one
//!   at a time on one thread. The eyes take the same turn.
//! - OpenXR uses the Vulkan queue inside its frame calls, and Vulkan requires
//!   that nothing else does meanwhile. Those calls have the window's submit
//!   permission to themselves, which the viewports and the UI renderer share
//!   to submit and present.
//!
//! Without either, the GPU can fault and the device is lost.

use std::time::{Duration, Instant};

use engine_backend::services::render_runtimes::{self, SubmitGate};

use super::timing::{Part, Timing};

pub(super) struct Turns {
    gate: SubmitGate,
}

impl Turns {
    pub fn new() -> Self {
        Self {
            gate: render_runtimes::global().submit_gate(),
        }
    }

    /// `work`'s result, how long the locks took to get, and how long it ran.
    fn take<T>(&self, alone: bool, work: impl FnOnce() -> T) -> (T, Duration, Duration) {
        let asked = Instant::now();
        let mut waiting = Some(profiling::ProfileScope::new_static(
            "VR::wait for GPU locks",
        ));
        // Always in this order: the drawing turn, then the queue.
        let _drawing = render_runtimes::global().drawing();
        let mut work = Some(work);
        let mut done = None;
        (self.gate)(alone, &mut || {
            drop(waiting.take());
            let waited = asked.elapsed();
            done = work.take().map(|work| {
                let started = Instant::now();
                let result = work();
                (result, waited, started.elapsed())
            });
        });
        done.expect("the submit gate runs its work")
    }

    /// Draw, with no other renderer drawing and the window not reconfiguring.
    pub fn drawing<T>(&self, timing: &mut Timing, work: impl FnOnce() -> T) -> T {
        let (done, waited, took) = self.take(false, work);
        timing.add(Part::Locks, waited);
        timing.add(Part::Eyes, took);
        done
    }

    /// A call in which OpenXR uses the queue.
    pub fn with_queue<T>(&self, timing: &mut Timing, call: impl FnOnce() -> T) -> T {
        let (done, waited, took) = self.take(true, call);
        timing.add(Part::Locks, waited);
        timing.add(Part::Runtime, took);
        done
    }
}
