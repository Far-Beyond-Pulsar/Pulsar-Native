//! The plugin's three files and what they make together.
//!
//! | File | What |
//! |---|---|
//! | `.vwheel` | a wheel: its size, its tire, what it makes of each surface, its mesh |
//! | `.vengine` | an engine with its clutch and gearbox, and its sound |
//! | `.vehicle` | a vehicle: mass, shapes, axles with their springs and wheels, steering, brakes, air, seats |
//!
//! Files name each other, and other plugins' files, by reference; none holds a
//! mesh, a sound or a material. [`resolved::ResolvedVehicle`] is a `.vehicle`
//! with everything it names read: the simulation's own
//! [`vehicles_sim::VehicleSpec`], and beside it what the simulation has no use
//! for.
//!
//! The files themselves are phase V4's: reading, repairing, checking and
//! resolving them.

pub mod resolved;

pub const WHEEL_EXTENSION: &str = "vwheel";
pub const ENGINE_EXTENSION: &str = "vengine";
pub const VEHICLE_EXTENSION: &str = "vehicle";
