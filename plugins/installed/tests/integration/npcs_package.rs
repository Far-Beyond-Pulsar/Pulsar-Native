//! What a packaged game gets of a level with NPCs: the navmesh, the behavior
//! and the ones it runs, their graphs compiled, and the navigation types.

use crate::common::session::session;

use std::path::Path;

use installed_plugins as _;
use serde_json::json;

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

const READY_MADE: &str = "plugins/NPCs/behaviors/Guard.behavior";

#[test]
fn a_packaged_level_has_everything_its_npcs_need() {
    let _session = session();
    let (project, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let root = project.path();
    write(
        &root.join("Pulsar.toml"),
        "[project]\nname = \"Guards\"\nengine_version = \"nightly\"\n",
    );
    write(
        &root.join("Pulsar/project.json"),
        r#"{ "startup_level": "scene/a.level" }"#,
    );
    write(
        &root.join("ai/guard.behavior"),
        include_str!("../../../vendor/npcs/examples/guard.behavior"),
    );
    let boss = json!({ "version": 1, "root": "a", "nodes": { "a": { "kind": "run_behavior", "settings": { "behavior": "ai/guard.behavior" } } } });
    write(&root.join("ai/boss.behavior"), &boss.to_string());
    write(&root.join("navmeshes/a.navmesh"), "tiles");
    write(&root.join("Navigation.navtypes"), r#"{ "version": 1 }"#);
    let part = |class: &str, data: serde_json::Value| json!([{ "class_name": class, "enabled": true, "data": data }]);
    let object = |id: &str| {
        json!({
            "id": id, "name": id, "object_type": "Empty", "parent": null, "visible": true, "locked": false, "props": {},
            "transform": { "position": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0] }
        })
    };
    let level = json!({
        "version": "2.2", "metadata": {}, "world_settings": { "pipeline_version": 1 },
        "objects": [object("ground"), object("boss"), object("guard")],
        "components": {
            "ground": part("NavmeshComponent", json!({ "tiles_asset": "navmeshes/a.navmesh" })),
            "boss": part("AiControllerComponent", json!({ "behavior_asset": "ai/boss.behavior" })),
            "guard": part("AiControllerComponent", json!({ "behavior_asset": READY_MADE }))
        }
    });
    write(&root.join("scene/a.level"), &level.to_string());

    let mut options = pulsar_package::PackageOptions::new(root, out.path());
    (options.loose, options.skip_build) = (true, true);
    pulsar_package::package(&options).unwrap_or_else(|error| panic!("packaging failed: {error}"));

    let mut files = Vec::new();
    let mut folders = vec![out.path().to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap().flatten() {
            if entry.path().is_dir() {
                folders.push(entry.path())
            } else {
                files.push(entry.path())
            }
        }
    }
    let shipped = |end: &str| {
        let found = files
            .iter()
            .find(|file| file.to_string_lossy().replace('\\', "/").ends_with(end));
        std::fs::read(found.unwrap_or_else(|| panic!("{end} is not in {files:#?}"))).unwrap()
    };
    assert!(String::from_utf8(shipped("assets/ai/boss.behavior"))
        .unwrap()
        .contains("assets/ai/guard.behavior"));
    shipped("assets/ai/guard.behavior");
    let module =
        pulsar_script_vm::Module::decode(&shipped("assets/ai/guard.behavior.graphs/t1.pvm"))
            .unwrap();
    assert_eq!(module.name, "npc:assets/ai/guard.behavior:t1");
    assert_eq!(shipped("assets/navmeshes/a.navmesh"), b"tiles");
    shipped("assets/Navigation.navtypes");
    let guard = String::from_utf8(shipped("NPCs/behaviors/Guard.behavior")).unwrap();
    assert!(guard.contains("pulsar.npcs.guard"), "{guard}");
}
