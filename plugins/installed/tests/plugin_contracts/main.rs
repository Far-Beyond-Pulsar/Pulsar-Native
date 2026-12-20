//! Integration tests combined into one binary.
//!
//! The test modules live in this directory; this harness links them together
//! instead of building one executable per file.

mod api_statics;
mod component_event_sources;
mod editor_markers;
mod installed_set;
mod linked_editors;
mod regenerate_player_character_graph;
mod skeletal_component_property_editors;
