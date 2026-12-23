//! Vehicles (`pulsar.vehicles`): the component crate.
//!
//! - [`component`]: what a level holds and a script drives.
//! - [`driver`]: `vehicles_sim` inside the physics steps, for every vehicle
//!   of a session.
//!
//! Bodies, colliders and rays are physics' (`physics_api`), meshes the meshes
//! plugin's, sounds audio's and actions input's: this crate only tells them
//! what a vehicle does. The plugin's root crate (`vehicles_plugin`) registers
//! what is here.

pub mod component;
pub mod driver;

pub use component::{MEMBERS, VEHICLE_CLASS_NAME, VehicleComponent, VehicleFilePath};
