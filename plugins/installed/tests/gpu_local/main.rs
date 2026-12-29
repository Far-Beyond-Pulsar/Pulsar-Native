//! Tests of single passes and small scenes on a device, and the benchmarks and probes that are run by hand.
//! A suite that draws whole engine frames has a program of its own: every frame test leaves memory
//! behind, which `cargo test` only gets back when the program ends.

#![expect(clippy::disallowed_methods)]

#[path = "../common/basin.rs"]
mod basin;
#[path = "../common/blueprint_game.rs"]
mod blueprint_game;
#[path = "../common/graph_passes.rs"]
mod graph_passes;
#[path = "../common/screen.rs"]
mod screen;
#[path = "../common/session.rs"]
mod session;
#[path = "../common/side_by_side.rs"]
mod side_by_side;

mod crowd_frames;
mod fluids_render;
mod light_evaluate_parity;
mod media;
mod npcs_frames;
mod pipeline_build_async;
mod plugin_pass_lists;
mod render_2d;
mod skinned_frames;
mod sun_map_demand;
mod texture_feedback_end_to_end;
mod texture_heavy_level_probe;
mod texture_residency_attribution;
mod tile_residency_probe;
mod traced_effect_shadows;
mod upscaler_bench;
mod vr_stereo_bench;
mod water_sun;
mod zz_clade_ab;
