//! How two sides share a torque.
//!
//! Interface only (phase V3 builds it): until then every differential is open.

use crate::spec::Differential;

/// The most torque a differential moves from its faster side to its slower
/// one while `torque` N m comes in ([`crate::coupling::join`]'s limit), N m:
/// 0 when open, infinite when locked. `torque` is positive while the engine
/// drives and negative while it brakes.
pub fn limit(_differential: &Differential, _torque: f32) -> f32 {
    0.0
}
