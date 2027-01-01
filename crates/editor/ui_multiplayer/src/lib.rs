//! The Multiplayer window: the entry point of the project-wide editing session
//! (`project_session`), hosted or joined directly or through a relay server,
//! with the people in it and the relay session's chat.

mod components;
mod relay;
mod screen;
mod session;
mod session_logic;
mod status_bar;
mod utils;

pub use screen::MultiplayerWindow;
pub use session::open_sync_review;
pub use status_bar::status_bar_context;
