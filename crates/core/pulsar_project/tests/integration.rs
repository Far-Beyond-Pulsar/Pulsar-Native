//! Integration tests combined into one binary.
//!
//! The test files stay beside the crate; this harness links them together
//! instead of building one executable per file.

#[path = "real_engine.rs"]
mod real_engine;

#[path = "sync.rs"]
mod sync;
