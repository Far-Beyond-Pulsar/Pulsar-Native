//! Build configurations for the editor: the Build button's picker, the
//! configurator window, and the runner that executes a configuration.
//!
//! The data model lives in `engine_state::build_config`; this crate is
//! everything that shows it and acts on it.
//!
//! - [`runner`]: a configuration becomes a [`runner::plan::Plan`] of cargo
//!   commands, which a worker thread runs with live progress and cancellation.
//! - [`picker`]: the searchable dropdown behind the Play button.
//! - [`button`]: the Play split button the global toolbar shows.
//! - [`publisher`]: the publish split button at the toolbar's other end.
//! - [`configurator`]: the window for creating and editing configurations.
//! - [`dashboard`]: the window that opens with each build: its output, its
//!   compiler processes, and CPU and memory use.
//! - [`movie`]: movies rendered by a process of their own, for the editors that
//!   make them.
//! - [`tools`]: the window Build and Play open when something they need is
//!   missing, with what installs it.

#![cfg_attr(test, expect(clippy::disallowed_methods))]

rust_i18n::i18n!("locales", fallback = "en");

pub mod button;
pub mod configurator;
pub mod dashboard;
pub mod device;
pub mod devices;
mod findings;
mod mcp;
pub mod movie;
pub mod picker;
pub mod publisher;
pub mod runner;
mod text;
pub mod tools;

pub use button::play_button;
pub use configurator::BuildConfiguratorWindow;
pub use device::{DevicePicker, device_button};
pub use picker::BuildPicker;
pub use publisher::{PublisherPicker, publish_button};
pub use runner::{
    cancel_build, cancel_play_build, play_build_running, publish_configuration, run_configuration,
    run_for_play, stop_game,
};
pub use tools::show as show_missing_tools;

/// Load the project's build configurations. Call before showing the Build
/// button; safe to repeat.
pub fn init() {
    engine_state::build_config::ensure_loaded();
    std::hint::black_box(configurator::link_anchor());
}
