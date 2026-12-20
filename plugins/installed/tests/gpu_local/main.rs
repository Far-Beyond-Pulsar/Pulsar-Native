//! Integration tests combined into one binary.
//!
//! The test modules live in this directory; this harness links them together
//! instead of building one executable per file.

mod light_evaluate_parity;
mod pipeline_build_async;
mod plugin_pass_lists;
