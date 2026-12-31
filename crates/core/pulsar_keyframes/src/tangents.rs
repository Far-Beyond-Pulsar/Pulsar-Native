//! Key tangents: how a curve enters and leaves a key.
//!
//! A segment takes its shape from the key it leaves ([`Interp`]): held,
//! straight, eased, or a cubic. A cubic uses the leaving tangent of its first
//! key and the arriving one of its second. [`Interp::Auto`] works them out from
//! the neighbours; [`Interp::User`] and [`Interp::Break`] keep the ones set
//! here, one slope a channel, in value units a second. User keeps the two sides
//! of a key in one line, Break lets them differ.

use serde::{Deserialize, Serialize};

use crate::{Interp, Key, TICKS_PER_SECOND};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tangents {
    /// The slope arriving at the key, a channel each.
    pub arrive: Vec<f64>,
    /// The slope leaving it.
    pub leave: Vec<f64>,
}

impl Tangents {
    /// The slopes after time was scaled so that what took a
    /// second takes `1 / rate` seconds.
    pub fn rated(&mut self, rate: f64) {
        for slope in self.arrive.iter_mut().chain(&mut self.leave) {
            *slope *= rate;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Arrive,
    Leave,
}

impl Interp {
    /// Whether the key keeps the tangents set on it.
    pub fn keeps_tangents(self) -> bool {
        matches!(self, Self::User | Self::Break)
    }
}

/// The Catmull-Rom slope of channel `c` at key `j`, a second; flat at the ends.
fn auto_slope(keys: &[Key], j: usize, c: usize) -> f64 {
    if j == 0 || j + 1 >= keys.len() {
        return 0.0;
    }
    let (p, n) = (&keys[j - 1], &keys[j + 1]);
    match (p.value.channels().get(c), n.value.channels().get(c)) {
        (Some(p0), Some(n0)) if n.t > p.t => {
            (n0 - p0) / (n.t - p.t) as f64 * TICKS_PER_SECOND as f64
        }
        _ => 0.0,
    }
}

/// The slope of channel `c` on `side` of key `j`, a second, as the curve uses
/// it: the key's own when it keeps one, else worked out from its neighbours.
pub fn slope_at(keys: &[Key], j: usize, c: usize, side: Side) -> f64 {
    let key = &keys[j];
    let kept = key
        .tangents
        .as_ref()
        .filter(|_| key.interp.keeps_tangents())
        .and_then(|t| match side {
            Side::Arrive => t.arrive.get(c),
            Side::Leave => t.leave.get(c),
        });
    kept.copied().unwrap_or_else(|| auto_slope(keys, j, c))
}

/// The tangents key `j` of `keys` has now, every channel.
pub(crate) fn tangents_of(keys: &[Key], j: usize) -> Tangents {
    let channels = keys[j].value.channels().len();
    let side = |side| (0..channels).map(|c| slope_at(keys, j, c, side)).collect();
    Tangents {
        arrive: side(Side::Arrive),
        leave: side(Side::Leave),
    }
}
