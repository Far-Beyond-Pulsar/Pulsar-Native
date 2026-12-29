#![expect(clippy::disallowed_methods)]

#[path = "../common/blueprint_game.rs"]
mod blueprint_game;
#[path = "../common/session.rs"]
mod session;
#[path = "../common/widget_nodes.rs"]
mod widget_nodes;

// Beside the installed plugins this links the fixture plugins, and `npcs` has the frame's time it is
// given (`integration` has tests that take all they need): neither belongs in `integration`.
mod catalog;
mod contracts;
mod disabled_plugin_events;
mod foliage_settings;
mod gameplay_defaults;
mod languages;
mod lifecycle;
mod npcs;
mod script_natives_plugins;
mod texture_option_defaults;
mod traits;
mod typescript_language;
mod ui_widgets;
mod voxel_planet_settings;
mod widget_calls_absent;
