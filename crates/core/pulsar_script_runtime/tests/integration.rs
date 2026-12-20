//! Integration tests combined into one binary.
//!
//! The test files stay beside the crate; this harness links them together
//! instead of building one executable per file.

#[path = "latent.rs"]
mod latent;

#[path = "migration.rs"]
mod migration;

#[path = "phase.rs"]
mod phase;

#[path = "runtime.rs"]
mod runtime;
