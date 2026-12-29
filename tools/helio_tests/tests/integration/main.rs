// Each file brings its own `mod support`.
#![allow(clippy::duplicate_mod)]

#[path = "../../../../crates/renderer/helio/crates/helio-frame-api/tests/far_occlusion_port.rs"]
mod far_occlusion_port;
#[path = "../../../../crates/renderer/helio/crates/helio-core/tests/finished_frames.rs"]
mod finished_frames;
#[path = "../../../../crates/renderer/helio/crates/helio-core/tests/leased_buffers.rs"]
mod leased_buffers;
#[path = "../../../../crates/renderer/helio/crates/helio-core/tests/pass_recipe.rs"]
mod pass_recipe;
#[path = "../../../../crates/renderer/helio/crates/helio-core/tests/port_bindings.rs"]
mod port_bindings;
