//! Keys on a timeline: what a value is at which time, and the curve between.
//!
//! An asset with keyed tracks (a sequence, a widget's animations) says what
//! each track drives and when it plays. The keys of a track are the same
//! everywhere, so they live here: their file format, [`evaluate`], their
//! tangents and the edits an editor makes ([`set_key`], [`move_keys`],
//! [`set_interp`], [`set_tangent`]). A list of keys is a sorted `Vec<Key>` with
//! at most one key at a time; every edit keeps it so.
//!
//! Time is in [ticks](TICKS_PER_SECOND), so changing the display rate moves no
//! key.

mod edit;
mod eval;
mod tangents;
mod value;

use serde::{Deserialize, Serialize};

pub use edit::{move_keys, set_interp, set_key, set_tangent};
pub use eval::evaluate;
pub use tangents::{Side, Tangents, slope_at};
pub use value::Value;

/// Divisible by 24, 25, 30, 48, 50, 60, 100 and 120 frames a second.
pub const TICKS_PER_SECOND: i64 = 48_000;

/// A time or length in ticks.
pub type Tick = i64;
/// Identifies a key within its asset.
pub type Id = u32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Interp {
    Step,
    Linear,
    /// Smooth through the key.
    #[default]
    Auto,
    /// Flat tangents.
    Ease,
    /// Starts slow and arrives at full speed.
    EaseIn,
    /// Leaves at full speed and settles.
    EaseOut,
    /// [`Interp::EaseIn`], first drawing back a little.
    BackIn,
    /// [`Interp::EaseOut`], going a little past the key and back to it.
    BackOut,
    /// A cubic with tangents set by hand, both sides in one line.
    User,
    /// A cubic with tangents set by hand, each side its own.
    Break,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Key {
    pub id: Id,
    pub t: Tick,
    pub value: Value,
    /// Shape of the segment leaving this key.
    #[serde(default)]
    pub interp: Interp,
    /// The tangents of a [`Interp::User`] or [`Interp::Break`] key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tangents: Option<Box<Tangents>>,
}

/// `t` on the grid of frames `frame` ticks long.
pub fn nearest_frame(t: Tick, frame: Tick) -> Tick {
    (t + frame / 2).div_euclid(frame) * frame
}

pub fn seconds_to_ticks(seconds: f64) -> Tick {
    (seconds * TICKS_PER_SECOND as f64).round() as Tick
}

pub fn ticks_to_seconds(ticks: Tick) -> f64 {
    ticks as f64 / TICKS_PER_SECOND as f64
}
