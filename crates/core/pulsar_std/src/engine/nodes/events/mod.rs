//! Events Nodes
//!
//! Nodes for event-driven programming and custom events in Pulsar blueprints.
//!
//! # Node Category: Events
//!
//! Provides utilities for emitting and handling custom events.

use crate::{blueprint, exec_output};

// =============================================================================
// Entry Points / Event Definitions
// =============================================================================

/// Main entry point - defines the standard Rust main() function.
///
/// This event node defines the outer main() function. The execution chain
/// connected to the "Body" output pin will become the function body.
/// # Main
/// Defines the default Rust entry point `fn main()`.
#[blueprint(type: NodeTypes::event, category: "Events")]
pub fn main() {
    exec_output!("Body");
}

/// Construct event - shapes the object's components.
///
/// Runs whenever the object is built: placed or loaded in a level, spawned in
/// the game, and in the Blueprint editor's Viewport after a compile.
/// # On Construct
/// Entry point that runs when the object is built.
#[blueprint(type: NodeTypes::event, category: "Events")]
pub fn on_construct() {
    exec_output!("Body");
}

/// Begin Play event - runs when the program/engine starts.
///
/// This is typically used in game/engine contexts as an initialization point.
/// # Begin Play
/// Entry point that executes when the engine starts.
#[blueprint(type: NodeTypes::event, category: "Events")]
pub fn begin_play() {
    exec_output!("Body");
}

/// Retired placeholder for custom event dispatch. It does nothing, and the
/// Blueprint compiler rejects it (`RETIRED_EVENT_NODES`).
///
/// Not offered in the Blueprint palette: engine events are handled
/// and sent with the "On <Event>", "Send <Event> to" and "Broadcast
/// <Event>" nodes, which compile to module subscriptions and the
/// `event::send` / `event::emit` natives on the engine event hub.
/// The old `on_event` and `remove_event_listener` placeholders are gone:
/// a subscription ends when its instance despawns.
///
/// # Emit Event (legacy)
/// Retired no-op, replaced by the Send/Broadcast event nodes.
#[blueprint(type: crate::NodeTypes::fn_, category: "Events")]
pub fn emit_event() {}

// =============================================================================
// Engine Lifecycle Events
// =============================================================================

/// Tick event - runs every frame with a delta-time value.
///
/// Connect the execution chain to "Body" and read the `delta_time` output
/// to access the time (in seconds) since the last frame.
///
/// # On Tick
/// Entry point called every frame. `delta_time` is seconds since last frame.
#[blueprint(type: NodeTypes::event, category: "Events")]
pub fn on_tick(_delta_time: f32) {
    exec_output!("Body");
}

/// End Play event - runs when the object is destroyed or the scene stops.
///
/// Use this to release resources, stop effects, or clean up state.
///
/// # On End Play
/// Entry point called when the owning object is removed from the scene.
#[blueprint(type: NodeTypes::event, category: "Events")]
pub fn on_end_play() {
    exec_output!("Body");
}

/// Return event - runs when an object that left the world is back.
///
/// Level streaming can take a far object out of the world and keep its
/// variables. When the object is back, this runs in place of Begin Play.
/// `away_seconds` is how much game time it was away, to catch up with.
///
/// # On Return
/// Entry point called when the object is back after being away. `away_seconds`
/// is how long it was away.
#[blueprint(type: NodeTypes::event, category: "Events")]
pub fn on_return(_away_seconds: f64) {
    exec_output!("Body");
}

// =============================================================================
// Time Utilities
// =============================================================================

/// Returns the time in seconds elapsed since the last frame.
///
/// This is a pure node; connect its output directly into time-driven logic.
///
/// # Get Delta Time
/// Returns the current frame delta time in seconds.
#[blueprint(type: crate::NodeTypes::pure, category: "Events")]
pub fn get_delta_time() -> f32 {
    // Resolved at runtime by the blueprint executor via engine context.
    0.0
}
