//! Integration tests combined into one binary.
//!
//! The test files stay beside the crate; this harness links them together
//! instead of building one executable per file.

#[path = "api_statics.rs"]
mod api_statics;

#[path = "component_event_sources.rs"]
mod component_event_sources;

#[path = "editor_markers.rs"]
mod editor_markers;

#[path = "installed_set.rs"]
mod installed_set;

#[path = "linked_editors.rs"]
mod linked_editors;

#[path = "regenerate_player_character_graph.rs"]
mod regenerate_player_character_graph;

#[path = "skeletal_component_property_editors.rs"]
mod skeletal_component_property_editors;
