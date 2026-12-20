//! Integration tests combined into one binary.
//!
//! The test files stay beside the crate; this harness links them together
//! instead of building one executable per file.

#[path = "game_sim.rs"]
mod game_sim;

#[path = "net_sim.rs"]
mod net_sim;
