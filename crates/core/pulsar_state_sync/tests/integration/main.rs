//! Integration tests combined into one binary.
//!
//! The test modules live in this directory; this harness links them together
//! instead of building one executable per file.

#[path = "../common/mod.rs"]
mod common;

mod game_sim;
mod net_sim;
