//! A model without a skin, animated by its nodes, from the source file to a
//! posed mesh in a game's world (#2384): the meshes import it, the animation
//! plugin plays it. `fixtures/door.gltf` is a still frame and a door two units
//! along x, which its clip `Open` turns 90 degrees about Y in one second.
//!
//! The expected positions follow from that turn: the door's far corner is one
//! unit along x from its hinge, so at an angle `a` it is at (2 + cos a, 0,
//! -sin a).
//! Its own test binary: the project path is a process global.

#![expect(clippy::disallowed_methods)]

use std::any::Any;
use std::time::Duration;

use asset_import::{importer_for, OptionValues, Previous};
use installed_plugins::meshes_plugin::meshes_component::components::SkeletalMeshComponent;
use installed_plugins::meshes_plugin::meshes_component::import::settings::RIG_NODE_ANIMATIONS;
use installed_plugins::meshes_plugin::meshes_component::mesh_materials::{
    MeshMaterialInstances, MeshMaterialRows,
};
use installed_plugins::skeletal_animation_plugin::animation_component::{
    run_animation_phase, AnimationComponent,
};
use pulsar_reflection::AssetRef;
use pulsar_scenedb::{Entity, World};

/// Every vertex the mesh shows: its joint's matrix of the palette it hands
/// the GPU times the vertex.
fn shown(world: &World, mesh: Entity) -> Vec<glam::Vec3> {
    let mesh = world.get::<SkeletalMeshComponent>(mesh).unwrap();
    mesh.vertices
        .iter()
        .zip(mesh.skin_vertices.iter())
        .map(|(vertex, skin)| {
            let joint = skin.joints[0] as usize;
            glam::Mat4::from_cols_array_2d(&mesh.bone_palette[joint])
                .transform_point3(vertex.position.into())
        })
        .collect()
}

/// Whether the door is open by `degrees`, and the frame where it always is.
#[track_caller]
fn assert_open(world: &World, mesh: Entity, degrees: f32) {
    let corners = shown(world, mesh);
    assert_eq!(corners.len(), 6);
    let (sin, cos) = degrees.to_radians().sin_cos();
    for corner in [
        glam::vec3(2.0 + cos, 0.0, -sin),
        glam::vec3(2.0, 1.0, 0.0),
        glam::vec3(1.0, 0.0, 0.0),
        glam::vec3(0.0, 1.0, 0.0),
    ] {
        assert!(
            corners.iter().any(|at| at.distance(corner) < 1e-4),
            "nothing at {corner} with the door open {degrees} degrees: {corners:?}"
        );
    }
}

#[test]
fn a_door_without_a_skin_plays_and_scrubs_its_clip_on_a_mesh_component() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path().canonicalize().unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(root.display().to_string());
    let source = root.join("door.gltf");
    std::fs::write(&source, include_str!("fixtures/door.gltf")).unwrap();
    let mut options = OptionValues::new();
    options.insert(RIG_NODE_ANIMATIONS.into(), Box::new(true));
    let imported = importer_for("gltf")
        .unwrap()
        .import(
            &source,
            &root.join("door.mesh"),
            &options,
            &Previous {
                project_root: &root,
                outputs: &[],
            },
        )
        .unwrap();
    let id = |kind: &str| {
        let output = imported.outputs.iter().find(|output| output.kind == kind);
        output.unwrap().id.clone().unwrap()
    };

    let mut world = World::new();
    let owner = world.spawn();
    let mut mesh = SkeletalMeshComponent::default();
    mesh.mesh = AssetRef::parse(&id("skmesh"));
    mesh.attach_assets();
    let mesh = pulsar_world_registry::attach_value(&mut world, owner, mesh).unwrap();
    let animator =
        pulsar_world_registry::attach_value(&mut world, owner, AnimationComponent::default())
            .unwrap();
    let call = |world: &mut World, name: &str, mut args: Vec<Box<dyn Any>>| {
        let component = pulsar_scenedb::component_id::<AnimationComponent>();
        world.call_component_method(animator, component, name, &mut args)
    };
    let settle = |world: &mut World, seconds: f32| {
        run_animation_phase(world, 0.0);
        assert!(world.resolve_assets_blocking(Duration::from_secs(30)));
        run_animation_phase(world, seconds);
    };

    // A script opens the door half way before anything has loaded.
    let clip = || Box::new(id("animseq")) as Box<dyn Any>;
    call(
        &mut world,
        "anim_scrub_sequence",
        vec![clip(), Box::new(0.5f32)],
    )
    .expect("scrub");
    settle(&mut world, 0.0);
    run_animation_phase(&mut world, 0.0);
    assert_open(&world, mesh, 45.0);
    // It stays there while time passes, and goes where the next time says.
    for _ in 0..5 {
        run_animation_phase(&mut world, 0.1);
    }
    assert_open(&world, mesh, 45.0);
    call(
        &mut world,
        "anim_scrub_sequence",
        vec![clip(), Box::new(1.0f32)],
    )
    .expect("scrub");
    run_animation_phase(&mut world, 0.1);
    assert_open(&world, mesh, 90.0);

    // Or the clip plays by itself, from the start or from a given time.
    call(
        &mut world,
        "anim_play_sequence",
        vec![clip(), Box::new(false)],
    )
    .expect("play");
    world
        .get_mut::<AnimationComponent>(animator)
        .unwrap()
        .playback_rate = 1.0;
    settle(&mut world, 0.25);
    assert_open(&world, mesh, 22.5);
    call(&mut world, "anim_set_sequence_time", vec![Box::new(0.5f32)]).expect("set the time");
    run_animation_phase(&mut world, 0.25);
    assert_open(&world, mesh, 67.5);

    let unknown = Box::new("00000000-0000-4000-8000-000000000000".to_string());
    assert!(call(
        &mut world,
        "anim_play_sequence",
        vec![unknown, Box::new(false)]
    )
    .is_err());

    // Each of its two materials has a row, or its section would not be drawn.
    let mut materials = MeshMaterialInstances::default();
    materials.step(&mut world);
    assert_eq!(world.get::<MeshMaterialRows>(mesh).unwrap().rows.len(), 2);
}
