//! Cars whose wheels are bones of a skinned body: the vehicles plugin drives
//! the pose the meshes hold, over the real physics. Headless.

use crate::common::session::session;

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform};
use glam::{Mat4, Quat, Vec3};
use installed_plugins as _;
use installed_plugins::meshes_plugin::meshes_component::components::SkeletalMeshComponent;
use installed_plugins::physics_plugin::{wait_idle, ColliderComponent};
use installed_plugins::vehicles_plugin::vehicles_component::{files, VehicleComponent};
use pulsar_core::TickMode;
use pulsar_game::tick::TickLoop;
use pulsar_reflection::{AssetKind as _, SkeletalMeshAssetKind, SkeletonAssetKind};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_scene_model::attachments::NewInstance;
use pulsar_world_registry::pulsar_scene_model::hierarchy_transform::to_matrix;
use pulsar_world_registry::{attach_value, place_component, ComponentPayload};
use serde_json::{json, Value};
use skeletal_assets::assets::SkeletonAsset;
use skeletal_assets::math as bones;
use skeletal_assets::skeleton::{Bone, Skeleton};
use skeletal_assets::skmesh::{Joint, MeshLod, MeshSection, SkeletalMeshAsset, SkinnedVertex};

const HATCHBACK: &str = "examples/vehicles/hatchback.vehicle";
/// By name, where the file mounts each; the right ones look the other way.
const WHEELS: [(&str, [f32; 3], f32); 4] = [
    ("Wheel_FL", [-0.74, 0.31, -1.25], 0.0),
    ("Wheel_FR", [0.74, 0.31, -1.25], 180.0),
    ("Wheel_RL", [-0.74, 0.31, 1.25], 0.0),
    ("Wheel_RR", [0.74, 0.31, 1.25], 180.0),
];

struct Project {
    root: PathBuf,
    mesh: SkeletalMeshAsset,
}

/// The example car's files with a bone for each wheel, and a body to match.
fn project() -> &'static Project {
    static PROJECT: OnceLock<Project> = OnceLock::new();
    PROJECT.get_or_init(|| {
        let root = tempfile::tempdir().unwrap().keep().canonicalize().unwrap();
        let examples = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../vendor/vehicles/examples_assets/examples");
        for folder in ["vehicles", "wheels", "engines"] {
            std::fs::create_dir_all(root.join("examples").join(folder)).unwrap();
            for file in std::fs::read_dir(examples.join(folder)).unwrap().flatten() {
                let to = root.join("examples").join(folder).join(file.file_name());
                std::fs::copy(file.path(), to).unwrap();
            }
        }
        engine_state::EngineContext::new().set_global();
        engine_state::set_project_path(root.display().to_string());
        write(&root, HATCHBACK, &on_bones(&root, |name| name.to_owned()));
        let mesh = body(&root);
        Project { root, mesh }
    })
}

/// The process with [`project`] open in it.
fn open() -> std::sync::MutexGuard<'static, ()> {
    let session = session();
    let root = &project().root;
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(root.display().to_string());
    session
}

fn write(root: &Path, path: &str, file: &Value) {
    std::fs::write(root.join(path), file.to_string()).unwrap();
}

/// The example car, each wheel shown by the bone `named` for it.
fn on_bones(root: &Path, named: impl Fn(&str) -> String) -> Value {
    let text = std::fs::read_to_string(root.join(HATCHBACK)).unwrap();
    let mut file: Value = serde_json::from_str(&text).unwrap();
    let axles = file["axles"].as_array_mut().unwrap();
    for wheel in axles
        .iter_mut()
        .flat_map(|axle| axle["wheels"].as_array_mut().unwrap())
    {
        let name = format!("Wheel_{}", wheel["name"].as_str().unwrap());
        wheel["part"] = json!({ "bone": named(&name) });
    }
    file
}

/// A bone's id, which is not its name.
fn id(name: &str) -> String {
    format!("bone-{name}")
}

/// How each wheel's bone lies in the mesh at rest.
fn rest(wheel: usize) -> Mat4 {
    let (_, at, turned) = WHEELS[wheel];
    let turn = Quat::from_rotation_y(turned.to_radians());
    Mat4::from_scale_rotation_translation(Vec3::splat(0.01), turn, Vec3::from(at))
}

/// A skinned body: a root in centimetres, as armatures come, and a bone for
/// each wheel.
fn body(root: &Path) -> SkeletalMeshAsset {
    let index = engine_fs::open_project_file_index(root)
        .unwrap()
        .expect("local index");
    let save = |name: &str, bytes: Vec<u8>| {
        let path = root.join(name);
        std::fs::write(&path, bytes).unwrap();
        index.refresh_path(&path).unwrap();
        path
    };
    let mut skeleton = vec![Bone {
        id: id("Root"),
        name: "Root".into(),
        parent: None,
        bind_transform: bones::Transform {
            scale: bones::Vec3::new(0.01, 0.01, 0.01),
            ..bones::Transform::IDENTITY
        },
    }];
    skeleton.extend(WHEELS.map(|(name, [x, y, z], turned)| Bone {
        id: id(name),
        name: name.into(),
        parent: Some(id("Root")),
        bind_transform: bones::Transform {
            translation: bones::Vec3::new(x * 100.0, y * 100.0, z * 100.0),
            rotation: bones::Vec3::new(0.0, turned, 0.0),
            ..bones::Transform::IDENTITY
        },
    }));
    let skeleton = SkeletonAsset::new(Skeleton { bones: skeleton });
    let path = save("car.skeleton", skeleton.to_text().into_bytes());
    let kind = SkeletonAssetKind::KIND;
    index
        .record_typed_asset_id(kind, skeleton.id.to_ref().as_str(), &path)
        .unwrap();

    let mut mesh = SkeletalMeshAsset::new(Some(skeleton.id.clone()));
    mesh.joints = (0..WHEELS.len())
        .map(|wheel| Joint {
            bone: id(WHEELS[wheel].0),
            inverse_bind: rest(wheel).inverse().to_cols_array(),
        })
        .collect();
    let vertex = |joint: usize, y: f32| {
        let [x, height, z] = WHEELS[joint].1;
        SkinnedVertex {
            position: [x, height + y, z],
            joints: [joint as u16, 0, 0, 0],
            weights: [1.0, 0.0, 0.0, 0.0],
            ..Default::default()
        }
    };
    mesh.lods = vec![MeshLod {
        screen_size_threshold: 1.0,
        vertices: (0..WHEELS.len())
            .flat_map(|joint| [vertex(joint, 0.0), vertex(joint, 0.1), vertex(joint, 0.2)])
            .collect(),
        indices: (0..12).collect(),
        sections: vec![MeshSection {
            first_index: 0,
            index_count: 12,
            material_slot: 0,
        }],
        morphs: Vec::new(),
    }];
    let path = save("car.skmesh", mesh.encode());
    let kind = SkeletalMeshAssetKind::KIND;
    index
        .record_typed_asset_id(kind, mesh.id.to_ref().as_str(), &path)
        .unwrap();
    mesh
}

struct Level(TickLoop);

#[derive(Clone, Copy)]
struct Car {
    object: Entity,
    vehicle: Entity,
    mesh: Entity,
    scale: f32,
}

impl Level {
    /// One with a floor, its top at height 0.
    fn new() -> Self {
        project();
        let dt = Duration::from_secs_f32(1.0 / 60.0);
        let level = Self(TickLoop::new(TickMode::Fixed { dt }, 0));
        level.with(|world| {
            let floor = world
                .spawn_object(SpawnObject::new("Floor").with_id("floor"))
                .unwrap();
            place(world, floor, [0.0, -0.5, 0.0], 1.0);
            let mut collider = ColliderComponent::default();
            collider.half_extents = [5000.0, 0.5, 5000.0];
            attach_value(world, floor, collider).unwrap();
        });
        level
    }

    fn with<R>(&self, f: impl FnOnce(&mut World) -> R) -> R {
        f(&mut self.0.scene_store.write().world)
    }

    /// A car of the file `vehicle` whose object is drawn `scale` times as
    /// large. Its wheels belong where the file mounts them all the same.
    fn car(&self, vehicle: &str, scale: f32) -> Car {
        self.with(|world| {
            let object = world
                .spawn_object(SpawnObject::new("Car").with_id("car"))
                .unwrap();
            place(world, object, [0.0; 3], scale);
            let mut mesh = SkeletalMeshComponent::default();
            mesh.mesh = Some(project().mesh.id.to_ref());
            mesh.attach_assets();
            let mesh = attach_value(world, object, mesh).unwrap();
            let data = ComponentPayload::Json(json!({ "vehicle_asset": vehicle }));
            let class = NewInstance::new("VehicleComponent");
            let vehicle = place_component(world, object, class, data).unwrap();
            Car {
                object,
                vehicle,
                mesh,
                scale,
            }
        })
    }

    fn frame(&mut self) {
        self.0.tick_once();
        wait_idle(self.0.session());
    }

    fn run(&mut self, seconds: f32) {
        for _ in 0..(seconds * 60.0) as usize {
            self.frame();
        }
    }

    /// Until `done`; files are read beside the frames.
    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        for _ in 0..2000 {
            if done(self) {
                return;
            }
            self.frame();
            std::thread::sleep(Duration::from_millis(3));
        }
        panic!("never: {what}; {:?}", findings());
    }

    fn set(&self, car: &Car, set: impl FnOnce(&mut VehicleComponent)) {
        self.with(|world| set(&mut world.get_mut::<VehicleComponent>(car.vehicle).unwrap()));
    }

    fn speed(&self, car: &Car) -> f32 {
        self.with(|world| world.get::<VehicleComponent>(car.vehicle).unwrap().speed)
    }

    /// Where a wheel is drawn from its car's origin, metres along the car's
    /// axes, and how it is turned from rest.
    fn wheel(&self, car: &Car, wheel: usize) -> (Vec3, Quat) {
        self.with(|world| {
            let mesh = world.get::<SkeletalMeshComponent>(car.mesh).unwrap();
            let Some(palette) = mesh.bone_palette.get(wheel) else {
                return (Vec3::from(WHEELS[wheel].1) * car.scale, Quat::IDENTITY);
            };
            let bone = Mat4::from_cols_array_2d(palette) * rest(wheel);
            let (size, turn, at) = bone.to_scale_rotation_translation();
            assert!(
                (size - Vec3::splat(0.01)).length() < 1.0e-4,
                "it keeps its size: {size}"
            );
            let resting = rest(wheel).to_scale_rotation_translation().1;
            (at * car.scale, turn * resting.inverse())
        })
    }

    fn turned(&self, car: &Car, wheel: usize) -> f32 {
        let turn = self.wheel(car, wheel).1;
        2.0 * turn.w.abs().min(1.0).acos()
    }

    /// To the right: ahead (-Z) goes to +X, and only in front.
    fn steers(&mut self, car: &Car) {
        self.set(car, |car| car.steer = 1.0);
        self.run(1.0);
        for wheel in 0..4 {
            let ahead = self.wheel(car, wheel).1 * Vec3::NEG_Z;
            assert_eq!(ahead.x > 0.3, wheel < 2, "{wheel}: {ahead}");
        }
        self.set(car, |car| car.steer = 0.0);
        self.run(1.0);
    }
}

fn place(world: &mut World, object: Entity, position: [f64; 3], scale: f32) {
    let mut transform = world.get::<Transform>(object).unwrap().load();
    transform.position = position;
    transform.scale = [scale; 3];
    world.insert(object, Transform::new(transform));
}

fn findings() -> Vec<String> {
    let all = pulsar_findings::snapshot();
    let ours = all.get("Vehicles").cloned().unwrap_or_default();
    ours.iter().map(|finding| finding.shown_title()).collect()
}

/// They stand on the ground where the file mounts them, steer, roll, and are
/// given back when the vehicle goes; whatever the size of the object.
#[test]
fn bones_are_wheels() {
    let _session = open();
    for scale in [1.0, 2.0] {
        let mut level = Level::new();
        let car = level.car(HATCHBACK, scale);
        level.until("a wheel is steered", |level| {
            level.set(&car, |car| car.steer = 1.0);
            level.turned(&car, 0) > 0.3
        });
        level.set(&car, |car| car.steer = 0.0);
        level.run(1.5);
        let ground = level.with(|world| world.get::<Transform>(car.object).unwrap().load());
        let lean = to_matrix(&ground)
            .to_scale_rotation_translation()
            .1
            .as_quat();
        for (wheel, (name, mount, _)) in WHEELS.into_iter().enumerate() {
            let (at, turn) = level.wheel(&car, wheel);
            // It may stand a little nose down.
            let height = (lean * at).y + ground.position[1] as f32;
            assert!(
                (height - 0.31).abs() < 0.03,
                "{name}, {scale}: {height}, {at} of {ground:?}"
            );
            let aside = (at - Vec3::from(mount)) * Vec3::new(1.0, 0.0, 1.0);
            assert!(aside.length() < 0.02, "{name}, {scale}: {at}");
            assert!((turn * Vec3::X - Vec3::X).length() < 0.01, "{name}: {turn}");
        }
        level.steers(&car);

        level.set(&car, |car| car.throttle = 0.3);
        level.until("it rolls", |level| level.speed(&car) > 3.0);
        let before: Vec<Quat> = (0..4).map(|wheel| level.wheel(&car, wheel).1).collect();
        level.frame();
        for (wheel, before) in before.into_iter().enumerate() {
            // Its top goes ahead, by about v / r.
            let rolled = level.wheel(&car, wheel).1 * before.inverse();
            assert!((rolled * Vec3::Y).z < -0.05, "{wheel}: {rolled}");
            let angle = 2.0 * rolled.w.abs().min(1.0).acos();
            assert!((angle - 3.0 / 0.31 / 60.0).abs() < 0.04, "{wheel}: {angle}");
        }

        level.with(|world| world.despawn(car.vehicle));
        level.run(0.1);
        for (wheel, (name, mount, _)) in WHEELS.into_iter().enumerate() {
            let (at, turn) = level.wheel(&car, wheel);
            assert!(
                (at / scale - Vec3::from(mount)).length() < 1.0e-3,
                "{name}: {at}"
            );
            assert!(turn.w.abs() > 0.9999, "{name}: {turn}");
        }
    }
}

/// An animator takes the mesh and gives it back: the wheels go on.
#[test]
fn an_animator_comes_and_goes() {
    let _session = open();
    let mut level = Level::new();
    let car = level.car(HATCHBACK, 1.0);
    level.until("a wheel is steered", |level| {
        level.set(&car, |car| car.steer = 1.0);
        level.turned(&car, 0) > 0.3
    });
    let animator = level.with(|world| {
        let class = NewInstance::new("AnimationComponent");
        place_component(world, car.object, class, ComponentPayload::Default).unwrap()
    });
    level.run(0.5);
    level.with(|world| world.despawn(animator));
    level.set(&car, |car| car.steer = 0.0);
    level.run(1.0);
    level.steers(&car);
}

/// A file edited so that no bone is a wheel gives the bones back, and one that
/// names a bone the body lacks says so.
#[test]
fn a_file_that_names_other_bones() {
    let _session = open();
    let root = &project().root;
    let mut file = on_bones(root, |name| name.to_owned());
    file["id"] = json!("7e1c0000-00b0-4a00-9000-000000000001");
    write(root, "edited.vehicle", &file);
    let mut level = Level::new();
    let car = level.car("edited.vehicle", 1.0);
    level.until("a wheel is steered", |level| {
        level.set(&car, |car| car.steer = 1.0);
        level.turned(&car, 0) > 0.3
    });

    let axles = file["axles"].as_array_mut().unwrap();
    for wheel in axles
        .iter_mut()
        .flat_map(|axle| axle["wheels"].as_array_mut().unwrap())
    {
        let object = format!("No {}", wheel["name"].as_str().unwrap());
        wheel["part"] = json!({ "object": object });
    }
    axles[0]["wheels"][0]["part"] = json!({ "bone": "Wheel_Lost" });
    write(root, "edited.vehicle", &file);
    files::changed(&root.join("edited.vehicle"));
    level.until("the missing bone is named", |_| {
        findings().iter().any(|said| said.contains("Wheel_Lost"))
    });
    for wheel in 0..4 {
        assert!(level.turned(&car, wheel) < 0.01, "{wheel} is given back");
    }
}
