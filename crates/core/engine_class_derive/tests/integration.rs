//! Integration tests combined into one binary.
//!
//! The test files stay beside the crate; this harness links them together
//! instead of building one executable per file.

#[path = "component_instances.rs"]
mod component_instances;

#[path = "gpu_boundary.rs"]
mod gpu_boundary;

#[path = "gpu_mirror_derive.rs"]
mod gpu_mirror_derive;

#[path = "scene_store_delegation.rs"]
mod scene_store_delegation;
