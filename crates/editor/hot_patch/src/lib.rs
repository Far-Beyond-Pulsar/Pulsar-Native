//! Changing the code of a game Build & Run started, while it runs.
//!
//! `docs/public/docs/engine-dev/building/hot-reload.md` has the whole of it: what can be patched and what
//! needs a new start, how a patch is built and loaded, what was measured, and
//! what is not done.
//!
//! - [`changes`] compares two versions of the game's source: only the bodies of
//!   functions can be patched (`source_changes`, which `tools/live_edit` uses for
//!   the engine's own crates).
//! - [`Program`] builds a patch from the newly compiled crate.
//! - [`Listener`] and [`Game`] are the running game's end of the line.
//! - [`Session`] puts them together: it follows the source and says what became
//!   of each edit.

#![cfg_attr(test, expect(clippy::disallowed_methods))]

pub mod changes;
mod compile;
mod game;
mod objects;
mod patch;
mod session;
mod stand_ins;
mod symbols;

use std::path::Path;

pub use compile::{Build, CompileError, Compiled};
pub use game::{Game, Listener};
pub use patch::Program;
pub use session::{Outcome, Session, Watched};

/// Why there is no patch. Each is answered by a new start of the game, which
/// keeps its state.
#[derive(Debug, thiserror::Error)]
pub enum PatchError {
    #[error("{0}")]
    File(String),
    /// The program was linked without something the new code uses.
    #[error("the running game was built without {}", .0.join(", "))]
    Missing(Vec<String>),
    #[error("the changed code uses the engine's thread local `{0}`")]
    ThreadLocal(String),
    #[error("`{0}` and `{1}` were one function in the running game")]
    Merged(String, String),
    #[error("the changed code could not be linked: {0}")]
    Link(String),
    #[error("this machine's processor is not supported")]
    Unsupported,
}

impl PatchError {
    fn file(path: &Path, error: impl std::fmt::Display) -> Self {
        Self::File(format!("{}: {error}", path.display()))
    }
}
