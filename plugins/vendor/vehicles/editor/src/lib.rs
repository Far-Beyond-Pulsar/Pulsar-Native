//! The vehicles plugin's editors: a file's values, a test that is driven again
//! after every change, and what the change did to it in a sentence.
//!
//! | Module | What |
//! |---|---|
//! | [`common`] | what the editors share: the document, the fields, the asset slots, the test bench, the charts, the 3D view |
//! | [`wheel`] | the Wheel editor (`.vwheel`) |
//! | [`engine`] | the Engine editor (`.vengine`), not built yet |
//! | [`vehicle`] | the Vehicle editor (`.vehicle`), not built yet |
//!
//! Nothing here is a second source of a result: every number comes from
//! `vehicles_sim`, every repair and finding from `vehicles_assets`, and meshes
//! are drawn by the engine's own renderer. It registers nothing itself: the
//! plugin's root crate does (`vehicles_plugin`, feature `editor`).

rust_i18n::i18n!("locales", fallback = "en");

pub mod common;
pub mod engine;
mod provider;
#[cfg(test)]
mod tests;
pub mod vehicle;
pub mod wheel;

pub use provider::{PROVIDER, VehicleFilesProvider};
