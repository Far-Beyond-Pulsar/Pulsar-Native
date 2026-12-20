//! Integration tests combined into one binary.
//!
//! The test files stay beside the crate; this harness links them together
//! instead of building one executable per file.

#[path = "blueprint_compile.rs"]
mod blueprint_compile;

#[path = "cooked_level.rs"]
mod cooked_level;

#[path = "typescript_compile.rs"]
mod typescript_compile;
