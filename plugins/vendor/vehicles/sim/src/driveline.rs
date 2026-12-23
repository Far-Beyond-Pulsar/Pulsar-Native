//! Engine, clutch, gearbox and differentials as one: from the throttle to a
//! torque on every wheel.
//!
//! Interface only (phase V3 builds it): until then no wheel is driven.
//!
//! The driven axles share the gearbox's output through the centre
//! differential, and each axle's wheels its part through the axle's. Every
//! coupling is [`crate::coupling::join`], solved in one fixed order a fixed
//! number of times, so the same input gives the same bits.

use crate::coupling::Side;
use crate::spec::{DriveSpec, VehicleSpec};
use crate::state::{EngineState, GearState};

/// Room to work in, made once: a step allocates nothing.
#[derive(Clone, Debug, Default)]
pub struct Scratch {}

impl Scratch {
    pub fn new(_spec: &VehicleSpec) -> Self {
        Self {}
    }
}

/// What the driveline goes by for a part of a step.
#[derive(Clone, Copy, Debug)]
pub struct Drive<'a> {
    pub spec: &'a VehicleSpec,
    /// The vehicle's [`VehicleSpec::drive`].
    pub drive: &'a DriveSpec,
    /// The pedal, less what traction control takes back, 0 to 1.
    pub throttle: f32,
    pub gear: &'a GearState,
    /// By wheel; its torque is what the ground turns it with. Brakes are not
    /// in it.
    pub wheels: &'a [Side],
    /// Of this part of the step.
    pub seconds: f32,
}

/// What the engine did.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Driven {
    /// [`crate::Readout::throttle`].
    pub throttle: f32,
    /// [`crate::Readout::engine_torque`].
    pub engine_torque: f32,
}

/// Turns the engine for a part of a step and writes each wheel's torque, N m,
/// to `torques`. A wheel on an axle without a share gets 0. An engine turned
/// below its stall speed stalls here.
pub fn advance(
    _drive: &Drive<'_>,
    _engine: &mut EngineState,
    _scratch: &mut Scratch,
    torques: &mut [f32],
) -> Driven {
    torques.fill(0.0);
    Driven::default()
}
