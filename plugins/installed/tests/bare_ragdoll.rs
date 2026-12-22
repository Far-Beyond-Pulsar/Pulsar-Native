//! A ragdoll on a skinned mesh with no animator, over the
//! installed plugins: the meshes hold the pose, physics drives it, and an
//! animator added or removed during play takes the mesh and gives it back.
//! Headless: the engine's own frame loop, no window and no GPU.

use std::time::Duration;

use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform};
use installed_plugins as _;
use installed_plugins::meshes_plugin::meshes_component::components::{
    held_pose, SkeletalMeshComponent,
};
use installed_plugins::physics_plugin::{simulated_counts, wait_idle, ColliderComponent};
use pulsar_core::TickMode;
use pulsar_game::tick::TickLoop;
use pulsar_reflection::{AssetKind as _, SkeletalMeshAssetKind, SkeletonAssetKind};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_scene_model::attachments::NewInstance;
use pulsar_world_registry::ComponentPayload;
use skeletal_assets::math::{Transform as BoneRest, Vec3};
use skeletal_assets::skeleton::{Bone, Skeleton};
use skeletal_assets::skmesh::{Joint, MeshLod, MeshSection, SkeletalMeshAsset, SkinnedVertex};

/// A two-bone skeleton (an arm above a root 2 m up), a mesh skinned to it and a
/// physics asset with a free body on each bone, in the open project. Returns
/// the mesh.
fn write_project(root: &std::path::Path) -> SkeletalMeshAsset {
    let index = engine_fs::open_project_file_index(root)
        .unwrap()
        .expect("local index");
    let write = |name: &str, bytes: Vec<u8>| {
        let path = root.join(name);
        std::fs::write(&path, bytes).unwrap();
        index.refresh_path(&path).unwrap();
        path
    };

    let bone = |id: &str, parent: Option<&str>, height: f32, scale: f32| Bone {
        id: id.into(),
        name: id.into(),
        parent: parent.map(str::to_string),
        bind_transform: BoneRest {
            translation: Vec3::new(0.0, height, 0.0),
            scale: Vec3::new(scale, scale, scale),
            ..BoneRest::IDENTITY
        },
    };
    // The root is scaled, as an armature root often is: the arm's offset is in
    // its units, and a rig must not lose the scale.
    let skeleton = skeletal_assets::assets::SkeletonAsset::new(Skeleton {
        bones: vec![
            bone("root", None, 2.0, 0.01),
            bone("arm", Some("root"), 100.0, 1.0),
        ],
    });
    let path = write("body.skeleton", skeleton.to_text().into_bytes());
    index
        .record_typed_asset_id(
            SkeletonAssetKind::KIND,
            skeleton.id.to_ref().as_str(),
            &path,
        )
        .unwrap();

    let joint = |bone: &str, height: f32| Joint {
        bone: bone.into(),
        inverse_bind: (glam::Mat4::from_translation(glam::Vec3::new(0.0, height, 0.0))
            * glam::Mat4::from_scale(glam::Vec3::splat(0.01)))
        .inverse()
        .to_cols_array(),
    };
    let vertex = |position: [f32; 3], joint: u16| SkinnedVertex {
        position,
        joints: [joint, 0, 0, 0],
        weights: [1.0, 0.0, 0.0, 0.0],
        ..Default::default()
    };
    let mut mesh = SkeletalMeshAsset::new(Some(skeleton.id.clone()));
    mesh.joints = vec![joint("root", 2.0), joint("arm", 3.0)];
    mesh.lods = vec![MeshLod {
        screen_size_threshold: 1.0,
        vertices: vec![
            vertex([0.0, 2.0, 0.0], 0),
            vertex([0.5, 2.0, 0.0], 0),
            vertex([0.0, 3.0, 0.0], 1),
        ],
        indices: vec![0, 1, 2],
        sections: vec![MeshSection {
            first_index: 0,
            index_count: 3,
            material_slot: 0,
        }],
    }];
    let path = write("body.skmesh", mesh.encode());
    index
        .record_typed_asset_id(
            SkeletalMeshAssetKind::KIND,
            mesh.id.to_ref().as_str(),
            &path,
        )
        .unwrap();

    let body = |bone: &str| {
        serde_json::json!({
            "bone_id": bone,
            "motion": "dynamic",
            "mass": 1.0,
            "shape": "sphere",
            "center": [0.0, 0.0, 0.0],
            "dimensions": [0.1, 0.1, 0.1],
        })
    };
    let physics = serde_json::json!({
        "version": 1,
        "skeletal_mesh": mesh.id.as_str(),
        "bodies": [body("root"), body("arm")],
        "constraints": [],
    });
    write("body.physasset", physics.to_string().into_bytes());
    mesh
}

fn frames(game: &mut TickLoop, count: usize) {
    for _ in 0..count {
        game.tick_once();
        wait_idle(game.session());
    }
}

fn with<R>(game: &TickLoop, f: impl FnOnce(&mut World) -> R) -> R {
    f(&mut game.scene_store.write().world)
}

/// How far each joint's skinned vertices have moved up from rest.
fn heights(game: &TickLoop, mesh: Entity) -> Vec<f32> {
    with(game, |world| {
        let component = world.get::<SkeletalMeshComponent>(mesh).unwrap();
        component.bone_palette.iter().map(|m| m[3][1]).collect()
    })
}

/// How much each joint scales its vertices.
fn scales(game: &TickLoop, mesh: Entity) -> Vec<f32> {
    with(game, |world| {
        let component = world.get::<SkeletalMeshComponent>(mesh).unwrap();
        component
            .bone_palette
            .iter()
            .map(|m| glam::Vec3::new(m[0][0], m[0][1], m[0][2]).length())
            .collect()
    })
}

#[test]
fn a_ragdoll_on_a_mesh_with_no_animator_falls_and_hands_over() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path().canonicalize().unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(root.display().to_string());
    let asset = write_project(&root);

    let mut game = TickLoop::new(
        TickMode::Fixed {
            dt: Duration::from_secs_f32(1.0 / 60.0),
        },
        0,
    );
    let (owner, mesh) = with(&game, |world| {
        // A collider far below: a physics component, which is what starts the
        // session's simulation.
        let floor = world
            .spawn_object(SpawnObject::new("Floor").with_id("floor"))
            .unwrap();
        world
            .get_mut::<Transform>(floor)
            .unwrap()
            .get_mut()
            .position = [0.0, -500.0, 0.0];
        pulsar_world_registry::attach_value(world, floor, ColliderComponent::default()).unwrap();

        let owner = world
            .spawn_object(SpawnObject::new("Dummy").with_id("dummy"))
            .unwrap();
        let mut component = SkeletalMeshComponent {
            mesh: Some(asset.id.to_ref()),
            ..Default::default()
        };
        component.attach_assets();
        let mesh = pulsar_world_registry::attach_value(world, owner, component).unwrap();
        (owner, mesh)
    });

    // The mesh and its skeleton load across frames.
    let mut waited = 0;
    while with(&game, |world| held_pose(world, mesh)).is_none() {
        frames(&mut game, 1);
        std::thread::sleep(Duration::from_millis(5));
        waited += 1;
        assert!(waited < 1000, "the skinned mesh never loaded");
    }

    frames(&mut game, 60);
    let fallen = heights(&game, mesh);
    assert_eq!(fallen.len(), 2);
    assert!(
        fallen.iter().all(|y| *y < -0.5),
        "both bones fall with no animator: {fallen:?}"
    );
    let size = scales(&game, mesh);
    assert!(
        size.iter().all(|s| (s - 1.0).abs() < 0.01),
        "the driven bones keep the armature's scale: {size:?}"
    );
    let ragdoll = simulated_counts(game.session());

    // An animator takes the mesh: the mesh's own rig goes.
    let animator = with(&game, |world| {
        pulsar_world_registry::place_component(
            world,
            owner,
            NewInstance::new("AnimationComponent"),
            ComponentPayload::Default,
        )
        .unwrap()
    });
    frames(&mut game, 10);
    assert!(
        with(&game, |world| held_pose(world, mesh)).is_none(),
        "the animator holds the pose"
    );
    let animated = simulated_counts(game.session());
    assert!(
        animated.0 <= ragdoll.0,
        "never two rigs for one mesh: {animated:?} against {ragdoll:?}"
    );

    // And gives it back.
    with(&game, |world| world.despawn(animator));
    frames(&mut game, 2);
    let taken_back = heights(&game, mesh);
    frames(&mut game, 60);
    let later = heights(&game, mesh);
    assert!(
        later.iter().zip(&taken_back).all(|(y, was)| *y < was - 0.5),
        "the ragdoll falls on from where the animator left it: {taken_back:?} then {later:?}"
    );
    assert_eq!(simulated_counts(game.session()), ragdoll);
}
