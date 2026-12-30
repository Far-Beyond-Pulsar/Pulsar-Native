//! What a packaged game gets of a level with foliage: the plants' meshes, the
//! materials set on the plants and the ones the meshes have themselves.

use crate::common::blueprint_game::{package_loose, write};
use crate::common::session::session;

use std::path::Path;
use std::time::{Duration, SystemTime};

use helio_foliage_api::{StoredFoliage, StoredType};
use installed_plugins::meshes_plugin::meshes_component::mesh_cache;
use serde_json::json;

const LEAF: &str = "trees/leaf.mat";
const BARK: &str = "trees/bark.mat";

/// A cube whose first slot has the material `LEAF`.
fn tree() -> Vec<u8> {
    let cube = include_bytes!("../../../vendor/meshes/component/primitives/SM_Cube.mesh");
    let (mut asset, id) = mesh_cache::decode_asset(cube).unwrap();
    asset.material_slots = vec![mesh_cache::MeshMaterialSlot {
        name: "leaf".into(),
        material_asset: LEAF.into(),
        ..Default::default()
    }];
    mesh_cache::encode_asset(&asset, id)
}

/// Write a file as it was an hour ago, which a later package need not read.
fn write_old(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
    let file = std::fs::File::options().write(true).open(path).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(3600))
        .unwrap();
}

#[test]
fn a_packaged_level_has_its_foliage() {
    let _session = session();
    let (project, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let root = project.path();
    write(
        &root.join("Pulsar.toml"),
        "[project]\nname = \"Wood\"\nengine_version = \"nightly\"\n",
    );
    write(
        &root.join("Pulsar/project.json"),
        r#"{ "startup_level": "scene/a.level" }"#,
    );
    let bark = json!({ "slots": [{ "name": "leaf", "material_asset": BARK }] });
    let plants = StoredFoliage {
        cell_edge: 16.0,
        types: vec![StoredType {
            mesh: "trees/oak.mesh".into(),
            materials: bark.to_string(),
            ..StoredType::default()
        }],
        ..StoredFoliage::default()
    };
    write_old(&root.join("forest/wood.foliage"), &plants.encode());
    write_old(&root.join("trees/oak.mesh"), &tree());
    write_old(&root.join("trees/unused.mesh"), &tree());
    write(&root.join(LEAF), "{}");
    write(&root.join(BARK), "{}");
    let level = json!({
        "version": "2.2", "metadata": {}, "world_settings": { "pipeline_version": 1 },
        "objects": [{
            "id": "wood", "name": "wood", "object_type": "Empty", "parent": null, "visible": true, "locked": false, "props": {},
            "transform": { "position": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0] }
        }],
        "components": { "wood": [{
            "class_name": "FoliageVolume", "enabled": true,
            "data": { "file": "forest/wood.foliage", "enabled": true }
        }] }
    });
    write(&root.join("scene/a.level"), &level.to_string());

    // The second one does not read the files that did not change.
    for turn in ["first", "second"] {
        let out = out.path().join(turn);
        package_loose(root, &out);
        let ships = |asset: &str| out.join("Content/assets").join(asset).exists();
        for asset in ["forest/wood.foliage", "trees/oak.mesh", LEAF, BARK] {
            assert!(ships(asset), "{turn}: {asset} does not ship");
        }
        assert!(!ships("trees/unused.mesh"), "{turn}");
    }
}
