//! Hot-state replication: the part of scene replication that runs every tick.
//!
//! This crate knows no editor, no scene, no transport and no GPUI. A host (a
//! game server, a game client, the level editor's net thread) feeds it
//! *entity states* (a fixed number of numeric lanes per entity: a transform,
//! a light's intensity, anything a policy allows to be quantised) and carries
//! the datagrams it produces on any lossy channel. Structural and exact data
//! (spawn, despawn, property sets that must not lose a bit) are not its job:
//! they stay on the reliable ordered path of the layer above.
//!
//! # Contract
//!
//! * **Unit of state**: a *key* (`K: StateKey`, a `u64` entity handle in a
//!   game, a string id in the editor) maps to `schema.len()` integer lanes.
//!   A lane is `round(value / step)`; a lane with `wrap` is cyclic (angles).
//!   Two peers holding the same lanes hold bit-identical values.
//! * **Ordering**: frames carry a sequence number. Frames may be lost,
//!   duplicated and reordered; a receiver never applies an older state of an
//!   entity over a newer one (per-entity newest-sequence-wins).
//! * **Reliability**: none per frame. Convergence comes from *redundancy by
//!   construction*: every frame carries every entity that still differs from
//!   what the peer has *acknowledged*, so a lost frame is repaired by the next
//!   one with no retransmit queue.
//! * **Compression**: each entity is delta-coded lane by lane against the last
//!   value the peer acknowledged (zig-zag varints, a lane mask, nothing for an
//!   unchanged lane or entity). With no acknowledged baseline it is coded
//!   against zero.
//! * **Cost**: `set` is O(lanes); a frame is O(entities that differ from the
//!   acked baseline); an idle entity costs nothing, on the wire or per tick.
//!   Hot paths do not allocate once warm (scratch buffers are reused).
//! * **Bounds**: every count read off the wire is checked before it sizes
//!   anything; a frame decodes with no panic for any input.
//! * **Authority and policy** are the caller's: the core replicates what it is
//!   given. `build`'s `allow` closure is the interest/relevance hook (an
//!   entity it refuses stays pending for that peer and is not sent).
//!
//! # Pieces
//!
//! Core (one schema, one direction each):
//!
//! * [`StateSender`] / [`StateReceiver`], paired as an [`Endpoint`] (acknowledgements
//!   piggybacked on frames). `build_with` takes a [`Select`]: which entities a peer
//!   may be sent and what each is worth. Frames are cut to an exact byte budget and
//!   entities go by *accumulated priority* (a starved entity gains priority every
//!   frame it is left out). `park`/`resume` take an entity out of a peer's interest
//!   without scanning it.
//! * Every state carries the server *tick* it was set at (`set_tick`,
//!   `receive_ticked`): timelines use ticks, not send or arrival times.
//! * [`Interp`]: time-stamped interpolation (kept for the editor). [`TickInterp`]:
//!   interpolation keyed by tick with a steered render tick, capped extrapolation
//!   and exact settling.
//!
//! Game layer (many properties, many peers):
//!
//! * [`Session`]: one peer's datagram stream: several [`GroupSpec`] groups (each its own
//!   [`Schema`], quantisation per lane, [`Reliability`] class), byte-string fields
//!   ([`FieldSender`]: reliable, prefix/suffix delta coded), interest
//!   ([`InterestMap`], [`PeerInterest`], [`Viewer`], [`RelevanceSet`]: radius with
//!   hysteresis, nearest-N cap, always/never sets, owner boost, distance priority), a
//!   token-bucket bandwidth budget per peer, and the input stream of prediction.
//! * [`Predictor`] + [`Simulation`]: client-side prediction, replay on server
//!   correction, exponentially decaying visual error, snap on teleport, bounded input
//!   history.
//! * [`shared`]: the seams for a shared world (SceneDB `SharedWorld`): [`shared::ChangeSource`]
//!   (capture through a coalesced change cursor), [`shared::StateStore`] (apply through
//!   shared writes), [`shared::SpatialSource`] (interest inside `par_for_each`), and the
//!   parallel helpers `par_update_interest`, `par_fan_out`, `par_apply`,
//!   `par_for_each_mut`. No dependency on SceneDB: a host adapts it behind the traits.
//!
//! Everything is bounded: frames, in-flight history (64), per-entity versions (8),
//! field versions (8) and length (4096), inputs (32), pending interest changes (65,536),
//! per-entity interpolation samples (32). Nothing is written to disk.

mod endpoint;
mod fields;
mod interest;
mod interp;
mod predict;
mod receiver;
mod sender;
mod session;
pub mod shared;
mod tick_interp;
mod wire;

pub use endpoint::Endpoint;
pub use fields::{FieldReceiver, FieldSender, FieldStats, FIELD_HISTORY, MAX_FIELD_BYTES};
pub use interest::{
    Candidate, Change, InterestMap, PeerId, PeerInterest, Pos, RelevanceSet, Viewer,
};
pub use interp::{Interp, InterpConfig};
pub use predict::{PredictConfig, PredictStats, Predictor, Simulation};
pub use receiver::{Header, ReceiverStats, StateReceiver};
pub use sender::{Select, SenderStats, StateSender};
pub use session::{GroupSpec, Reliability, Session, SessionConfig, SessionStats};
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
