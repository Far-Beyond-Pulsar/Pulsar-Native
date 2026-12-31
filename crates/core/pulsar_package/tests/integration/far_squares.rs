//! The far squares of a level of real meshes: baked by the installed plugins and
//! packaged with it.

use std::path::Path;
use std::sync::{Mutex, PoisonError};

use engine_backend::scene::level_streaming::squares::bake::{bake_level, BakeReport};
use engine_backend::scene::level_streaming::squares::FarSquares;
use installed_plugins::meshes_plugin::meshes_component::mesh_cache;
use pulsar_class::ClassRegistry;
use serde_json::{json, Value};

const LEVEL: &str = "levels/town.level";

/// Meshes are measured as those of the open project, and only one is open.
static OPEN: Mutex<()> = Mutex::new(());

/// 12 by 25 by 9 m: the cube has sides of 100 m.
fn building(n: usize, at: [f64; 3], mesh: &str) -> Value {
    json!({
        "id": format!("b{n}"), "name": format!("b{n}"), "object_type": { "Mesh": "Custom" },
        "transform": { "position": at, "rotation": [0.0, 20.0, 0.0], "scale": [0.12, 0.25, 0.09] },
        "visible": true, "locked": false, "parent": null, "children": [], "scene_path": "", "props": {},
        "component_instances": [{
            "index": 0, "class_name": "StaticMeshComponent", "data": {
                "mesh_asset": mesh,
                "material_slots": { "slots": [{
                    "source_material": 0, "name": "Material 1",
                    "material_asset": if n.is_multiple_of(2) { "materials/Brick.material" } else { "" },
                }]},
            },
        }],
    })
}

/// The open project, with a town of 20 by 20 buildings over 2 km. The mesh of
/// one is `odd`.
fn town(project: &Path, odd: &str) {
    let from = |rel: &str| {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../plugins/vendor")
            .join(rel)
    };
    for folder in [
        "levels",
        "meshes",
        "textures",
        "materials/Brick.material",
        "Pulsar",
    ] {
        std::fs::create_dir_all(project.join(folder)).unwrap();
    }
    std::fs::copy(
        from("meshes/component/primitives/SM_Cube.mesh"),
        project.join("meshes/house.mesh"),
    )
    .unwrap();
    std::fs::write(project.join("meshes/broken.mesh"), "no mesh").unwrap();
    std::fs::copy(
        from("materials/examples_assets/TexturedTint.material/shader_graph_save.json"),
        project.join("materials/Brick.material/shader_graph_save.json"),
    )
    .unwrap();
    image::RgbImage::from_fn(256, 256, |x, y| match (x / 32 + y / 16) % 2 {
        0 => image::Rgb([180, 60, 40]),
        _ => image::Rgb([150, 50, 35]),
    })
    .save(project.join("textures/albedo.png"))
    .unwrap();
    let place = |n: usize| (n as f64 + 0.5) * 100.0 - 1000.0;
    let objects: Vec<_> = (0..400)
        .map(|n| {
            let mesh = if n == 3 { odd } else { "meshes/house.mesh" };
            building(n, [place(n % 20), 12.5, place(n / 20)], mesh)
        })
        .collect();
    let level = json!({
        "version": "2.3", "objects": objects, "components": {}, "metadata": { "name": "Town" },
        "world_settings": {
            "level_streaming": true, "streaming_cell_size": 64.0, "streaming_load_range": 256.0,
        },
    });
    std::fs::write(project.join(LEVEL), level.to_string()).unwrap();
    std::fs::write(
        project.join("Pulsar/project.json"),
        json!({ "startup_level": LEVEL }).to_string(),
    )
    .unwrap();
    engine_state::EngineContext::new().set_global();
    let project = std::fs::canonicalize(project).unwrap();
    engine_state::set_project_path(project.display().to_string());
}

fn package(project: &Path, out: &Path) -> pulsar_package::PackageReport {
    let mut options = pulsar_package::PackageOptions::new(project, out);
    options.skip_build = true;
    options.loose = true;
    pulsar_package::package(&options).unwrap()
}

fn bake(project: &Path) -> BakeReport {
    let level = std::fs::read(project.join(LEVEL)).unwrap();
    let registry = ClassRegistry::scan(project);
    let report = bake_level(&level, &registry, project, &|| false).unwrap();
    report.expect("the level has squares")
}

#[test]
fn a_town_is_baked_and_packaged_with_its_materials() {
    let _open = OPEN.lock().unwrap_or_else(PoisonError::into_inner);
    let work = tempfile::tempdir().unwrap();
    let project = work.path().join("project");
    town(&project, "meshes/house.mesh");
    let begin = std::time::Instant::now();
    let first = bake(&project);
    let took = begin.elapsed();
    assert!(first.warnings.is_empty(), "{:?}", first.warnings);
    let mut sizes = std::collections::BTreeMap::new();
    for it in &first.squares.squares {
        *sizes.entry(it.size).or_insert(0) += 1;
    }
    println!("squares of each size: {sizes:?}");
    let (mut bytes, mut triangles, mut most) = (0, 0, 0);
    let is_mesh = |it: &&str| it.ends_with(".mesh");
    for mesh in first.squares.assets().filter(is_mesh) {
        let mesh = project.join(mesh);
        for entry in std::fs::read_dir(mesh.parent().unwrap()).unwrap() {
            bytes += entry.unwrap().metadata().unwrap().len();
        }
        let (mesh, ..) = mesh_cache::read_asset_file(&mesh).unwrap();
        assert!(!mesh.geometry.indices.is_empty());
        most = most.max(mesh.geometry.indices.len() / 3);
        triangles += mesh.geometry.indices.len() / 3;
    }
    let count = first.baked;
    println!(
        "{count} squares in {took:?}: {} bytes and {} triangles each, at most {most}",
        bytes / count as u64,
        triangles / count
    );

    let report = package(&project, &work.path().join("game"));
    let content = work.path().join("game/Content");
    let packaged = FarSquares::open(&content.join(LEVEL)).unwrap().unwrap();
    assert_eq!(packaged.squares.len(), first.squares.squares.len());
    for square in &packaged.squares {
        let owners = square.owners.as_ref().unwrap();
        assert!(content.join(owners).is_file(), "{owners}");
    }
    for mesh in packaged.assets().filter(is_mesh) {
        let (mesh, ..) = mesh_cache::read_asset_file(&content.join(mesh)).unwrap();
        let material = mesh.material_slots[0].material_asset.as_str();
        let graph = content
            .join("assets")
            .join(material)
            .join("shader_graph_save.json");
        let graph = std::fs::read_to_string(&graph).expect(material);
        assert!(graph.contains("base_color.png"));
        let image = Path::new(material).with_file_name("base_color.png");
        let image = image::open(content.join("assets").join(&image))
            .unwrap()
            .to_rgb8();
        // The bricks, and the plain colour of the others.
        assert!(image.pixels().any(|it| it.0[0] > 140 && it.0[2] < 60));
    }
    assert!(!report.warnings.iter().any(|it| it.contains("far square")));
    let again = bake(&project);
    assert_eq!((again.baked, again.kept), (0, count));
}

#[test]
fn a_mesh_that_cannot_be_read_stops_neither_the_squares_nor_the_package() {
    let _open = OPEN.lock().unwrap_or_else(PoisonError::into_inner);
    let work = tempfile::tempdir().unwrap();
    let project = work.path().join("project");
    town(&project, "meshes/house.mesh");
    let whole = bake(&project).squares.assets().count();
    std::fs::write(project.join("textures/albedo.png"), "no image").unwrap();
    let plain = bake(&project);
    assert_eq!(plain.squares.assets().count(), whole);
    let told = "the material `materials/Brick.material` could not be read";
    assert!(plain.warnings[0].contains(told), "{:?}", plain.warnings);

    town(&project, "meshes/gone.mesh");
    let report = package(&project, &work.path().join("game"));
    assert!(report
        .warnings
        .iter()
        .any(|it| it.contains("meshes/gone.mesh")));
    let packaged = FarSquares::open(&work.path().join("game/Content").join(LEVEL));
    assert_eq!(packaged.unwrap().unwrap().assets().count(), whole);
}

#[test]
fn a_level_that_has_them_off_or_does_not_stream_ships_none() {
    let _open = OPEN.lock().unwrap_or_else(PoisonError::into_inner);
    for (key, value) in [("streaming_far_squares", false), ("level_streaming", false)] {
        let work = tempfile::tempdir().unwrap();
        let project = work.path().join("project");
        town(&project, "meshes/house.mesh");
        let level = std::fs::read(project.join(LEVEL)).unwrap();
        let mut level: Value = serde_json::from_slice(&level).unwrap();
        level["world_settings"][key] = json!(value);
        std::fs::write(project.join(LEVEL), level.to_string()).unwrap();
        let report = package(&project, &work.path().join("game"));
        assert!(report.files.contains_key(LEVEL));
        assert!(
            !report.files.keys().any(|it| it.contains("squares")),
            "{key}"
        );
    }
}
