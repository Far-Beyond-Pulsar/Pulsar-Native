//! A Rust class that requires a mesh, exported as a game's first run does,
//! packaged, and run without a window.

#![expect(clippy::disallowed_methods)]
#![cfg(feature = "link-plugins")]

use installed_plugins::meshes_plugin::meshes_component::StaticMeshComponent;
use pulsar_game::standalone::{run_with, LaunchOptions};

#[pulsar_game::class(requires(StaticMeshComponent))]
pub struct Buoy {}

impl pulsar_game::Class for Buoy {}

const MESH: &str = "assets/meshes/glass_red.mesh";

fn placed(id: &str, component: &str, data: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "name": id,
        "object_type": "Empty",
        "transform": { "position": [0, 0, 0], "rotation": [0, 0, 0], "scale": [1, 1, 1] },
        "component_instances": [{ "index": 0, "class_name": component, "data": data }]
    })
}

#[test]
fn a_class_that_requires_a_mesh_is_packaged_with_it() {
    let work = tempfile::tempdir().unwrap();
    let project = work.path().join("project");
    let write = |rel: &str, bytes: &[u8]| {
        let path = project.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    };
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixture = fixture.join("tests/fixtures/smoke_project");
    write(MESH, &std::fs::read(fixture.join(MESH)).unwrap());
    let level = serde_json::json!({
        "version": "2.1",
        "objects": [
            placed("buoy", "ClassInstance", serde_json::json!({ "class": "", "class_name": "Buoy" })),
            placed("floor", "StaticMeshComponent", serde_json::json!({ "mesh_asset": MESH })),
        ],
        "components": {},
        "metadata": { "name": "Main" }
    });
    write("scenes/main.level", level.to_string().as_bytes());
    let settings = std::fs::read(fixture.join("Pulsar/project.json")).unwrap();
    write("Pulsar/project.json", &settings);
    pulsar_game::class::export(&project).unwrap();

    let out = work.path().join("out");
    let mut options = pulsar_package::PackageOptions::new(&project, &out);
    options.skip_build = true;
    let report = pulsar_package::package(&options).expect("it is packaged");
    assert!(report.warnings.is_empty(), "{:#?}", report.warnings);

    let key = pulsar_content::ContentKey::load_or_create(&project).unwrap();
    pulsar_content::install_content_key(key);
    let options = LaunchOptions {
        headless: true,
        frames: Some(3),
        content: Some(out.join("Content")),
        ..LaunchOptions::default()
    };
    let report = run_with(options, |_| Ok(())).unwrap().unwrap();
    assert!(report.ok(), "{:#?}", report.problems);
    let meshes = &report.world["meshes"];
    assert_eq!(
        meshes["components"], 2,
        "the buoy's and the floor's: {meshes}"
    );
}
