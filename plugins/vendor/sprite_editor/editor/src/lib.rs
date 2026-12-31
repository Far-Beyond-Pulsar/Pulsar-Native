//! The sprite editor (`pulsar.sprite_editor`): the dock panel that opens
//! `.sprite` assets.
//!
//! - [`provider`]: the file type and the editor registration.
//! - `panel`: the editor entity (canvas input, keys, actions, the menus).
//! - `dock`: the dock workspace; every part of the editor is a panel in it.
//! - `side`: the content of the option panels (tool options, colors and palette,
//!   layers, animation tags, slices, sprite operations).
//! - `timeline`: the cel grid, playback and the preview.
//! - `widgets`: small controls shared by those.
//! - [`assistant`]: what the asset tools need to read and write a sprite.
//! - `cook`: what packaging ships with a sprite.
//!
//! The document, tools, history and the canvas picture live in
//! `sprite_format` and are tested without a window; this crate only wires
//! them to GPUI and to the host's undo history and file layer.

#![cfg_attr(test, expect(clippy::disallowed_methods))]

rust_i18n::i18n!("locales", fallback = "en");

pub mod assistant;
mod canvas;
mod cook;
mod dock;
mod labels;
mod palette;
mod panel;
mod side;
mod timeline;
mod widgets;

pub mod gpu;
pub mod provider;

pub use panel::SpriteEditor;
pub use provider::{SpriteEditorProvider, PROVIDER_ID};
