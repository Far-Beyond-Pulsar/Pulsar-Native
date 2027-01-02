//! Render functions of the plugin manager: plugin cards, details and the empty state.

pub mod empty_state;
pub mod plugin_card;
pub mod plugin_details;
mod settings_button;

pub use empty_state::render_empty_state;
pub use plugin_card::render_plugin_item;
pub(crate) use plugin_details::render_external;
pub use plugin_details::{detail_rows, fixed_rows, render_detail_row, DetailRow};
pub(crate) use plugin_details::{render_facts, render_header, render_readme_block};
