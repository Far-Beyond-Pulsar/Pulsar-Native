//! Integration tests combined into one binary.
//!
//! The test files stay beside the crate; this harness links them together
//! instead of building one executable per file.

#[path = "renderer_mailbox_scene_boundary.rs"]
mod renderer_mailbox_scene_boundary;

#[path = "script_ref_survival.rs"]
mod script_ref_survival;

#[path = "texture_resize.rs"]
mod texture_resize;

#[path = "transform_motion_gate.rs"]
mod transform_motion_gate;

#[path = "world_store_regressions.rs"]
mod world_store_regressions;
