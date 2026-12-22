//! Core runtime primitives: event buffer with reader and writer, task pool, tick mode, and
//! the clock and game time.

#![cfg_attr(not(test), warn(clippy::unwrap_used))]
#![warn(clippy::undocumented_unsafe_blocks)]

pub mod event;
// No threads in a browser: its pool runs on the event loop instead.
#[cfg_attr(target_arch = "wasm32", path = "task_web.rs")]
pub mod task;
pub mod tick;
pub mod time;

pub use event::{EventBuffer, EventReader, EventWriter};
pub use task::TaskPool;
pub use tick::TickMode;
pub use time::{Clock, GameTime};
