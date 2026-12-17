//! Multiplayer UI
//!
//! Real-time collaboration and multiplayer features

mod chat;
mod components;
mod connection;
mod diff;
mod diff_viewer;
mod file_sync;
mod handlers;
pub mod net;
mod peer_state;
mod presence;
mod scene_share;
pub mod screen;
mod session_events;
mod session_logic;
mod sync_protocol;
mod utils;

// Re-export main types
pub use diff::*;
pub use diff_viewer::{DiffFileEntry, DiffViewer};
pub use screen::MultiplayerWindow;
pub use utils::types::*;
