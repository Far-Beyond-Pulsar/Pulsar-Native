//! Integration tests combined into one binary.
//!
//! The test files stay beside the crate; this harness links them together
//! instead of building one executable per file.

#[path = "intrinsics.rs"]
mod intrinsics;

#[path = "native_coverage.rs"]
mod native_coverage;

#[path = "registry_test.rs"]
mod registry_test;

#[path = "runtime_type_integration_test.rs"]
mod runtime_type_integration_test;

#[path = "script_natives.rs"]
mod script_natives;
