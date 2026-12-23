//! The plugin's folder, `plugins/Vehicles/`: the player's actions and their
//! mapping (`input/`) and the example vehicles (`examples/`), served read-only
//! from the files embedded here.

use std::sync::Arc;

use engine_fs::{EmbeddedFile, FolderSource, InGame, MemoryFolder, PluginFolder};

const INPUT: &[EmbeddedFile] = engine_fs::embedded_files!("assets":
    "input/actions/IA_VehicleThrottle.inputaction",
    "input/actions/IA_VehicleBrake.inputaction",
    "input/actions/IA_VehicleSteer.inputaction",
    "input/actions/IA_VehicleHandbrake.inputaction",
    "input/actions/IA_VehicleShiftUp.inputaction",
    "input/actions/IA_VehicleShiftDown.inputaction",
    "input/actions/IA_VehicleReset.inputaction",
    "input/mappings/IMC_Vehicle.inputmap",
);

const EXAMPLES: &[EmbeddedFile] = engine_fs::embedded_files!("examples_assets":
    "examples/vehicles/hatchback.vehicle",
    "examples/vehicles/sports_car.vehicle",
    "examples/vehicles/offroader.vehicle",
    "examples/vehicles/six_wheel_truck.vehicle",
    "examples/vehicles/electric_car.vehicle",
    "examples/wheels/road16.vwheel",
    "examples/wheels/sport18.vwheel",
    "examples/wheels/all_terrain17.vwheel",
    "examples/wheels/low_rolling17.vwheel",
    "examples/wheels/truck22.vwheel",
    "examples/engines/small_petrol.vengine",
    "examples/engines/sport_petrol.vengine",
    "examples/engines/offroad_diesel.vengine",
    "examples/engines/truck_diesel.vengine",
    "examples/engines/electric_motor.vengine",
);

fn open(folder: PluginFolder) -> Arc<dyn FolderSource> {
    Arc::new(MemoryFolder::with_files(
        folder,
        &[INPUT, EXAMPLES].concat(),
    ))
}

/// The plugin's one file provider.
pub(crate) fn provider(origin: &'static str) -> engine_fs::FileProvider {
    engine_fs::FileProvider {
        origin,
        open,
        // A game does not ask the plugin: it serves the packager's snapshot.
        in_game: InGame::Snapshot,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file added to a folder and not to its list would be missing in every
    /// project. (`assets` is the asset crate's folder too.)
    #[test]
    fn every_file_is_served() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let served = [
            ("assets", "input", INPUT),
            ("examples_assets", "examples", EXAMPLES),
        ];
        for (folder, inner, files) in served {
            let mut folders = vec![root.join(folder).join(inner)];
            while let Some(folder_) = folders.pop() {
                for entry in engine_fs::virtual_fs::list_dir(&folder_).unwrap() {
                    let path = folder_.join(&entry.name);
                    if entry.is_dir {
                        folders.push(path);
                        continue;
                    }
                    let inside = path.strip_prefix(root.join(folder)).unwrap();
                    let inside = inside.to_string_lossy().replace('\\', "/");
                    let served = files.iter().any(|file| file.path == inside);
                    assert!(served, "{inside}");
                }
            }
        }
    }
}
