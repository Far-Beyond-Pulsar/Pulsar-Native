//! A skinned mesh with several materials, from its files to the frame: a
//! person whose upper half names one material and whose lower half names
//! another, drawn by the editor's headless `HelioRenderer`. Each half is seen
//! in its own colour. (With one row for the whole mesh both halves drew the
//! first slot's.)
//!
//! Skipped without a GPU adapter; a software one will do.

use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform};
use installed_plugins::lights_plugin::lights_component::{LightComponent, LightType};
use installed_plugins::meshes_plugin::helio_mesh_api::PackedVertex;
use installed_plugins::meshes_plugin::meshes_component::components::{
    MeshAssetPath, MeshGeometryKey, SkeletalMeshComponent, StaticMeshComponent,
    StaticMeshMaterialSlot, StaticMeshMaterialSlots,
};
use installed_plugins::meshes_plugin::meshes_component::mesh_cache::{
    ImportedSurfaceMaterial, MeshSection,
};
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
/// The deferred lighting's "Indirect Lighting" view (`helio_pass_deferred_light`).
const INDIRECT_VIEW: u32 = 23;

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

/// A project folder with a red and a blue material, made the engine's.
fn project() -> tempfile::TempDir {
    let project = tempfile::tempdir().expect("a project folder");
    let root = project.path().canonicalize().expect("its path");
    for (name, color) in [
        ("red", [0.8, 0.02, 0.02, 1.0]),
        ("blue", [0.02, 0.02, 0.8, 1.0]),
    ] {
        let material = serde_json::json!({"version": 1, "base_color": color, "metallic": 0.0, "roughness": 0.9});
        std::fs::write(root.join(format!("{name}.mat")), material.to_string()).expect("a material");
    }
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(root.display().to_string());
    project
}

fn root(project: &tempfile::TempDir) -> PathBuf {
    project.path().canonicalize().expect("its path")
}

/// White ground, 60 m to each side of the origin.
fn ground(state: &LevelEditorState) {
    let corner = |x: f32, z: f32| {
        PackedVertex::from_components([x, 0.0, z], [0.0, 1.0, 0.0], [0.0; 2], [1.0, 0.0, 0.0], 1.0)
    };
    let slot = StaticMeshMaterialSlot {
        surface_override: Some(ImportedSurfaceMaterial {
            base_color: [0.8, 0.8, 0.8, 1.0],
            roughness: 0.9,
            alpha: 1.0,
            ..Default::default()
        }),
        ..Default::default()
    };
    let mesh = StaticMeshComponent {
        mesh_asset: MeshAssetPath::new(""),
        geometry_key: MeshGeometryKey(0x5ce1_0020),
        material_slots: StaticMeshMaterialSlots { slots: vec![slot] },
        mesh_sections: vec![MeshSection {
            first_index: 0,
            index_count: 6,
            material_slot: 0,
        }],
        vertices: vec![
            corner(-60.0, 60.0),
            corner(60.0, 60.0),
            corner(60.0, -60.0),
            corner(-60.0, -60.0),
        ]
        .into(),
        indices: vec![0, 1, 2, 0, 2, 3].into(),
        bounds_local: [0.0, 0.0, 0.0, 85.0],
        ..Default::default()
    };
    let mut world = state.scene.world_mut();
    let object = world
        .spawn_object(SpawnObject::new("ground"))
        .expect("spawn");
    pulsar_world_registry::attach_value(&mut world, object, mesh).expect("attach");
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
    let (mut red, mut blue) = ([0; 2], [0; 2]);
    for (at, [r, _, b, _]) in picture.into_iter().enumerate() {
        let row = at as u32 / SIDE;
        if row.abs_diff(SIDE / 2) < 12 {
            continue;
        }
        let half = usize::from(row > SIDE / 2);
        red[half] += usize::from(r > 40 && r > 2 * b);
        blue[half] += usize::from(b > 40 && b > 2 * r);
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

/// What the ground in front of the person's feet gets of the light they
/// throw back: rays that meet the lower half have to find its blue, not the
/// first slot's red. Needs hardware ray queries.
#[test]
fn a_ray_meets_each_part_of_a_skinned_mesh_in_its_own_material() {
    let _one = ONE_PROJECT.lock().unwrap_or_else(|e| e.into_inner());
    let rays = wgpu::Features::EXPERIMENTAL_RAY_QUERY;
    let Some(gpu) = device().filter(|(device, _)| device.features().contains(rays)) else {
        eprintln!("no ray queries: skipped");
        return;
    };
    let project = project();
    let root = root(&project);
    // How much of the ground's indirect light, red and blue, is blue. The
    // rows below the feet, 2 m under the eye and 8 m away, are all ground.
    let blueness = |lower: &str| {
        let state = level(&person(&root, "red.mat", lower), 4.0);
        ground(&state);
        let picture = debug_picture(&gpu, &state, [SIDEWAYS, 2.0, 8.0], INDIRECT_VIEW, 240);
        let (mut red, mut blue) = (0u64, 0u64);
        for [r, _, b, _] in &picture[(SIDE * SIDE * 3 / 4) as usize..] {
            red += u64::from(*r);
            blue += u64::from(*b);
        }
        println!("lower half {lower}: ground lit {red} red, {blue} blue");
        assert!(red + blue > 0, "no indirect light");
        blue as f64 / (red + blue) as f64
    };
    let (own, first) = (blueness("blue.mat"), blueness("red.mat"));
    assert!(
        own > first + 0.02,
        "rays see the lower half in the upper one's material: {own:.3} against {first:.3}"
    );
}
