//! Bakes the meshes examples' cathedral demo into level data.
//!
//! The demo builds its scene procedurally (`drone_flight.rs` +
//! `cathedral_detail.rs`). This module reruns that exact geometry code once and
//! writes the result out as data: one `.mesh` per material batch under
//! `assets/meshes/cathedral/` and the level itself as `assets/default.level`.
//!
//! Run `cargo test -p ui_level_editor --lib default_level::generate -- --ignored`
//! to regenerate. The non-ignored tests check that the committed files still
//! match the generator's geometry and that the level loads.

mod architectural_mesh;
mod demo_data;
mod geometry;

use demo_data::{CANDLES, CHANDELIER_Z, COLUMN_Z, GLASS_LIGHTS};

use super::{
    components, level_io, objects, LevelEditorCameraState, ObjectType, SceneObjectData, Transform,
};
use installed_plugins::meshes_plugin::helio_mesh_api::{MeshUpload, PackedVertex};
use installed_plugins::meshes_plugin::meshes_component::components::{
    StaticMeshMaterialSlot, StaticMeshMaterialSlots,
};
use installed_plugins::meshes_plugin::meshes_component::mesh_cache::ImportedSurfaceMaterial;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;

/// Relative to the project, as a level names its meshes: a new project gets the
/// files there (`NewProjectContent::install_assets`).
const MESH_DIR: &str = "assets/meshes/cathedral";
const GLASS_ALPHA: f32 = 0.65;
const MATERIAL_NAMES: [&str; 8] = [
    "Limestone",
    "Mouldings",
    "Basalt",
    "Marble",
    "Oak",
    "Bronze",
    "Wax",
    "Flame",
];
const GLASS_NAMES: [&str; 6] = ["Blue", "Red", "Green", "Amber", "Violet", "Cyan"];

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

struct Batch {
    file: String,
    name: String,
    mesh: MeshUpload,
    material: ImportedSurfaceMaterial,
}

fn surface(
    base_color: [f32; 4],
    roughness: f32,
    metallic: f32,
    emissive: [f32; 3],
    emissive_intensity: f32,
    alpha: f32,
) -> ImportedSurfaceMaterial {
    ImportedSurfaceMaterial {
        base_color,
        roughness,
        metallic,
        emissive,
        emissive_intensity,
        alpha,
        ..Default::default()
    }
}

/// The material slots of a baked mesh: it holds geometry only, so it loads with
/// one unnamed slot, which a component names "Material Slot 1".
fn material_slots(surface: ImportedSurfaceMaterial) -> StaticMeshMaterialSlots {
    StaticMeshMaterialSlots {
        slots: vec![StaticMeshMaterialSlot {
            name: "Material Slot 1".to_string(),
            surface_override: Some(surface),
            ..Default::default()
        }],
    }
}

fn build_batches() -> Vec<Batch> {
    let (meshes, panes, properties, colours) = geometry::build();
    let mut batches = Vec::new();
    for (index, (mut mesh, (colour, rough, metal, emission, strength))) in
        meshes.into_iter().zip(properties).enumerate()
    {
        if index == 0 {
            mesh.world_space_uv(2.0);
        }
        batches.push(Batch {
            file: format!("{MESH_DIR}/{}.mesh", MATERIAL_NAMES[index].to_lowercase()),
            name: MATERIAL_NAMES[index].to_string(),
            mesh: MeshUpload {
                vertices: mesh.vertices,
                indices: mesh.indices,
            },
            material: surface(colour, rough, metal, emission, strength, 1.0),
        });
    }
    for (index, (mesh, colour)) in panes.into_iter().zip(colours).enumerate() {
        batches.push(Batch {
            file: format!(
                "{MESH_DIR}/glass_{}.mesh",
                GLASS_NAMES[index].to_lowercase()
            ),
            name: format!("Glass {}", GLASS_NAMES[index]),
            mesh: MeshUpload {
                vertices: mesh.vertices,
                indices: mesh.indices,
            },
            material: surface(
                [colour[0], colour[1], colour[2], 1.0],
                0.12,
                0.0,
                colour,
                0.8,
                GLASS_ALPHA,
            ),
        });
    }
    batches
}

fn light(
    color: [f32; 3],
    intensity: f32,
    range: f32,
) -> installed_plugins::lights_plugin::lights_component::LightComponent {
    let mut light = installed_plugins::lights_plugin::lights_component::LightComponent::default();
    light.general.enabled = true;
    light.general.light_type = installed_plugins::lights_plugin::lights_component::LightType::Point;
    light.color.color = [color[0], color[1], color[2], 1.0];
    light.intensity.intensity = intensity;
    light.attenuation.range = range;
    light
}

fn object(
    name: &str,
    object_type: ObjectType,
    position: [f64; 3],
    parent: Option<&str>,
) -> SceneObjectData {
    SceneObjectData {
        id: String::new(),
        name: name.to_string(),
        object_type,
        transform: Transform {
            position,
            ..Transform::default()
        },
        visible: true,
        locked: false,
        parent: parent.map(str::to_string),
        children: Vec::new(),
        scene_path: name.to_string(),
        props: HashMap::new(),
        component_instances: None,
    }
}

/// The demo's starting view in editor yaw/pitch (yaw 0 looks down -Z, toward
/// the altar).
fn start_camera() -> LevelEditorCameraState {
    LevelEditorCameraState {
        position: [0.0, 2.0, 24.0],
        yaw: 0.0,
        pitch: -0.05,
    }
}

type LightSpec = (String, [f32; 3], [f32; 3], f32, f32);

fn build_world(batches: &[Batch]) -> pulsar_scenedb::World {
    let mut world = pulsar_scenedb::World::new();
    let architecture = objects::add_folder(&mut world, "Architecture", None);
    for batch in batches {
        let id = objects::add_object(
            &mut world,
            object(
                &batch.name,
                ObjectType::Empty,
                [0.0; 3],
                Some(&architecture),
            ),
            Some(architecture.clone()),
        );
        let mut mesh_data = static_mesh_component_json(&batch.file);
        mesh_data["material_slots"] = json!(material_slots(batch.material));
        components::add_component(
            &mut world,
            &id,
            "StaticMeshComponent".to_string(),
            mesh_data,
        );
    }

    let mut add_lights = |folder: &str, lights: Vec<LightSpec>| {
        let folder = objects::add_folder(&mut world, folder, None);
        for (name, position, color, intensity, range) in lights {
            let id = objects::add_object(
                &mut world,
                object(
                    &name,
                    ObjectType::Empty,
                    position.map(f64::from),
                    Some(&folder),
                ),
                Some(folder.clone()),
            );
            components::add_component_value(
                &mut world,
                &id,
                "LightComponent",
                Some(Box::new(light(color, intensity, range))),
            );
        }
    };
    add_lights(
        "Chandeliers",
        CHANDELIER_Z
            .iter()
            .enumerate()
            .map(|(i, &z)| {
                (
                    format!("Chandelier {}", i + 1),
                    [0.0, 15.0, z],
                    [1.0, 0.92, 0.78],
                    160.0,
                    22.0,
                )
            })
            .collect(),
    );
    add_lights(
        "Stained Glass Lights",
        GLASS_LIGHTS
            .iter()
            .enumerate()
            .map(|(i, &(x, y, z, r, g, b))| {
                (
                    format!("Glass Light {}", i + 1),
                    [x, y, z],
                    [r, g, b],
                    35.0,
                    10.0,
                )
            })
            .collect(),
    );
    add_lights(
        "Altar Candles",
        CANDLES
            .iter()
            .enumerate()
            .map(|(i, &(x, y, z))| {
                (
                    format!("Candle {}", i + 1),
                    [x, y, z],
                    [1.0, 0.6, 0.15],
                    8.0,
                    4.0,
                )
            })
            .collect(),
    );
    world
}

#[test]
#[ignore = "writes assets/meshes/cathedral/*.mesh and assets/default.level"]
fn generate() {
    let root = repo_root();
    let batches = build_batches();
    for batch in &batches {
        let path = root.join(&batch.file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let id =
            installed_plugins::meshes_plugin::meshes_component::mesh_cache::content_id_for_bytes(
                &batch.mesh,
            );
        std::fs::write(
            &path,
            installed_plugins::meshes_plugin::meshes_component::mesh_cache::encode(&batch.mesh, id),
        )
        .unwrap();
    }
    let world = build_world(&batches);
    level_io::save_to_file_with_editor_camera(
        &world,
        root.join("assets/default.level"),
        Some(start_camera()),
    )
    .expect("level saves");
}

#[test]
fn geometry_matches_demo_triangle_count() {
    let batches = build_batches();
    let triangles: usize = batches.iter().map(|b| b.mesh.indices.len() / 3).sum();
    assert_eq!(batches.len(), 14);
    assert_eq!(triangles, 242_180);
}

fn vertex_bits(v: &PackedVertex) -> [u32; 8] {
    [
        v.position[0].to_bits(),
        v.position[1].to_bits(),
        v.position[2].to_bits(),
        v.tex_coords0[0].to_bits(),
        v.tex_coords0[1].to_bits(),
        u32::from(v.tex_coords1[0]) | (u32::from(v.tex_coords1[1]) << 16),
        v.normal,
        v.tangent,
    ]
}

fn vertex_matches(a: &PackedVertex, b: &PackedVertex) -> bool {
    let float_fields = |v: &PackedVertex| {
        [
            v.position[0],
            v.position[1],
            v.position[2],
            v.tex_coords0[0],
            v.tex_coords0[1],
        ]
    };
    // The generator uses transcendental and vector math whose last bits can
    // differ across architectures. Eight f32 epsilons stay below visual scale.
    float_fields(a)
        .into_iter()
        .zip(float_fields(b))
        .all(|(a, b)| {
            a.is_finite()
                && b.is_finite()
                && (a - b).abs() <= 8.0 * f32::EPSILON * a.abs().max(b.abs()).max(1.0)
        })
        && a.tex_coords1 == b.tex_coords1
        && a.normal == b.normal
        && a.tangent == b.tangent
}

#[test]
fn committed_meshes_match_generator() {
    let root = repo_root();
    for batch in build_batches() {
        let bytes = std::fs::read(root.join(&batch.file))
            .unwrap_or_else(|e| panic!("{} missing: {e}", batch.file));
        let (decoded, _) =
            installed_plugins::meshes_plugin::meshes_component::mesh_cache::decode(&bytes)
                .expect("valid PMSH");
        assert_eq!(decoded.indices, batch.mesh.indices, "{}", batch.file);
        assert_eq!(
            decoded.vertices.len(),
            batch.mesh.vertices.len(),
            "{}",
            batch.file
        );
        if let Some((index, (committed, generated))) = decoded
            .vertices
            .iter()
            .zip(&batch.mesh.vertices)
            .enumerate()
            .find(|(_, (committed, generated))| !vertex_matches(committed, generated))
        {
            panic!(
                "{} vertex {index}: committed {:?}, generated {:?}",
                batch.file,
                vertex_bits(committed),
                vertex_bits(generated)
            );
        }
    }
}

#[test]
fn default_level_loads_the_cathedral() {
    let path = repo_root().join("assets/default.level");
    let mut world = pulsar_scenedb::World::new();
    let camera = level_io::load_from_file_with_editor_camera(&mut world, &path)
        .expect("default level loads");
    let all = objects::get_all_objects(&world);
    // What an object is, is its components'.
    let holding = |class: &str| {
        all.iter()
            .filter(|o| {
                components::get_component_class_names(&world, &o.id)
                    .iter()
                    .any(|name| name == class)
            })
            .count()
    };
    let (meshes, lights) = (holding("StaticMeshComponent"), holding("LightComponent"));
    assert_eq!((meshes, lights), (14, 17));
    // A project made from the level has its meshes where the level names them:
    // an installed editor has no asset folder of its own to fall back on.
    let text = std::fs::read_to_string(&path).unwrap();
    for batch in build_batches() {
        let named = format!("\"{}\"", batch.file);
        assert!(text.contains(&named), "the level does not name {named}");
        assert!(repo_root().join(&batch.file).is_file(), "no file {named}");
    }
    // The editor rewrites the camera whenever the level is saved, so
    // compare with what the file holds rather than a fixed position.
    let file: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let saved: [f64; 3] = serde_json::from_value(file["editor"]["camera"]["position"].clone())
        .expect("editor camera saved in the file");
    assert_eq!(camera.expect("editor camera loaded").position, saved);
}

/// A `StaticMeshComponent` data payload carrying every texture slot the
/// current class requires, for the cathedral demo scene builder.
/// Empty paths mean "slot unassigned".
fn static_mesh_component_json(mesh_asset: &str) -> Value {
    serde_json::json!({
        "mesh_asset": mesh_asset,
        "base_color_asset": "",
        "normal_asset": "",
        "roughness_metallic_asset": "",
        "emissive_asset": "",
        "occlusion_asset": "",
        "specular_color_asset": "",
        "specular_weight_asset": ""
    })
}
