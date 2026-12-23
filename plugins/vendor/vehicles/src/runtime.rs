//! What the vehicles plugin registers for a game (and the editor).

use engine_backend::scene::game_hooks::{
    AssetChangedRegistration, AssetLinksChangedRegistration, LevelEndRegistration,
};
use engine_backend::scene::{ClassSpec, ComponentsBuilder};
use pulsar_content::{AssetIdReader, FileAssetId};
use pulsar_world_registry::System;
use pulsar_world_registry::systems::COMPONENTS;
use vehicles_assets::{
    Document, ENGINE_EXTENSION, EngineFile, VEHICLE_EXTENSION, VehicleFile, WHEEL_EXTENSION,
    WheelFile,
};
use vehicles_component::{
    MEMBERS, VehicleComponent, VehicleWheelComponent, files, session, settings,
};

/// Vehicles hear this frame's player and scripts, and physics steps them.
const DRIVE: System = System::new("pulsar.vehicles.drive", session::drive)
    .after(&["pulsar.input.devices", COMPONENTS])
    .before(&["pulsar.physics.step"]);

/// A file's own id and what it names, for the cook.
macro_rules! id_reader {
    ($p:ident, $kind:literal, $extension:expr, $file:ty) => {
        $p.add(AssetIdReader {
            origin: $p.origin(),
            kind: $kind,
            extension: $extension,
            read: |bytes| {
                let text = std::str::from_utf8(bytes).map_err(|error| error.to_string())?;
                let file = <$file>::load(text).map_err(|error| error.to_string())?;
                Ok(FileAssetId {
                    id: file.id.clone(),
                    references: file.references(),
                    ..FileAssetId::default()
                })
            },
        })
    };
}

pub(crate) fn build(p: &mut pulsar_plugins::PluginBuilder) {
    p.components()
        .class::<VehicleComponent>(ClassSpec {
            requires: MEMBERS,
            actor: Some(session::actor()),
            systems: &[DRIVE],
            ..ClassSpec::default()
        })
        .class::<VehicleWheelComponent>(ClassSpec::default());
    p.add(LevelEndRegistration {
        origin: p.origin(),
        name: "vehicles.fleet",
        level_ended: session::level_ended,
    });

    // ── Files ───────────────────────────────────────────────────────────────

    p.add(crate::files::provider(p.origin()));
    id_reader!(p, "vehicle_wheel", WHEEL_EXTENSION, WheelFile);
    id_reader!(p, "vehicle_engine", ENGINE_EXTENSION, EngineFile);
    id_reader!(p, "vehicle", VEHICLE_EXTENSION, VehicleFile);
    // A file saved while a level plays is driven at once.
    p.add(AssetChangedRegistration {
        origin: p.origin(),
        name: "vehicles.files",
        on_changed: |_world, path| files::changed(path),
    });
    p.add(AssetLinksChangedRegistration {
        origin: p.origin(),
        name: "vehicles.files",
        relink: |_world| files::moved(),
    });

    p.add(pulsar_settings::project::ProjectSettingsRegistration {
        origin: p.origin(),
        name: "vehicles.simulation",
        register: settings::register,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cook ships what a vehicle names only because its reader says so.
    #[test]
    fn a_vehicle_names_its_wheels_and_engine() {
        let text = include_bytes!("../examples_assets/examples/vehicles/hatchback.vehicle");
        let reader = pulsar_plugins::contributions()
            .into_iter()
            .filter(|summary| summary.origin == pulsar_plugins::origin!())
            .filter(|summary| summary.category == "asset.id_reader")
            .count();
        assert_eq!(reader, 3);
        let file = VehicleFile::load(std::str::from_utf8(text).unwrap()).unwrap();
        let named = file.references();
        for hint in [
            "examples/wheels/road16.vwheel",
            "examples/engines/small_petrol.vengine",
        ] {
            let names = |ways: &Vec<String>| ways.iter().any(|way| way == hint);
            assert!(named.iter().any(names), "{named:?}");
        }
    }

    /// Every registration of the plugin names this root, so it resolves to
    /// the plugin's id.
    #[test]
    fn every_registration_resolves_to_the_plugin() {
        let ours: Vec<_> = pulsar_plugins::contributions()
            .into_iter()
            .filter(|summary| summary.origin == pulsar_plugins::origin!())
            .collect();
        assert!(
            ours.iter()
                .any(|s| s.category == "component.class" && s.label.contains("VehicleComponent")),
            "{ours:?}"
        );
        for summary in &ours {
            assert_eq!(
                pulsar_plugins::plugin_of(summary.origin).map(|plugin| plugin.id.as_str()),
                Some("pulsar.vehicles"),
                "{summary:?}"
            );
        }
    }
}
