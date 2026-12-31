//! Conversion Nodes (Extended)
//!
//! Nodes for type conversions beyond the basics in Pulsar blueprints.
//!
//! # Node Category: Conversion
//!
//! Provides utilities for converting between strings, numbers, and bytes.

use crate::blueprint;

/// Convert a string to an integer (simple version, returns 0 on error).
///
/// # Inputs
/// - `s`: The string to convert
///
/// # Returns
/// The integer value, or 0 if parsing fails.
///
/// # Conversion Parse Int
/// Converts a string to an integer (returns 0 on error).
#[blueprint(type: crate::NodeTypes::pure, category: "Conversion")]
pub fn parse_int(s: String) -> i64 {
    s.parse().unwrap_or(0)
}
