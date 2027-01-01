//! A frame under each quality preset of each shipped pipeline, with the passes that graph really
//! has: nothing the GPU rejects, and a picture.

#![expect(clippy::disallowed_methods)]

use installed_plugins as _;

mod common;

#[test]
fn every_quality_preset_draws_a_frame_with_every_shipped_pipeline() {
    common::preset_sweep::draw_every_preset(&[]);
}
