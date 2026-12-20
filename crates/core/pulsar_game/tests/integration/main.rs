//! Integration tests combined into one binary.
//!
//! The test modules live in this directory; this harness links them together
//! instead of building one executable per file.

mod component_event_routing;
mod generated_project_compiles;
mod keycodes;
mod multiplayer;
mod session_lifecycle;
