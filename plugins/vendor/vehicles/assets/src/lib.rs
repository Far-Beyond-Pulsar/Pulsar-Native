//! The plugin's three files and what they make together.
//!
//! | File | What |
//! |---|---|
//! | `.vwheel` ([`WheelFile`]) | a wheel: its size, its tire, what it makes of each surface, its mesh |
//! | `.vengine` ([`EngineFile`]) | an engine with its clutch and gearbox, and its sound |
//! | `.vehicle` ([`VehicleFile`]) | a vehicle: mass, shapes, axles with their springs and wheels, steering, brakes, air, seats |
//!
//! All are JSON with a `version` and an `id`. Fields this build does not know
//! are written back, and a newer version is refused. Loading changes nothing;
//! `repair` replaces what cannot be simulated and says what, and `validate`
//! says what is wrong. The units are in [`units`].
//!
//! Files name each other, and other plugins' files, by reference; none holds a
//! mesh, a sound or a material. [`resolve`] makes a [`resolved::ResolvedVehicle`]
//! of a `.vehicle` with everything it names read: the simulation's own
//! [`vehicles_sim::VehicleSpec`], and beside it what the simulation has no use
//! for.

pub mod document;
pub mod engine;
mod resolve;
pub mod resolved;
pub mod units;
mod validate;
pub mod vehicle;
pub mod wheel;

pub use document::{Document, Finding, LoadError, Reference, Repair, Severity, VERSION};
pub use engine::EngineFile;
pub use resolve::{resolve, Files, Overrides, ResolveError, Resolved};
pub use validate::validate_vehicle;
pub use vehicle::VehicleFile;
pub use wheel::WheelFile;

pub const WHEEL_EXTENSION: &str = "vwheel";
pub const ENGINE_EXTENSION: &str = "vengine";
pub const VEHICLE_EXTENSION: &str = "vehicle";
