//! Multi-user status bar indicator with profile picture display
#![cfg_attr(not(test), warn(clippy::unwrap_used))]

mod components;
mod screen;
mod utils;
mod watch;

pub use components::summary::{SessionSummary, Tone, session_summary};
pub use watch::watch_session;

pub use screen::{AvatarCache, fetch_avatar_image, render_status_bar_indicator};
