//! A skinned mesh with several materials, from its files to the frame: a
//! person whose upper half names one material and whose lower half names
//! another, drawn by the editor's headless `HelioRenderer`. Each half is seen
//! in its own colour. (With one row for the whole mesh both halves drew the
//! first slot's.)
//!
//! Skipped without a GPU adapter; a software one will do.

#![expect(clippy::disallowed_methods)]

use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform};
use installed_plugins::lights_plugin::lights_component::{LightComponent, LightType};
use installed_plugins::meshes_plugin::meshes_component::components::SkeletalMeshComponent;
use pulsar_reflection::AssetRef;
use std::path::{Path, PathBuf};
use std::time::Duration;
use ui_level_editor::LevelEditorState;

#[path = "common/pictures.rs"]
mod pictures;
use pictures::{debug_picture, device, picture, SIDE};

/// Metres above the ground where the materials change.
const WAIST: f32 = 0.95;
/// Where the person stands along x.
const SIDEWAYS: f64 = 20.0;
/// The reference path tracer's debug view (`helio_pass_reference::REFERENCE_VIEW`).
const REFERENCE_VIEW: u32 = 62;

/// The project's folder is the process's: one test at a time.
static ONE_PROJECT: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The skeletal mesh editor's example person as an asset of the project at
/// `root`, with the material files `upper` and `lower`. Its asset id.
fn person(root: &Path, upper: &str, lower: &str) -> String {
    let examples =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../vendor/skm_editor/examples_assets/examples");
    std::fs::copy(
        examples.join("skeleton/humanoid.skeleton"),
        root.join("humanoid.skeleton"),
    )
    .expect("the example skeleton");
    let source = examples.join("meshes/humanoid_blockout.skmesh");
    let mut asset = skeletal_assets::skmesh::load_skmesh_asset(&source).expect("the example mesh");
    asset.id = skeletal_assets::ids::SkeletalMeshId::new();
    let template = asset.material_slots[0].clone();
    asset.material_slots = [upper, lower]
        .into_iter()
        .zip(1..)
        .map(|(material, id)| {
            let mut slot = template.clone();
            slot.id = id;
            slot.name = material.to_owned();
            slot.material_id = None;
            slot.material = Some(material.to_owned());
            slot
        })
        .collect();
    for lod in &mut asset.lods {
        let vertices = &lod.vertices;
        let (above, below): (Vec<&[u32]>, Vec<&[u32]>) =
            lod.indices.chunks_exact(3).partition(|triangle| {
                let height: f32 = triangle
                    .iter()
                    .map(|&i| vertices[i as usize].position[1])
                    .sum();
                height > 3.0 * WAIST
            });
        let halves = [above.concat(), below.concat()];
        let template = lod.sections[0].clone();
        lod.sections = halves
            .iter()
            .zip(0..)
            .map(|(half, slot)| {
                let mut section = template.clone();
                section.first_index = slot * halves[0].len() as u32;
                section.index_count = half.len() as u32;
                section.material_slot = slot;
                section
            })
            .collect();
        lod.indices = halves.concat();
    }
    let path = root.join(format!("{}.skmesh", asset.id.as_str()));
    skeletal_assets::skmesh::save_skmesh_asset(&path, &asset).expect("save the mesh");
    engine_fs::open_project_file_index(root)
        .expect("the project's index")
        .expect("an index")
        .record_typed_asset_id("skmesh", asset.id.as_str(), &path)
        .expect("record the mesh");
    asset.id.as_str().to_owned()
}

/// A project folder with a red and a blue material, each solid and see-through,
/// made the engine's.
fn project() -> tempfile::TempDir {
    let project = tempfile::tempdir().expect("a project folder");
    let root = project.path().canonicalize().expect("its path");
    let (red, blue) = ([0.8, 0.02, 0.02, 1.0], [0.02, 0.02, 0.8, 1.0]);
    for (name, color, alpha) in [
        ("red", red, 1.0),
        ("blue", blue, 1.0),
        ("red_glass", red, 0.9),
        ("blue_glass", blue, 0.9),
    ] {
        let material = serde_json::json!({
            "version": 1, "base_color": color, "alpha": alpha, "metallic": 0.0, "roughness": 0.9
        });
        std::fs::write(root.join(format!("{name}.mat")), material.to_string()).expect("a material");
    }
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(root.display().to_string());
    project
}

fn root(project: &tempfile::TempDir) -> PathBuf {
    project.path().canonicalize().expect("its path")
}

/// A level of the person `id`, `size` times as tall, in front of a sun.
fn level(id: &str, size: f32) -> LevelEditorState {
    let state = LevelEditorState::new();
    {
        let mut world = state.scene.world_mut();
        let mut place = |name: &str| world.spawn_object(SpawnObject::new(name)).expect("spawn");
        let (person, sun) = (place("person"), place("sun"));
        let mut mesh = SkeletalMeshComponent::default();
        mesh.mesh = AssetRef::parse(id);
        mesh.attach_assets();
        let mesh = pulsar_world_registry::attach_value(&mut world, person, mesh).expect("attach");
        let mut light = LightComponent::default();
        light.general.light_type = LightType::Directional;
        light.intensity.intensity = 6.0;
        pulsar_world_registry::attach_value(&mut world, sun, light).expect("attach");
        // The person away from the lines the editor draws through the origin.
        for (object, position, rotation) in [
            (sun, [0.0; 3], [-20.0, 205.0, 0.0]),
            (person, [SIDEWAYS, 0.0, 0.0], [0.0; 3]),
        ] {
            let mut transform = world.get_mut::<Transform>(object).expect("a transform");
            transform.get_mut().position = position;
            transform.get_mut().rotation = rotation;
        }
        let mut transform = world.get_mut::<Transform>(person).expect("a transform");
        transform.get_mut().scale = [size; 3];
        drop(transform);
        assert!(world.resolve_assets_blocking(Duration::from_secs(30)));
        let mesh = world.get::<SkeletalMeshComponent>(mesh).expect("the mesh");
        assert_eq!(mesh.mesh_sections.len(), 2, "the mesh did not load");
    }
    state
}

/// Each half of the person in `picture` shows its own material's colour. The
/// eye is level with the waist.
fn assert_halves(picture: &[[u8; 4]]) {
    let (mut red, mut blue) = ([0; 2], [0; 2]);
    for (at, &[r, _, b, _]) in picture.iter().enumerate() {
        let row = at as u32 / SIDE;
        if row.abs_diff(SIDE / 2) < 32 {
            continue;
        }
        let half = usize::from(row > SIDE / 2);
        red[half] += usize::from(r > 40 && r / 2 > b);
        blue[half] += usize::from(b > 40 && b / 2 > r);
    }
    println!("red above and below: {red:?}, blue: {blue:?}");
    assert!(
        red[0] > 1000,
        "the upper half is not in its material: {red:?}"
    );
    assert!(
        blue[1] > 1000,
        "the lower half is not in its material: {blue:?}"
    );
    assert!(
        red[1] * 50 < blue[1],
        "the lower half shows the upper one's material"
    );
    assert!(
        blue[0] * 50 < red[0],
        "the upper half shows the lower one's material"
    );
}

#[test]
fn each_part_of_a_skinned_mesh_is_seen_in_its_own_material() {
    let _one = ONE_PROJECT.lock().unwrap_or_else(|e| e.into_inner());
    let Some(gpu) = device() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let project = project();
    let state = level(&person(&root(&project), "red.mat", "blue.mat"), 1.0);

    // The eye is level with the waist, which is then the middle of the
    // picture; the rows beside it, where triangles cross it, are left out.
    let picture = picture(&gpu, &state, [SIDEWAYS, f64::from(WAIST), 3.0]);
    assert_halves(&picture);
}

/// The transparent drawer draws the whole posed body as well.
#[test]
fn each_part_of_a_see_through_skinned_mesh_is_seen_in_its_own_material() {
    let _one = ONE_PROJECT.lock().unwrap_or_else(|e| e.into_inner());
    let Some(gpu) = device() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let project = project();
    let person = person(&root(&project), "red_glass.mat", "blue_glass.mat");
    let state = level(&person, 1.0);
    let picture = picture(&gpu, &state, [SIDEWAYS, f64::from(WAIST), 3.0]);
    assert_halves(&picture);
}

/// Rays meet each half in its own material too: the same picture by the
/// reference path tracer. Needs ray queries.
#[test]
fn a_ray_meets_each_part_of_a_skinned_mesh_in_its_own_material() {
    let _one = ONE_PROJECT.lock().unwrap_or_else(|e| e.into_inner());
    let rays = wgpu::Features::EXPERIMENTAL_RAY_QUERY;
    let Some(gpu) = device().filter(|(device, _)| device.features().contains(rays)) else {
        eprintln!("no ray queries: skipped");
        return;
    };
    let project = project();
    let state = level(&person(&root(&project), "red.mat", "blue.mat"), 1.0);
    let eye = [SIDEWAYS, f64::from(WAIST), 3.0];
    assert_halves(&debug_picture(&gpu, &state, eye, REFERENCE_VIEW, 64));
}
