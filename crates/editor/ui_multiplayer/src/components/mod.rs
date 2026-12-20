//! Render functions of the multiplayer window: the connection form, the
//! session view and the chat.

mod chat;
mod common;
mod connection_form;
mod session_view;

pub use connection_form::render_connection_form;
pub use session_view::render_session;
