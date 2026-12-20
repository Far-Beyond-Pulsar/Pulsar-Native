//! Integration tests combined into one binary.
//!
//! The test files stay beside the crate; this harness links them together
//! instead of building one executable per file.

#[path = "architecture.rs"]
mod architecture;

#[path = "ledger.rs"]
mod ledger;
