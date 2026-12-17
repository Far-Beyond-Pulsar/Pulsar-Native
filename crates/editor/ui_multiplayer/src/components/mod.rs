//! Render functions of the multiplayer window: connection form and the session tabs (chat,
//! file sync, presence, session info).

mod chat_tab;
mod connection_form;
mod file_sync_tab;
mod presence_tab;
mod scene_card;
mod session_info;
mod tabs;

pub use connection_form::render_connection_form;
pub use tabs::render_active_session;

pub use scene_card::render_scene_card;
