//! A mesh whose geometry is edited is culled by its new bounds: one moved into
//! view by its vertices is drawn, and one moved out is not.

#![expect(clippy::disallowed_methods)]

use engine_backend::scene::{SceneWorldExt, SpawnObject};
use engine_backend::subsystems::render::helio_renderer::pipelines;
use engine_backend::subsystems::render::EditorCameraState;
use helio_component::components::ObjectMovability;
use installed_plugins as _;
use installed_plugins::meshes_plugin::helio_mesh_api::PackedVertex;
use installed_plugins::meshes_plugin::meshes_component::components::{
    MeshAssetPath, MeshGeometryKey, StaticMeshComponent, StaticMeshMaterialSlot,
    StaticMeshMaterialSlots,
};
use installed_plugins::meshes_plugin::meshes_component::mesh_cache::{
    ImportedSurfaceMaterial, MeshSection,
};

mod common;

use common::regress_target::Target;
use common::screen::{level, stage};
use common::settled_frames::settled_frames;

const SIDE: u32 = 192;
/// Looks along -Z.
const CAMERA: EditorCameraState = EditorCameraState {
    position: [0.0, 0.0, 0.0],
    yaw: 0.0,
    pitch: 0.0,
};

/// A square of side 2 facing the camera, 6 m ahead and `x` to the side, and its
/// bounding sphere.
fn square(x: f32) -> (Vec<PackedVertex>, [f32; 4]) {
    let vertices = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
        .into_iter()
        .map(|(a, b)| {
            PackedVertex::from_components(
                [x + a, b, -6.0],
                [0.0, 0.0, 1.0],
                [0.0; 2],
                [1.0, 0.0, 0.0],
                1.0,
            )
        })
        .collect();
    (vertices, [x, 0.0, -6.0, std::f32::consts::SQRT_2])
}

/// A square that shows red without any light.
fn mesh(x: f32) -> StaticMeshComponent {
    let (vertices, bounds_local) = square(x);
    let indices = vec![0u32, 1, 2, 0, 2, 3];
    let slot = StaticMeshMaterialSlot {
        surface_override: Some(ImportedSurfaceMaterial {
            base_color: [0.0, 0.0, 0.0, 1.0],
            roughness: 1.0,
            metallic: 0.0,
            emissive: [1.0, 0.0, 0.0],
            emissive_intensity: 4.0,
            alpha: 1.0,
            ..Default::default()
        }),
        ..Default::default()
    };
    StaticMeshComponent {
        mesh_asset: MeshAssetPath::new(""),
        // A mesh of its own, whose vertices move.
        geometry_key: MeshGeometryKey::NONE,
        movability: ObjectMovability::Dynamic,
        material_slots: StaticMeshMaterialSlots { slots: vec![slot] },
        mesh_sections: vec![MeshSection {
            first_index: 0,
            index_count: indices.len() as u32,
            material_slot: 0,
        }],
        vertices: vertices.into(),
        indices: indices.into(),
        bounds_local,
        ..Default::default()
    }
}

#[test]
fn an_edited_mesh_is_culled_by_its_new_bounds() {
    let Some((device, queue)) = common::pictures::device() else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: edited mesh culling");
        return;
    };
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("Pulsar.toml"), "# a test project\n").unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().display().to_string());
    engine_state::register_default_settings();
    pipelines::ensure_project_pipelines();
    let target = Target::new(device, queue, SIDE);

    let scene = level(&[]);
    {
        let mut world = scene.scene.world_mut();
        let object = world
            .spawn_object(SpawnObject::new("square"))
            .expect("spawn");
        // Far off to the left, outside the frustum.
        pulsar_world_registry::attach_value(&mut world, object, mesh(-40.0)).unwrap();
    }
    // The component's own entity.
    let component = scene
        .scene
        .world()
        .query::<&StaticMeshComponent>()
        .map(|(entity, _)| entity)
        .next()
        .expect("the mesh");
    let mut renderer = stage(&scene, CAMERA);
    let red = || {
        target
            .pixels()
            .chunks_exact(4)
            .filter(|p| p[0] > 60 && u32::from(p[0]) > 2 * u32::from(p[1].max(p[2])))
            .count()
    };
    target
        .until(&mut renderer, CAMERA, "the graph", |renderer| {
            !renderer.debug_pass_activity().is_empty()
        })
        .unwrap();
    settled_frames(8, |_| target.frames(&mut renderer, CAMERA, 1));
    assert_eq!(red(), 0, "the square is outside the view");

    for (x, shown) in [(0.0, true), (-40.0, false), (0.0, true)] {
        {
            let mut world = scene.scene.world_mut();
            let mut edited = world.get_mut::<StaticMeshComponent>(component).unwrap();
            let (vertices, bounds) = square(x);
            edited.vertices = vertices.into();
            edited.bounds_local = bounds;
        }
        if shown {
            target
                .until(&mut renderer, CAMERA, "the edited square", |_| red() > 100)
                .unwrap();
        } else {
            settled_frames(8, |_| target.frames(&mut renderer, CAMERA, 1));
            assert_eq!(red(), 0, "edited to x {x}, the square is still drawn");
        }
    }
}
