//! Timer Nodes
//!
//! Nodes for time-based operations and scheduling in Pulsar blueprints.
//!
//! # Node Category: Timer
//!
//! Provides utilities for delays, intervals, and time queries.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::blueprint;

/// Get the current system time in milliseconds since the Unix epoch.
///
/// # Timer Now
/// Returns the current system time in milliseconds.
#[blueprint(type: crate::NodeTypes::pure, category: "Timer")]
pub fn now() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}
