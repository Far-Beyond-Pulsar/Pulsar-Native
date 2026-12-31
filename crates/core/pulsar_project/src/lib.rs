//! Game project generation: the one owner of every file the engine
//! generates in a game project.
//!
//! ```text
//! <project>/
//!   Pulsar.toml              user: name, version, plugins
//!   scripts/<crate>/         user: gameplay crates (engine crates as { workspace = true })
//!   extensions/<plugin>/     user: the project's own plugins ([`local_plugins`])
//!   Cargo.toml               generated, committed: the virtual workspace, every path relative
//!   Cargo.lock               seeded from the engine's, then Cargo's; committed
//!   rust-toolchain.toml      generated, committed: the engine's Rust version, unless the
//!                            project has a toolchain file of its own
//!   .pulsar/sdk/             generated per machine: the engine SDK mirror (sdk)
//!   src/                     user: the game's code
//!   .pulsar/build/code/      generated: the crate that compiles src/
//!   .pulsar/build/game/      generated: the game (library and executable)
//!   .pulsar/build/play/      generated: the Play-In-Editor library
//!   .pulsar/build/editor/    generated: stand-ins for editor crates that plugins name
//!   .pulsar/build/generated.json   what was generated, and its hashes (apply)
//! ```
//!
//! [`sync`] brings all of it up to date: it mirrors the engine SDK
//! ([`sdk`]), reads the project into a [`model::ProjectModel`], renders every
//! generated file in memory ([`render`]), and applies the result against the
//! generation record ([`apply`]). No Cargo file anywhere holds a path
//! outside the project. See `docs/public/docs/engine-dev/building/game-build.md`.

pub mod apply;
pub mod credits;
pub mod descriptor;
pub mod engine_record;
pub mod error;
pub mod external;
pub mod generated;
mod hash;
mod legacy;
pub mod local_plugins;
pub mod model;
pub mod native;
pub mod package_plugins;
pub mod paths;
pub mod render;
pub mod sdk;
mod sync;
mod toml_out;
mod toolchain;

pub use error::SyncError;
pub use model::{has_code, CODE_PACKAGE};
pub use sdk::EngineSdk;
pub use sync::{sync, sync_trusting, sync_with, SyncOptions, SyncReport};
