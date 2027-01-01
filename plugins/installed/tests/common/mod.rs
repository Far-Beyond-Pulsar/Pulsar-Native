//! What the tests and the regression examples share.

// Every program has the whole module and uses its own part of it, so this is not `expect`.
#![allow(dead_code)]
#![expect(clippy::disallowed_methods)]

pub mod basin;
pub mod blueprint_game;
pub mod clade_plant;
pub mod graph_passes;
pub mod impostor_scene;
pub mod material_graphs;
pub mod pictures;
pub mod preset_sweep;
pub mod regress_target;
pub mod sample_play;
pub mod screen;
pub mod session;
pub mod settled_frames;
pub mod shared_world;
pub mod widget_nodes;
