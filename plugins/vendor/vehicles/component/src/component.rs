//! The vehicle component.

use engine_class_derive::{engine_class, world_component};

/// The class name scripts and level files use.
pub const VEHICLE_CLASS_NAME: &str = "VehicleComponent";

/// The classes a vehicle is built from, placed with it, each its own plugin's:
/// the body physics moves, the mesh that shows it, the source its engine is
/// heard from and the player's input.
pub const MEMBERS: &[&str] = &[
    "RigidBodyComponent",
    "StaticMeshComponent",
    "AudioSourceComponent",
    "PlayerInputComponent",
];

pulsar_world_registry::asset_path_type! {
    /// A vehicle file.
    pub VehicleFilePath, empty = "No vehicle", extensions = ["vehicle"]
}

/// Drives its object's body on wheels, as its vehicle file says.
#[engine_class(category = "Gameplay", clone, debug, default, serialize, deserialize)]
#[category("Vehicle", category_color = "#E0A03A")]
#[serde(default)]
pub struct VehicleComponent {
    /// The vehicle: its axles, wheels, engine and handling.
    #[property(category = "Vehicle")]
    pub vehicle_asset: VehicleFilePath,
}

/// A `World` class; the plugin's root registers it.
#[world_component]
impl VehicleComponent {}
