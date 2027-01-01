//! The same presets in a project without the atmosphere and fog plugins: the
//! graphs build and draw on the frame's stand-ins. Its own test binary, since
//! the plugin set is process-wide.

#![expect(clippy::disallowed_methods)]

use installed_plugins as _;

mod common;

#[test]
fn every_quality_preset_draws_a_frame_without_the_sky_and_fog_plugins() {
    common::preset_sweep::draw_every_preset(&["pulsar.sky", "pulsar.fog"]);
}
