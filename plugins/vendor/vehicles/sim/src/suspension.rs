//! Springs, dampers, bump stops and anti-roll bars.
//!
//! Interface only (phase V2 builds it): until then nothing carries the body.

use crate::contact::Contact;
use crate::spec::{SuspensionSpec, VehicleSpec};
use crate::state::{BodyMotion, Step};

/// What a wheel's spring does during a step.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Strut {
    /// What presses the wheel on the ground along the ground's normal, N,
    /// never negative.
    pub load: f32,
    /// How fast it is being compressed at the start of the step, m/s.
    pub speed: f32,
}

/// Solves every wheel's spring for its force at the end of the step, so that
/// no spring is too stiff for the step. All at once: an anti-roll bar joins
/// the wheels of an axle. `out` has one entry a wheel; one in the air gets
/// [`Strut::default`].
pub fn solve(
    _spec: &VehicleSpec,
    _body: &BodyMotion,
    _step: &Step,
    _contacts: &[Option<Contact>],
    out: &mut [Strut],
) {
    out.fill(Strut::default());
}

/// The compression of a wheel in the air `seconds` later: it falls to full
/// droop. Only for show; a wheel has no weight of its own.
pub fn fall(_spring: &SuspensionSpec, compression: f32, _seconds: f32) -> f32 {
    compression
}
