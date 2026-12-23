//! How a wheeled vehicle moves: tires, suspension, engine, gearbox,
//! differentials, brakes, steering and assists.
//!
//! The crate knows no engine and no scene. Once per fixed step it is told how
//! the body moves and what lies under each wheel, and answers with impulses on
//! the body:
//!
//! ```
//! use glam::{Mat3, Quat, Vec3};
//! use std::sync::Arc;
//! use vehicles_sim::{BodyMotion, Controls, Step, Vehicle, sample};
//!
//! let mut vehicle = Vehicle::new(Arc::new(sample::hatchback())).unwrap();
//! let body = BodyMotion {
//!     rotation: Quat::IDENTITY,
//!     linear: Vec3::ZERO,
//!     angular: Vec3::ZERO,
//!     mass: vehicle.spec().body.mass,
//!     inverse_inertia: Mat3::from_diagonal(Vec3::splat(1.0 / 1500.0)),
//! };
//! // One probe a wheel: whoever holds the scene casts them.
//! let hits = vehicle.probes(&body).iter().map(|_probe| None).collect::<Vec<_>>();
//! let step = Step { seconds: 1.0 / 60.0, ..Step::default() };
//! let output = vehicle.step(&step, &body, &Controls::default(), &hits);
//! assert_eq!(output.readout.grounded_wheels, 0);
//! ```
//!
//! # Units and axes
//!
//! SI throughout: metres, seconds, kilograms, newtons, newton-metres,
//! radians, radians per second. A field in another unit says so.
//!
//! - **World** axes: +Y up.
//! - **Body** axes: the object's own. A vehicle looks along -Z, +X is its
//!   right, +Y its top. Places on the body are from the object's origin.
//! - Places in the world are given **from the body's centre of mass**, in
//!   world axes, so nothing loses precision far from the world's origin.
//!
//! # What a step may not do
//!
//! Allocate, read a clock, draw random numbers or iterate a hash map: the
//! same calls give the same bits in the same program, and
//! [`Vehicle::state`] is everything one step leaves for the next.
//!
//! # Who writes what
//!
//! [`spec`], [`state`], [`step`], [`coupling`] and [`sample`] are the
//! interfaces; the other modules hold the physics, each behind the functions
//! [`step`] calls.

pub mod aero;
pub mod assist;
pub mod bench;
pub mod brake;
pub mod contact;
pub mod coupling;
pub mod differential;
pub mod driveline;
pub mod engine;
pub mod gearbox;
pub mod sample;
pub mod spec;
pub mod state;
pub mod steer;
pub mod step;
pub mod suspension;
pub mod tire;
pub mod wheel;

pub use spec::{Curve, SpecError, SurfaceIndex, VehicleSpec};
pub use state::{
    BodyImpulse, BodyMotion, Controls, Probe, ProbeHit, ProbeShape, Readout, Selector, Step,
    StepOutput, VehicleState, WheelReadout,
};
pub use step::Vehicle;
