//! Integration tests combined into one binary.
//!
//! The test files stay beside the crate; this harness links them together
//! instead of building one executable per file.

#[path = "config_test.rs"]
mod config_test;

#[path = "session_test.rs"]
mod session_test;
