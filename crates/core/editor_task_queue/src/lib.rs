//! The editor's task system: every piece of editor work that is not a single
//! GPUI callback runs here, so it can be listed, logged, audited and stopped.
//! Game/runtime work must never be submitted here; it has its own lifecycle
//! and scheduling requirements. See `docs/public/docs/engine-dev/foundations/editor-tasks.md`.
//!
//! # Ways to run work
//!
//! | Entry point | For | Where it runs |
//! |---|---|---|
//! | [`TaskQueue::submit_async`] | I/O and waiting work | a pool worker, as a future |
//! | [`TaskQueue::submit`] | blocking work (builds, imports) | a pool worker |
//! | [`tracked`] | a future an executor already owns (`cx.spawn`) | that executor |
//! | [`writes::write`] | saves that must land, in order; quit and Build wait | one writer thread |
//! | [`scope`] | work that must run inline (building a tab, first-frame GPU init) | the calling thread |
//!
//! Every one of them creates a task record, runs the work inside the task's
//! tracing span (so `tracing` output is captured per task, see [`log`]),
//! measures how it is being polled, and ends in a terminal status. The
//! watchdog turns "no longer making progress" into a [`Stall`] with a reason
//! and a line in the task's log.
//!
//! Short jobs share a small reserved worker pool. Long jobs use a separate
//! pool so sustained work (builds, thumbnail generation, imports) cannot
//! starve short editor interactions. Starring a queued job raises its
//! scheduling priority within its pool.

/// The clock: `std::time`, except in a browser, where reading it panics.
pub(crate) mod clock {
    #[cfg(not(target_arch = "wasm32"))]
    pub use std::time::{Instant, SystemTime};
    #[cfg(target_arch = "wasm32")]
    pub use web_time::{Instant, SystemTime};
}

mod blocking;
pub mod helio;
mod log;
mod micro;
mod on_drop;
pub mod pools;
mod reveal;
mod services;
pub mod thread_stack;
pub mod threads;
mod timeline;
mod track;
mod ui_watch;
pub mod writes;

pub use blocking::{allow_blocking, blocking_call, blocking_snapshots, BlockingSnapshot};
pub use log::{log_of_task, task_of_event, LogRead, TaskLog, TaskLogLayer, MAX_LOG_LINES};
pub use micro::{micro, micro_snapshots, MicroSnapshot};
pub use on_drop::OnDrop;
pub use reveal::{request_reveal, take_reveal_request};
pub use services::{spawn_service, PersistentTask, ServiceDescription, ServiceHandle};
pub use state::subscribe_status_changes;
pub use survived::{panic_message, report_survived_panic, SURVIVED_PANIC};
pub use threads::{
    current_thread, on_ui_thread, register_current_thread, service_spawner, spawn_named,
    spawn_thread, thread_snapshots, ThreadGuard, ThreadHandle, ThreadRole, ThreadSnapshot,
    ThreadSpec, ThreadState,
};
pub use timeline::{timeline, TimelineRow};
pub use track::{blocking_scope, scope, tracked, TaskOutcome, Tracked};
pub use ui_watch::{
    record_slow_ui_work, set_ui_activity_source, ui_beat, BEAT_EVERY as UI_BEAT_EVERY,
    UNRESPONSIVE_AFTER as UI_UNRESPONSIVE_AFTER,
};

/// Task categories that views list on their own (the Tasks window's
/// Renderers view). The owner of each kind of task uses the const.
pub mod categories {
    /// The engine's render runtimes (`engine_backend::services::render_runtimes`).
    pub const RENDER_RUNTIME: &str = "render.runtime";
}

mod context;
mod queue;
mod queue_wait;
mod shared;
mod state;
mod survived;
mod types;
mod workers;

pub use context::{current, TaskContext};
pub use queue::{global, TaskQueue, WorkerCounts};
pub use queue_wait::{observe_queue_waits, QueueWait};
pub(crate) use shared::{now_ms, Outcome};
pub use types::{
    Stall, StallKind, StallThresholds, TaskActivity, TaskDescription, TaskDuration, TaskId,
    TaskModel, TaskSnapshot, TaskStatus,
};

#[cfg(test)]
mod tests;
