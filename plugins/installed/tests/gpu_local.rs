//! Integration tests combined into one binary.
//!
//! The test files stay beside the crate; this harness links them together
//! instead of building one executable per file.

#[path = "light_evaluate_parity.rs"]
mod light_evaluate_parity;

#[path = "pipeline_build_async.rs"]
mod pipeline_build_async;

#[path = "plugin_pass_lists.rs"]
mod plugin_pass_lists;
