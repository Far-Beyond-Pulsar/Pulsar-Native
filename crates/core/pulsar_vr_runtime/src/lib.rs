//! The headset, for anything in the engine, an editor or a plugin that puts
//! the user in a level.
//!
//! OpenXR has to take part in making the GPU, so a headset can only be used by
//! a process whose GPU was made through it. The host gives its window system
//! [`gpu_factory`]: when a VR runtime is running at startup and has a headset,
//! the engine's one device is made through it. A runtime started later is
//! noticed ([`status`]) and needs a restart. A lost GPU is replaced through
//! OpenXR too, so a host can enter VR again once its renderer has moved to
//! the new one ([`ready_to_draw`]).
//!
//! | Module | What |
//! |---|---|
//! | `boot` | Making the GPU through OpenXR |
//! | `watch` | Noticing VR runtimes starting and stopping |
//! | [`rig`] | Where the room the user stands in is in the level |
//! | `session` | The headset's frame loop: tracking, both eyes, the overlay |
//! | `shared` | What the session and the editor tell each other |
//!
//! The session draws each eye with its own engine renderer of the level, and
//! reads the controllers. What they mean for panels and objects is the
//! editor's (`ui_vr`), which reads [`tracking`] and [`take_actions`] and
//! publishes what to draw with [`set_overlay`].

mod boot;
pub mod rig;
mod session;
mod shared;
mod watch;

pub use boot::{gpu_factory, GpuFactory};
pub use session::{start, stop, SessionSetup};

/// Whether `viewport` has a renderer on the GPU VR draws with: after a lost
/// GPU, only once it has been built again on the replacement. `None` when it
/// cannot be asked just now, being busy drawing: not an answer either way.
pub fn ready_to_draw(
    viewport: &std::sync::Mutex<engine_backend::services::gpu_renderer::GpuRenderer>,
) -> Option<bool> {
    let Some(booted) = boot::booted().filter(|booted| !booted.lost()) else {
        return Some(false);
    };
    viewport
        .try_lock()
        .ok()
        .map(|viewport| viewport.draws_on(&booted.device))
}
pub use shared::{set_handedness, set_overlay, take_actions, tracking, Tracking};

/// Where headset support stands, for a button to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// No VR runtime is running: nothing to offer.
    NoRuntime,
    /// This process started with a graphics API other than Vulkan, which a
    /// headset needs. `chosen`: the setting allows Vulkan now, so a restart
    /// is all that is left.
    NeedsVulkan { chosen: bool },
    /// A VR runtime is running, but this process's GPU was not made through
    /// it: a restart may give VR. `why` says what stopped it at startup, if
    /// it was tried.
    NeedsRestart { why: Option<String> },
    /// The GPU made through OpenXR was lost (a driver fault) and none has
    /// been made through it since: until one is, VR cannot be entered.
    DeviceLost,
    /// The headset can be entered.
    Ready { headset: String },
    /// A session is starting or drawing.
    Running {
        headset: String,
        /// The headset is on the user's head and shows our frames.
        worn: bool,
    },
    /// The last session ended with an error; another may be started.
    Failed { headset: String, why: String },
}

/// Where headset support stands now. Cheap; safe to call every UI frame.
pub fn status() -> Status {
    watch::ensure_watching();
    let Some(booted) = boot::booted() else {
        return if !watch::runtime_running() {
            Status::NoRuntime
        } else if boot::started_without_vulkan() {
            Status::NeedsVulkan {
                chosen: boot::vulkan_chosen(),
            }
        } else {
            Status::NeedsRestart {
                why: boot::failure(),
            }
        };
    };
    if booted.lost() {
        return Status::DeviceLost;
    }
    let headset = booted.headset.clone();
    match session::state() {
        session::State::Idle => Status::Ready { headset },
        session::State::Running { worn } => Status::Running { headset, worn },
        session::State::Failed(why) => Status::Failed { headset, why },
    }
}
