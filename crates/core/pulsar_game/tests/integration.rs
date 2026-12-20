//! Integration tests combined into one binary.
//!
//! The test files stay beside the crate; this harness links them together
//! instead of building one executable per file.

#[path = "component_event_routing.rs"]
mod component_event_routing;

#[path = "generated_project_compiles.rs"]
mod generated_project_compiles;

#[path = "keycodes.rs"]
mod keycodes;

#[path = "multiplayer.rs"]
mod multiplayer;

#[path = "session_lifecycle.rs"]
mod session_lifecycle;
