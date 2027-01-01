//! The keyboard shortcuts window and the per-project keybinding overrides.
//!
//! See `docs/public/docs/engine-dev/editor/keybindings.md`.

#![cfg_attr(test, expect(clippy::disallowed_methods))]

rust_i18n::i18n!("locales", fallback = "en");

mod components;
mod handlers;
mod screen;
mod tools;
pub mod utils;

pub use screen::KeybindingsWindow;
pub use utils::store::{ProjectKeybindings, apply_project_keybindings, read_project_keybindings};

#[cfg(test)]
mod tests;
