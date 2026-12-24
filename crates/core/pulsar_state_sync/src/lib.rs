//! Hot-state replication: the part of scene replication that runs every tick.
//!
//! This crate knows no editor, no scene, no transport and no GPUI. A host (a
//! game server, a game client, the level editor's net thread) feeds it
//! *states* (a fixed number of numeric lanes per entity: a transform, a
//! light's intensity, anything that may be quantised) and carries the
//! datagrams it produces on any lossy channel. Structural and exact data
//! (spawn, despawn, property sets that must not lose a bit) are not its job:
//! they stay on the reliable ordered path of the layer above.
//!
//! A state is `schema.len()` integer lanes, each `round(value / step)`; a lane
//! with `wrap` is cyclic (angles). Two sides holding the same lanes hold
//! bit-identical values.
//!
//! There are two ways to carry them, for two shapes of session:
//!
//! * [`cells`]: a game server and many players. The world is split into
//!   segments of a grid, each published lock-free and encoded once for
//!   everyone; a player costs what is near it.
//! * [`Endpoint`] ([`StateSender`] and [`StateReceiver`]): a few peers that
//!   each send what they change (shared editing). Any key, no positions.
//!   Every frame carries what still differs from what the peer acknowledged,
//!   so a lost frame is repaired by the next with no retransmit queue, and a
//!   receiver never applies an older state of an entity over a newer one.
//!   A frame costs O(entities that differ) and keeps to a byte limit; what
//!   does not fit goes first the next time.
//!
//! For the side that shows the states:
//!
//! * [`Interp`]: interpolation by time (the editor). [`TickInterp`]: by server
//!   tick, with a steered render tick, capped extrapolation and exact settling.
//! * [`Predictor`] + [`Simulation`]: prediction of what the player controls,
//!   replay on a server correction, a decaying visual error, snap on teleport,
//!   bounded input history.
//!
//! Everything is bounded, and every count read off the wire is checked before
//! it sizes anything: no input makes a decoder panic. Nothing is written to
//! disk.

/// The clock: `std::time`, except in a browser, where reading it panics.
/// Only tests read it today; new code here must not use `std::time` directly.
#[cfg_attr(not(test), allow(unused_imports))]
pub(crate) mod clock {
    #[cfg(not(target_arch = "wasm32"))]
    pub use std::time::Instant;
    #[cfg(target_arch = "wasm32")]
    pub use web_time::Instant;
}

pub mod cells;
mod endpoint;
mod interp;
mod predict;
mod receiver;
mod sender;
mod tick_interp;
mod wire;

pub use endpoint::Endpoint;
pub use interp::{Interp, InterpConfig};
pub use predict::{PredictConfig, PredictStats, Predictor, Simulation};
pub use receiver::{Header, ReceiverStats, StateReceiver};
pub use sender::{SenderStats, StateSender};
pub use tick_interp::{TickInterp, TickInterpConfig};
pub use wire::{DecodeError, Reader, StateKey};

use std::sync::Arc;

/// One numeric lane of an entity's state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lane {
    /// Quantisation step: the lane holds `round(value / step)`.
    pub step: f64,
    /// Cyclic lanes (angles) wrap at this period (same units as the value).
    pub wrap: Option<f64>,
}

impl Lane {
    pub const fn linear(step: f64) -> Self {
        Lane { step, wrap: None }
    }
    pub const fn angle_degrees(step: f64) -> Self {
        Lane {
            step,
            wrap: Some(360.0),
        }
    }
}

/// The lanes of an entity's state and how each is quantised. A schema is a
/// policy: a coarser step is a cheaper field.
#[derive(Clone, Debug, PartialEq)]
pub struct Schema {
    lanes: Vec<Lane>,
    periods: Vec<i64>,
}

/// Most lanes one entity may have (a lane mask is one `u32`).
pub const MAX_LANES: usize = 32;

impl Schema {
    pub fn new(lanes: Vec<Lane>) -> Arc<Self> {
        assert!(
            !lanes.is_empty() && lanes.len() <= MAX_LANES,
            "1..=32 lanes"
        );
        let periods = lanes
            .iter()
            .map(|l| l.wrap.map_or(0, |w| ((w / l.step).round() as i64).max(1)))
            .collect();
        Arc::new(Schema { lanes, periods })
    }

    /// Position (3), rotation in degrees (3), scale (3): the transform every
    /// scene entity has. Steps: ~0.5 mm, ~0.0055 degrees, 1/4096.
    pub fn transform() -> Arc<Self> {
        Self::new(vec![
            Lane::linear(1.0 / 2048.0),
            Lane::linear(1.0 / 2048.0),
            Lane::linear(1.0 / 2048.0),
            Lane::angle_degrees(360.0 / 65536.0),
            Lane::angle_degrees(360.0 / 65536.0),
            Lane::angle_degrees(360.0 / 65536.0),
            Lane::linear(1.0 / 4096.0),
            Lane::linear(1.0 / 4096.0),
            Lane::linear(1.0 / 4096.0),
        ])
    }

    pub fn len(&self) -> usize {
        self.lanes.len()
    }
    pub fn is_empty(&self) -> bool {
        false
    }
    pub fn lane(&self, i: usize) -> Lane {
        self.lanes[i]
    }

    pub fn quantise(&self, lane: usize, v: f64) -> i64 {
        let l = self.lanes[lane];
        let q = if v.is_finite() {
            (v / l.step).round() as i64
        } else {
            0
        };
        match l.wrap {
            Some(_) => q.rem_euclid(self.periods[lane]),
            None => q,
        }
    }

    pub fn dequantise(&self, lane: usize, q: i64) -> f64 {
        q as f64 * self.lanes[lane].step
    }

    /// The signed step from `base` to `new` (the short way round a cyclic lane).
    pub(crate) fn diff(&self, lane: usize, new: i64, base: i64) -> i64 {
        let p = self.periods[lane];
        if p == 0 {
            return new.wrapping_sub(base);
        }
        let mut d = (new - base).rem_euclid(p);
        if d > p / 2 {
            d -= p;
        }
        d
    }

    pub(crate) fn apply(&self, lane: usize, base: i64, d: i64) -> i64 {
        let p = self.periods[lane];
        if p == 0 {
            base.wrapping_add(d)
        } else {
            (base + d).rem_euclid(p)
        }
    }
}
