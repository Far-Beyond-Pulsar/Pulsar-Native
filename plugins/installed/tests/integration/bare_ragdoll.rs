//! A ragdoll on a skinned mesh with no animator, over the
//! installed plugins: the meshes hold the pose, physics drives it, and an
//! animator added or removed during play takes the mesh and gives it back.
//! The example person is a ragdoll only in a project that asks for one.
//! Headless: the engine's own frame loop, no window and no GPU.

use crate::common::session::session;

use std::sync::MutexGuard;
use std::time::Duration;

use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform};
use installed_plugins as _;
use installed_plugins::meshes_plugin::meshes_component::components::{
    held_pose, SkeletalMeshComponent,
};
use installed_plugins::physics_plugin::{
    simulated_counts, wait_idle, ColliderComponent, RagdollComponent,
};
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
        morphs: Vec::new(),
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

fn open(project: &tempfile::TempDir) -> (MutexGuard<'static, ()>, std::path::PathBuf) {
    let one = session();
    let root = project.path().canonicalize().unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(root.display().to_string());
    (one, root)
}

/// A game with a collider far below: a physics component, which is what starts
/// the session's simulation. Returns an object of `mesh` in it.
fn game_with(mesh: &str) -> (TickLoop, Entity, Entity) {
    let dt = Duration::from_secs_f32(1.0 / 60.0);
    let game = TickLoop::new(TickMode::Fixed { dt }, 0);
    let (owner, mesh) = with(&game, |world| {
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
        let mut component = SkeletalMeshComponent::default();
        component.mesh = pulsar_reflection::AssetRef::parse(mesh);
        component.attach_assets();
        let mesh = pulsar_world_registry::attach_value(world, owner, component).unwrap();
        (owner, mesh)
    });
    (game, owner, mesh)
}

/// Frames until the mesh and its skeleton are there.
fn until_loaded(game: &mut TickLoop, mesh: Entity) {
    let mut waited = 0;
    while with(game, |world| held_pose(world, mesh)).is_none() {
        frames(game, 1);
        std::thread::sleep(Duration::from_millis(5));
        waited += 1;
        assert!(waited < 1000, "the skinned mesh never loaded");
    }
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
    let (_one, root) = open(&project);
    let asset = write_project(&root);
    let (mut game, owner, mesh) = game_with(asset.id.as_str());
    until_loaded(&mut game, mesh);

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

#[test]
fn a_ragdoll_is_turned_on_and_off() {
    let project = tempfile::tempdir().unwrap();
    let (_one, root) = open(&project);
    let asset = write_project(&root);
    let (mut game, owner, mesh) = game_with(asset.id.as_str());
    let ragdoll = with(&game, |world| {
        let component = RagdollComponent {
            get_up_seconds: 0.5,
            ..Default::default()
        };
        pulsar_world_registry::attach_value(world, owner, component).unwrap()
    });
    until_loaded(&mut game, mesh);
    let set = |game: &TickLoop, on: bool, weight: f32| {
        with(game, |world| {
            let mut held = world.get_mut::<RagdollComponent>(ragdoll).unwrap();
            held.ragdoll = on;
            held.blend_weight = weight;
        })
    };
    let at_rest = |heights: &[f32]| heights.iter().all(|y| y.abs() < 0.05);

    frames(&mut game, 30);
    assert!(
        at_rest(&heights(&game, mesh)),
        "a ragdoll that is off stands"
    );
    let off = simulated_counts(game.session());

    // On at no weight: simulated, but the animation is drawn.
    set(&game, true, 0.0);
    frames(&mut game, 30);
    // Its two bone colliders; rig bones are not among the bodies objects own.
    assert_eq!(simulated_counts(game.session()).1, off.1 + 2);
    assert!(at_rest(&heights(&game, mesh)));

    set(&game, true, 1.0);
    frames(&mut game, 30);
    let fallen = heights(&game, mesh);
    assert!(fallen.iter().all(|y| *y < -0.5), "{fallen:?}");
    let lying = with(&game, |world| {
        world.get::<RagdollComponent>(ragdoll).unwrap().lying_at
    });
    assert!(lying.is_some(), "the ragdoll says where it is");

    // Off: the bodies go at once, the pose over half a second.
    set(&game, false, 1.0);
    frames(&mut game, 15);
    assert_eq!(simulated_counts(game.session()), off);
    let halfway = heights(&game, mesh);
    assert!(
        halfway
            .iter()
            .zip(&fallen)
            .all(|(y, low)| y > low && *y < -0.05),
        "halfway up: {halfway:?} from {fallen:?}"
    );
    frames(&mut game, 40);
    assert!(at_rest(&heights(&game, mesh)));
}

/// The animation plugin's example person.
const PERSON: &str = "5ce1e7a1-0000-4000-8000-0000000000a1";

/// How far the bones of the example person have come off the bone they hang
/// on, and where its left elbow is.
fn person(
    game: &TickLoop,
    mesh: Entity,
    asset: &SkeletalMeshAsset,
    rest: &Skeleton,
) -> (f32, glam::Vec3) {
    let palette = with(game, |world| {
        let component = world.get::<SkeletalMeshComponent>(mesh).unwrap();
        component.bone_palette.clone()
    });
    let of = |bone: &str| asset.joints.iter().position(|joint| joint.bone == bone);
    let shown = |joint: usize, place: glam::Vec3| {
        glam::Mat4::from_cols_array_2d(&palette[joint]).transform_point3(place)
    };
    let mut apart = 0.0_f32;
    let mut elbow = glam::Vec3::ZERO;
    for bone in &rest.bones {
        let Some(joint) = of(&bone.id) else { continue };
        let bind = glam::Mat4::from_cols_array(&asset.joints[joint].inverse_bind).inverse();
        let place = bind.w_axis.truncate();
        if let Some(parent) = bone.parent.as_deref().and_then(of) {
            apart = apart.max(shown(joint, place).distance(shown(parent, place)));
        }
        if bone.id == "lower_arm_l" {
            elbow = shown(joint, place);
        }
    }
    (apart, elbow)
}

/// Opening a project with the plugins' examples in it makes nobody a ragdoll;
/// a copy of the example ragdoll that names the person does, in one piece.
#[test]
fn the_example_person_is_a_ragdoll_only_when_the_project_says_so() {
    let file = |path: &str| {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(path);
        std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
    };
    let examples = "../vendor/skm_editor/examples_assets/examples";
    let asset = file(&format!("{examples}/meshes/humanoid_blockout.skmesh"));
    let asset = SkeletalMeshAsset::decode(&asset).unwrap();
    let rest = file(&format!("{examples}/skeleton/humanoid.skeleton"));
    let rest = skeletal_assets::assets::SkeletonAsset::parse(std::str::from_utf8(&rest).unwrap());
    let rest = rest.unwrap().skeleton();
    let ragdoll = "../vendor/physics_plugin/examples_assets/examples/skeletal_physics";
    let ragdoll = file(&format!("{ragdoll}/humanoid_ragdoll.physasset"));

    for falls in [false, true] {
        let project = tempfile::tempdir().unwrap();
        let (_one, root) = open(&project);
        std::fs::write(root.join("Pulsar.toml"), "[project]\nname = \"t\"\n").unwrap();
        engine_fs::virtual_fs::mount_project(&root);
        pulsar_content::index_asset_ids(&root).unwrap();
        if falls {
            let mut copy: serde_json::Value = serde_json::from_slice(&ragdoll).unwrap();
            copy["skeletal_mesh"] = PERSON.into();
            let path = root.join("person.physasset");
            std::fs::write(&path, copy.to_string()).unwrap();
            let index = engine_fs::open_project_file_index(&root).unwrap().unwrap();
            index.refresh_path(&path).unwrap();
        }
        let (mut game, _, mesh) = game_with(PERSON);
        until_loaded(&mut game, mesh);
        let (_, elbow) = person(&game, mesh, &asset, &rest);
        let mut widest = 0.0_f32;
        for _ in 0..180 {
            frames(&mut game, 1);
            widest = widest.max(person(&game, mesh, &asset, &rest).0);
        }
        let hangs = elbow.y - person(&game, mesh, &asset, &rest).1.y;
        println!("falls {falls}: {widest} m apart at most, the elbow {hangs} m lower");
        assert!(widest < 0.05, "its bones come {widest} m apart");
        assert_eq!(hangs > 0.1, falls, "its elbow is {hangs} m lower");
        engine_fs::virtual_fs::unmount_project(&root);
    }
}

/// What a frame with many ragdolls costs, against the same people with their
/// ragdolls off: the game's tick and the physics step it waits for. Each runs
/// in a game of its own, its ragdolls as asked from the start. The person is
/// the test's two-bone one, so a ragdoll is two bodies.
///
/// cargo test --release -p installed_plugins --test integration what_ragdolls_cost -- --ignored --nocapture
#[test]
#[ignore = "benchmark"]
fn what_ragdolls_cost() {
    for count in [10usize, 100, 500] {
        for on in [false, true] {
            let project = tempfile::tempdir().unwrap();
            let (_one, root) = open(&project);
            let asset = write_project(&root);
            let (mut game, owner, mesh) = game_with(asset.id.as_str());
            let people = with(&game, |world| {
                // Something to land on, wider than the crowd.
                let ground = world
                    .spawn_object(SpawnObject::new("Ground").with_id("ground"))
                    .unwrap();
                world
                    .get_mut::<Transform>(ground)
                    .unwrap()
                    .get_mut()
                    .position = [0.0, -1.0, 0.0];
                let mut collider = ColliderComponent::default();
                collider.half_extents = [200.0, 0.5, 200.0];
                pulsar_world_registry::attach_value(world, ground, collider).unwrap();

                let mut people = vec![(owner, mesh)];
                for i in 1..count {
                    let id = format!("dummy{i}");
                    let owner = world
                        .spawn_object(SpawnObject::new("Dummy").with_id(&id))
                        .unwrap();
                    world
                        .get_mut::<Transform>(owner)
                        .unwrap()
                        .get_mut()
                        .position = [(i % 25) as f64 * 3.0, 0.0, (i / 25) as f64 * 3.0];
                    let mut component = SkeletalMeshComponent::default();
                    component.mesh = pulsar_reflection::AssetRef::parse(asset.id.as_str());
                    component.attach_assets();
                    let mesh =
                        pulsar_world_registry::attach_value(world, owner, component).unwrap();
                    people.push((owner, mesh));
                }
                for &(owner, _) in &people {
                    let component = RagdollComponent {
                        ragdoll: on,
                        ..Default::default()
                    };
                    pulsar_world_registry::attach_value(world, owner, component).unwrap();
                }
                people
            });
            for &(_, mesh) in &people {
                until_loaded(&mut game, mesh);
            }
            let median = |game: &mut TickLoop, count: usize| {
                let mut times: Vec<f64> = (0..count)
                    .map(|_| {
                        let start = std::time::Instant::now();
                        frames(game, 1);
                        start.elapsed().as_secs_f64() * 1e3
                    })
                    .collect();
                times.sort_by(f64::total_cmp);
                times[count / 2]
            };
            let early = median(&mut game, 40);
            frames(&mut game, 300);
            let late = median(&mut game, 300);
            // Ragdolls have fallen from where they stood; the others have not.
            for &(_, mesh) in &people {
                let fallen = heights(&game, mesh).iter().all(|y| *y < -0.5);
                assert_eq!(fallen, on, "{:?}", heights(&game, mesh));
            }
            let what = if on { "ragdolls" } else { "off" };
            println!(
                "RAGDOLL {count} people, {what}: {early:.4} ms a frame at first, {late:.4} ms later"
            );
        }
    }
}
