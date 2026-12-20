//! Integration tests combined into one binary.
//!
//! The test modules live in this directory; this harness links them together
//! instead of building one executable per file.

mod intrinsics;
mod native_coverage;
mod registry_test;
mod runtime_type_integration_test;
mod script_natives;
