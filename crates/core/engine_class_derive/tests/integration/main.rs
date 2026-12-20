//! Integration tests combined into one binary.
//!
//! The test modules live in this directory; this harness links them together
//! instead of building one executable per file.

mod component_instances;
mod gpu_boundary;
mod gpu_mirror_derive;
mod scene_store_delegation;
