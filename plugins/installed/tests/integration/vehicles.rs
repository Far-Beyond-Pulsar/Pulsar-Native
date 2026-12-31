//! Cars in a level: the vehicles plugin over the real physics, meshes and
//! input plugins, without a window.

use crate::common::session::session;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform};
use glam::{DQuat, DVec3, EulerRot};
use installed_plugins as _;
use installed_plugins::physics_plugin::{simulated_counts, wait_idle};
use installed_plugins::vehicles_plugin::vehicles_component::{files, VehicleComponent};
use installed_plugins::voxel_plugin::voxel_component::{
    data::{VoxelBrushEdit, VoxelBrushOp, VoxelBrushShape},
    runtime::wait_for_voxel_worlds,
    VoxelSurface, VoxelTerrainComponent, VoxelTerrainLayersComponent,
};
use pulsar_events::{EventHub, FlushPoint};
use pulsar_scenedb::{Entity, World};
use pulsar_script_vm::{Host, NativeRegistry, ScriptValue, Value as ScriptArgument};
use pulsar_world_registry::pulsar_scene_model::attachments::{self, NewInstance};
use pulsar_world_registry::{
    attach_records, attach_value, component_records, get_component_property, place_component,
    set_component_property, tick_live_components, ComponentPayload, ComponentRuntimeState,
};
use serde_json::{json, Value};
use vehicles_sim::bench::{self, Outcome, Test};

const FRAME: f32 = 1.0 / 60.0;
const KMH_100: f32 = 100.0 / 3.6;
const HATCHBACK: &str = "examples/vehicles/hatchback.vehicle";
const WHEELS: [&str; 4] = ["Wheel_FL", "Wheel_FR", "Wheel_RL", "Wheel_RR"];

/// The project of all these tests: the plugin's example files, and grounds.
fn project() -> &'static Path {
    static PROJECT: OnceLock<PathBuf> = OnceLock::new();
    PROJECT.get_or_init(|| {
        let root = tempfile::tempdir().unwrap().keep();
        let examples = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../vendor/vehicles/examples_assets/examples");
        for folder in ["vehicles", "wheels", "engines"] {
            std::fs::create_dir_all(root.join("examples").join(folder)).unwrap();
            for file in std::fs::read_dir(examples.join(folder)).unwrap().flatten() {
                let to = root.join("examples").join(folder).join(file.file_name());
                std::fs::copy(file.path(), to).unwrap();
            }
        }
        for surface in ["ice", "grass", "sand", "concrete"] {
            let material = json!({ "version": 1, "friction": 0.6, "surface": surface });
            write(&root, &format!("{surface}.physmat"), &material);
        }
        root
    })
}

/// The process with [`project`] open in it.
fn open() -> std::sync::MutexGuard<'static, ()> {
    let session = session();
    let root = project();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(root.display().to_string());
    session
}

fn write(root: &Path, path: &str, file: &Value) {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, file.to_string()).unwrap();
}

fn read(path: &str) -> Value {
    let text = std::fs::read_to_string(project().join(path)).unwrap();
    serde_json::from_str(&text).unwrap()
}

struct Level {
    world: World,
    state: ComponentRuntimeState,
    hub: EventHub,
}

impl Drop for Level {
    fn drop(&mut self) {
        pulsar_world_registry::end_session(&mut self.world, &self.hub, &mut self.state);
    }
}

impl Level {
    fn new() -> Self {
        project();
        let mut world = World::new();
        world.attach_change_tracker(pulsar_scenedb::SharedChangeTracker::new());
        Self {
            world,
            state: ComponentRuntimeState::default(),
            hub: EventHub::new(),
        }
    }

    /// One with a wide level floor of `surface`, its top at height 0.
    fn floored(surface: &str) -> Self {
        let mut level = Self::new();
        level.ground(
            "floor",
            [0.0, -0.5, 0.0],
            0.0,
            [5000.0, 0.5, 5000.0],
            surface,
        );
        level
    }

    fn object(&mut self, name: &str, position: [f64; 3], pitch: f32) -> Entity {
        let object = self
            .world
            .spawn_object(SpawnObject::new(name).with_id(name))
            .unwrap();
        let mut transform = self.world.get::<Transform>(object).unwrap().load();
        transform.position = position;
        transform.rotation = [pitch, 0.0, 0.0];
        self.world.insert(object, Transform::new(transform));
        object
    }

    fn place(&mut self, object: Entity, class: &str, data: Value) -> Entity {
        let data = ComponentPayload::Json(data);
        place_component(&mut self.world, object, NewInstance::new(class), data).unwrap()
    }

    /// A box that never moves; a positive `pitch` rises ahead (-Z).
    fn ground(&mut self, name: &str, at: [f64; 3], pitch: f32, half: [f32; 3], surface: &str) {
        let object = self.object(name, at, pitch);
        let material = format!("{surface}.physmat");
        let data = json!({ "half_extents": half, "physics_material": material });
        self.place(object, "ColliderComponent", data);
    }

    /// A car and its wheels; the object and its vehicle component.
    fn car(&mut self, name: &str, at: [f64; 3], pitch: f32, data: Value) -> Car {
        let object = self.object(name, at, pitch);
        let mut own = json!({ "vehicle_asset": HATCHBACK });
        for (key, value) in data.as_object().unwrap() {
            own[key] = value.clone();
        }
        let vehicle = self.place(object, "VehicleComponent", own);
        for wheel in WHEELS {
            let part = SpawnObject::new(wheel).with_id(format!("{name}/{wheel}"));
            let part = part.with_parent(Some(object));
            let part = self.world.spawn_object(part).unwrap();
            let mesh = json!({ "mesh_asset": "meshes/primitives/SM_Cylinder.fbx" });
            self.place(part, "StaticMeshComponent", mesh);
        }
        Car { object, vehicle }
    }

    fn frame(&mut self) {
        tick_live_components(&mut self.world, &self.hub, FRAME, 1, &mut self.state);
        wait_idle(&self.state);
        self.hub.flush(FlushPoint::AfterSystems);
    }

    fn run(&mut self, seconds: f32) {
        for _ in 0..(seconds / FRAME).round() as usize {
            self.frame();
        }
    }

    /// Until every one of `cars` has its files and drives.
    fn ready(&mut self, cars: &[Car]) {
        let until = Instant::now() + Duration::from_secs(20);
        while cars.iter().any(|car| self.vehicle(car).kept.live.is_none()) {
            assert!(
                Instant::now() < until,
                "a car never drove: {:?}",
                findings()
            );
            self.frame();
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn vehicle(&self, car: &Car) -> &VehicleComponent {
        self.world.get::<VehicleComponent>(car.vehicle).unwrap()
    }

    fn set(&mut self, car: &Car, set: impl FnOnce(&mut VehicleComponent)) {
        set(&mut self.world.get_mut::<VehicleComponent>(car.vehicle).unwrap());
    }

    fn at(&self, object: Entity) -> DVec3 {
        DVec3::from(self.world.get::<Transform>(object).unwrap().load().position)
    }

    /// How upright `car` stands: 1, on its roof -1.
    fn upright(&self, car: &Car) -> f64 {
        let [x, y, z] = self
            .world
            .get::<Transform>(car.object)
            .unwrap()
            .load()
            .rotation;
        let [x, y, z] = [x, y, z].map(|angle| f64::from(angle).to_radians());
        (DQuat::from_euler(EulerRot::YXZ, y, x, z) * DVec3::Y).y
    }

    fn of(&self, object: Entity, class: &str) -> Vec<Entity> {
        let all = attachments::instances(&self.world, object).into_iter();
        let is = |instance: &Entity| {
            attachments::meta(&self.world, *instance).is_some_and(|m| m.class_name == class)
        };
        all.filter(is).collect()
    }

    fn property(&self, object: Entity, class: &str, name: &str) -> Value {
        let instance = self.of(object, class)[0];
        get_component_property(&self.world, instance, class, 0, name).unwrap()
    }

    /// Drive until `done`, at most `seconds`; how long it took.
    fn until(&mut self, seconds: f32, mut done: impl FnMut(&Self) -> bool) -> f32 {
        for frame in 0..(seconds / FRAME) as usize {
            if done(self) {
                return frame as f32 * FRAME;
            }
            self.frame();
        }
        panic!("not within {seconds} s");
    }
}

#[derive(Clone, Copy)]
struct Car {
    object: Entity,
    vehicle: Entity,
}

fn findings() -> Vec<String> {
    let all = pulsar_findings::snapshot();
    let ours = all.get("Vehicles").cloned().unwrap_or_default();
    ours.iter().map(|finding| finding.shown_title()).collect()
}

fn spec() -> Arc<vehicles_sim::VehicleSpec> {
    let files = files::ProjectFiles::new(project().to_path_buf());
    let text = std::fs::read_to_string(project().join(HATCHBACK)).unwrap();
    let file: vehicles_assets::VehicleFile = vehicles_assets::Document::load(&text).unwrap();
    let resolved = vehicles_assets::resolve(&file, &files, &vehicles_assets::Overrides::default());
    resolved.unwrap().vehicle.spec
}

fn benched(test: Test) -> Outcome {
    let spec = spec();
    let surface = spec.surfaces.index("concrete");
    bench::run(spec, test, surface).unwrap().outcome
}

fn near(got: f32, want: f32, share: f32) {
    assert!(
        (got - want).abs() <= want.abs() * share,
        "{got} is not {want}"
    );
}

// ── Driving ─────────────────────────────────────────────────────────────────

#[test]
fn a_car_drives_and_stops() {
    let _session = open();
    let mut level = Level::floored("concrete");
    let car = level.car("car", [0.0, 0.0, 0.0], 0.0, json!({}));
    level.ready(&[car]);
    level.run(1.0);
    assert_eq!(level.vehicle(&car).grounded_wheels, 4);
    assert!(
        level.at(car.object).length() < 0.1,
        "it stands: {}",
        level.at(car.object)
    );

    // As the vehicle editor's test drive says.
    let Outcome::Launch {
        seconds: Some(want),
        ..
    } = benched(Test::Launch)
    else {
        panic!()
    };
    level.set(&car, |car| car.throttle = 1.0);
    let took = level.until(30.0, |level| level.vehicle(&car).speed >= KMH_100);
    near(took, want, 0.05);
    assert!(level.at(car.object).z < -50.0, "forwards");

    let Outcome::Brake {
        distance: Some(want),
        ..
    } = benched(Test::Brake)
    else {
        panic!()
    };
    // As the bench: it rolls for 0.3 s, and the way counts from the first step
    // with the pedal down.
    level.set(&car, |car| car.throttle = 0.0);
    level.run(0.3);
    level.set(&car, |car| car.brake = 1.0);
    level.frame();
    let from = level.at(car.object);
    level.until(10.0, |level| level.vehicle(&car).speed < 0.05);
    near((level.at(car.object) - from).length() as f32, want, 0.07);

    // Backwards, and round a bend to the right.
    level.set(&car, |car| {
        (car.throttle, car.brake, car.steer) = (-0.5, 0.0, 0.0)
    });
    level.until(6.0, |level| level.vehicle(&car).forward_speed < -2.0);
    assert_eq!(level.vehicle(&car).gear, -1);
    level.set(&car, |car| car.throttle = 0.4);
    level.until(10.0, |level| level.vehicle(&car).forward_speed > 5.0);
    let x = level.at(car.object).x;
    level.set(&car, |car| car.steer = 0.5);
    level.run(1.5);
    assert!(level.at(car.object).x > x + 0.5);
    assert!(level.vehicle(&car).lateral_g > 0.05);
}

/// Its trunk is part of a foliage volume, and no object.
#[test]
fn a_car_ends_at_a_painted_tree() {
    let _session = open();
    let mut level = Level::floored("concrete");
    super::foliage_solid::paint(project(), &[[0.0, -20.0]]);
    let forest = level.object("forest", [0.0; 3], 0.0);
    super::foliage_solid::show(&mut level.world, forest);
    let car = level.car("car", [0.0, 0.0, 0.0], 0.0, json!({}));
    let free = level.car("free", [8.0, 0.0, 0.0], 0.0, json!({}));
    level.ready(&[car, free]);
    for car in [car, free] {
        level.set(&car, |car| car.throttle = 1.0);
    }
    let mut fastest: f32 = 0.0;
    level.until(20.0, |level| {
        fastest = fastest.max(level.vehicle(&car).speed);
        level.at(free.object).z < -60.0
    });
    assert!(fastest > 5.0, "it drove at {fastest} m/s");
    let ended = level.at(car.object);
    assert!(ended.z > -20.0 && ended.z < -10.0, "the car is at {ended}");
}

#[test]
fn top_speed_is_the_benchs() {
    let _session = open();
    let mut level = Level::floored("concrete");
    let car = level.car("car", [0.0, 0.0, 0.0], 0.0, json!({ "throttle": 1.0 }));
    level.ready(&[car]);
    level.run(75.0);
    let spec = spec();
    let mut bench = bench::Bench::new(spec.clone(), bench::Track::LEVEL).unwrap();
    bench.surface = spec.surfaces.index("concrete");
    let controls = vehicles_sim::Controls {
        throttle: 1.0,
        selector: vehicles_sim::Selector::Drive,
        engine_on: true,
        ..Default::default()
    };
    let step = vehicles_sim::Step {
        seconds: FRAME,
        gravity: glam::Vec3::new(0.0, -9.81, 0.0),
        inner_rate: 480.0,
    };
    for _ in 0..75 * 60 {
        bench.step(&controls, &step);
    }
    near(
        level.vehicle(&car).speed,
        bench.body().linear.length(),
        0.02,
    );
}

#[test]
fn surfaces_grip_as_the_wheel_file_says() {
    let _session = open();
    let stop = |surface: &str, start: f32| {
        let mut level = Level::floored(surface);
        let car = level.car("car", [0.0, 0.0, 0.0], 0.0, json!({}));
        level.ready(&[car]);
        level.set(&car, |car| car.throttle = 1.0);
        level.until(60.0, |level| level.vehicle(&car).speed > start);
        level.set(&car, |car| (car.throttle, car.brake) = (0.0, 1.0));
        let from = level.at(car.object);
        level.until(60.0, |level| level.vehicle(&car).speed < 0.1);
        (level.at(car.object) - from).length() as f32
    };
    let [concrete, grass, ice] = ["concrete", "grass", "ice"].map(|surface| {
        // Where the ABS's pulses fall changes a stop by up to a tenth.
        let starts = [9.6, 9.8, 10.0, 10.2, 10.4];
        let got = starts.map(|start| stop(surface, start)).iter().sum::<f32>();
        let want = starts.map(|start| benched_stop(surface, start));
        let want = want.iter().sum::<f32>();
        near(got, want, 0.1);
        got
    });
    assert!(concrete < grass && grass < ice, "{concrete} {grass} {ice}");
}

/// The same stop from `start` m/s without physics: metres.
fn benched_stop(surface: &str, start: f32) -> f32 {
    let spec = spec();
    let mut bench = bench::Bench::new(spec.clone(), bench::Track::LEVEL).unwrap();
    bench.surface = spec.surfaces.index(surface);
    let step = vehicles_sim::Step {
        seconds: FRAME,
        gravity: glam::Vec3::new(0.0, -9.81, 0.0),
        inner_rate: 480.0,
    };
    let mut controls = vehicles_sim::Controls {
        throttle: 1.0,
        selector: vehicles_sim::Selector::Drive,
        engine_on: true,
        ..Default::default()
    };
    let mut metres = 0.0;
    for _ in 0..120 * 60 {
        bench.step(&controls, &step);
        let speed = bench.body().linear.length();
        if controls.brake > 0.0 {
            metres += speed * FRAME;
            if speed < 0.1 {
                return metres;
            }
        } else if speed > start {
            (controls.throttle, controls.brake) = (0.0, 1.0);
        }
    }
    panic!("no stop on {surface}");
}

#[test]
fn a_kerb_is_climbed_and_a_ramp_jumped() {
    let _session = open();
    let mut level = Level::floored("concrete");
    level.ground(
        "kerb",
        [0.0, 0.05, -40.0],
        0.0,
        [5.0, 0.05, 20.0],
        "concrete",
    );
    let car = level.car("car", [0.0, 0.0, 0.0], 0.0, json!({}));
    level.ready(&[car]);
    level.set(&car, |car| car.throttle = 0.3);
    level.until(20.0, |level| level.at(car.object).z < -28.0);
    assert!(
        (level.at(car.object).y - 0.1).abs() < 0.08,
        "{}",
        level.at(car.object)
    );
    assert!(level.upright(&car) > 0.99);

    // 8 m at 10 degrees, far beyond the kerb.
    let heard = Arc::new(Mutex::new(Vec::new()));
    let ids = ["wheel_left_ground", "wheel_landed"].map(|event| {
        let name = format!("vehicles::VehicleComponent.{event}");
        level.hub.descriptor_by_name(&name).unwrap().id
    });
    let mut listening = Vec::new();
    for id in ids {
        use pulsar_events::gamma::{Channel, SubscribeOptions};
        let heard = heard.clone();
        let of = SubscribeOptions::channel(Channel::Entity(car.object.bits()));
        let bus = level.hub.bus();
        listening.push(bus.subscribe_dyn(id, of, move |_| heard.lock().unwrap().push(id)));
    }
    let a = 10.0_f64.to_radians();
    let ramp = [0.0, 4.0 * a.sin() - 0.2 * a.cos(), -200.0 - 4.0 * a.cos()];
    level.ground("ramp", ramp, 10.0, [4.0, 0.2, 4.0], "concrete");
    level.set(&car, |car| car.throttle = 1.0);
    level.until(30.0, |level| level.at(car.object).z < -205.0);
    let flew = level.until(10.0, |level| level.vehicle(&car).grounded_wheels == 0);
    level.until(10.0, |level| level.vehicle(&car).grounded_wheels == 4);
    level.run(1.0);
    assert!(flew < 2.0 && level.upright(&car) > 0.98);
    assert!(
        level.at(car.object).y.abs() < 0.1,
        "{}",
        level.at(car.object)
    );
    let heard = heard.lock().unwrap();
    assert!(ids.iter().all(|id| heard.contains(id)), "{heard:?}");
}

/// Down a slipway into still water: the water carries the body, the wheels
/// leave the ground and it floats upright, as deep as it weighs.
#[test]
fn a_car_driven_into_water_floats() {
    const SEA: f64 = -0.3;
    let _session = open();
    let mut level = Level::new();
    // The quay ends at z = -5; from there the slipway goes 10 m down.
    level.ground("quay", [0.0, -0.5, 7.5], 0.0, [10.0, 0.5, 12.5], "concrete");
    let a = 10.0_f64.to_radians();
    let slipway = [0.0, -30.0 * a.sin() - 0.5 * a.cos(), -5.0 - 30.0 * a.cos()];
    level.ground("slipway", slipway, -10.0, [10.0, 0.5, 30.0], "concrete");
    let sea = level.object("sea", [0.0; 3], 0.0);
    let water = json!({
        "bounded": false, "surface_height_offset": SEA, "wave_amplitude": 0.0,
    });
    level.place(sea, "WaterVolumeComponent", water);

    let car = level.car("car", [0.0, 0.0, 0.0], 0.0, json!({}));
    level.ready(&[car]);
    level.run(1.0);
    assert_eq!(level.vehicle(&car).grounded_wheels, 4, "dry on the quay");

    level.set(&car, |car| car.throttle = 0.3);
    level.until(30.0, |level| {
        level.at(car.object).z < -8.0 && level.vehicle(&car).grounded_wheels == 0
    });
    level.set(&car, |car| car.throttle = 0.0);
    level.run(20.0);

    assert_eq!(level.vehicle(&car).grounded_wheels, 0, "it is afloat");
    assert!(level.upright(&car) > 0.98);
    // 1150 kg in a box 1.7 m by 3.8 m is 0.18 m under; the box begins 0.35 m
    // above the car's origin.
    let under = SEA - level.at(car.object).y;
    assert!((under - 0.53).abs() < 0.15, "{}", level.at(car.object));
}

#[test]
fn a_hill_is_climbed_and_held() {
    let _session = open();
    let mut level = Level::new();
    level.ground(
        "hill",
        [0.0, 0.0, 0.0],
        15.0,
        [20.0, 0.5, 500.0],
        "concrete",
    );
    // On its surface, which passes 0.5 / cos(15) above the origin.
    let car = level.car("car", [0.0, 0.5176, 0.0], 15.0, json!({ "brake": 1.0 }));
    level.ready(&[car]);
    level.run(2.0);
    let stood = level.at(car.object);
    level.run(10.0);
    let slid = (level.at(car.object) - stood).length();
    assert!(slid < 0.01, "{slid}");
    level.set(&car, |car| (car.brake, car.throttle) = (0.0, 1.0));
    level.run(4.0);
    assert!(
        level.at(car.object).y > stood.y + 2.0,
        "{}",
        level.at(car.object)
    );
}

#[test]
fn a_car_on_its_roof_is_put_back() {
    let _session = open();
    let mut level = Level::floored("concrete");
    let car = level.car("car", [0.0, 0.0, 0.0], 0.0, json!({}));
    level.ready(&[car]);
    level.run(0.5);
    // As a crash leaves it: the transform is written, the body follows.
    let mut turned = level.world.get::<Transform>(car.object).unwrap().load();
    turned.position[1] = 2.0;
    turned.rotation = [0.0, 0.0, 180.0];
    level.world.insert(car.object, Transform::new(turned));
    level.run(4.0);
    assert!(level.upright(&car) < 0.0, "{}", level.upright(&car));
    assert!(level.at(car.object).y > 0.5, "its hull is solid");
    // As a script does.
    let natives = NativeRegistry::with_engine_natives();
    let mut call = |name: &str, args: &mut [ScriptArgument]| {
        let native = natives.get(name).unwrap_or_else(|| panic!("no {name}"));
        let mut host = Host::new(&mut level.world, Entity::DANGLING);
        native.call(&mut host, args).unwrap()
    };
    let vehicle = call("VehicleComponent::of", &mut [car.object.into_value()]);
    call("VehicleComponent::reset_upright", &mut [vehicle]);
    level.run(2.0);
    assert!(level.upright(&car) > 0.99);
    assert_eq!(level.vehicle(&car).grounded_wheels, 4);
}

/// Voxel ground 2 m up, over the seams of many blocks and chunks, into a dip
/// that was dug out of it and out again.
#[test]
fn a_car_drives_over_voxel_ground_and_through_a_dug_dip() {
    let _session = open();
    for surface in [VoxelSurface::Blocks, VoxelSurface::Smooth] {
        let mut level = Level::new();
        let ground = level.world.spawn();
        let mut terrain = VoxelTerrainComponent::plane(512.0);
        terrain.surface = surface;
        // 0.1 m deep, from z -33 to -27.
        let dip = VoxelBrushEdit {
            center: [0.0, 4.9, -30.0],
            radius: 3.0,
            shape: VoxelBrushShape::Cube,
            op: VoxelBrushOp::Remove,
            material: 0,
            height: 0.0,
        };
        terrain.edits.push(0, dip);
        attach_value(&mut level.world, ground, terrain).unwrap();
        attach_value(
            &mut level.world,
            ground,
            VoxelTerrainLayersComponent::flat(2.0),
        )
        .unwrap();
        assert!(wait_for_voxel_worlds(
            &mut level.world,
            Duration::from_secs(120)
        ));
        let car = level.car("car", [0.0, 2.0, 0.0], 0.0, json!({}));
        level.ready(&[car]);
        // The ground a body needs is read off the frame.
        let step = |level: &mut Level| {
            level.frame();
            std::thread::sleep(Duration::from_millis(1));
        };
        for _ in 0..120 {
            step(&mut level);
        }
        let stood = level.at(car.object).y;
        assert!(
            (stood - 2.0).abs() < 0.15,
            "{surface:?}: it stands at {stood}"
        );
        assert_eq!(level.vehicle(&car).grounded_wheels, 4, "{surface:?}");

        level.set(&car, |car| car.throttle = 0.3);
        let (mut lowest, mut frames) = (stood, 0);
        while level.at(car.object).z > -55.0 {
            frames += 1;
            assert!(
                frames < 1800,
                "{surface:?}: stuck at {}",
                level.at(car.object)
            );
            step(&mut level);
            let at = level.at(car.object);
            assert!(
                (at.y - stood).abs() < 0.25 && level.upright(&car) > 0.98,
                "{surface:?}: thrown or sunk at {at}"
            );
            if (-32.0..-28.0).contains(&at.z) {
                lowest = lowest.min(at.y);
            }
        }
        assert!(
            lowest < stood - 0.04,
            "{surface:?}: it went down to {lowest}, from {stood}"
        );
        let out = level.at(car.object);
        assert!(
            (out.y - stood).abs() < 0.06 && out.x.abs() < 2.0,
            "{surface:?}: it left the dip at {out}"
        );
        assert_eq!(level.vehicle(&car).grounded_wheels, 4, "{surface:?}");
    }
}

// ── What it shows ───────────────────────────────────────────────────────────

#[test]
fn wheels_are_shown_where_they_are() {
    let _session = open();
    let mut level = Level::floored("concrete");
    let car = level.car("car", [0.0, 0.0, 0.0], 0.0, json!({}));
    level.ready(&[car]);
    level.run(1.5);
    let wheels = level.world.children_of(Some(car.object));
    assert_eq!(wheels.len(), 4);
    for wheel in &wheels {
        let height = level.at(*wheel).y + level.at(car.object).y;
        assert!(
            (height - 0.31).abs() < 0.03,
            "its tread is on the ground: {height}"
        );
    }
    let turn = |level: &Level| {
        let turned = level
            .world
            .get::<Transform>(wheels[0])
            .unwrap()
            .load()
            .rotation;
        let [x, y, z] = turned.map(|angle| f64::from(angle).to_radians());
        DQuat::from_euler(EulerRot::YXZ, y, x, z)
    };
    // To the right: ahead (-Z) goes to +X.
    level.set(&car, |car| car.steer = 1.0);
    level.run(1.0);
    assert!((turn(&level) * DVec3::X).z > 0.3, "{:?}", turn(&level));
    level.set(&car, |car| (car.steer, car.throttle) = (0.0, 0.3));
    level.until(10.0, |level| level.vehicle(&car).speed > 3.0);
    let before = turn(&level);
    level.frame();
    // Rolling forwards its top goes ahead, by about v / r.
    let turned = turn(&level) * before.inverse();
    assert!((turned * DVec3::Y).z < -0.05, "{turned:?}");
    assert!((turned.w.abs().min(1.0).acos() * 2.0 - 3.0 / 0.31 / 60.0).abs() < 0.03);
}

#[test]
fn what_is_missing_is_said_by_name() {
    let _session = open();
    let mut level = Level::floored("concrete");
    let car = level.car("My Car", [0.0, 0.0, 0.0], 0.0, json!({}));
    let wheel = level.world.children_of(Some(car.object))[0];
    level.world.despawn_tree(wheel);
    let other = level.car(
        "Lost",
        [9.0, 0.0, 0.0],
        0.0,
        json!({ "vehicle_asset": "no.vehicle" }),
    );
    let none = level.car(
        "Bare",
        [-9.0, 0.0, 0.0],
        0.0,
        json!({ "vehicle_asset": "" }),
    );
    level.ready(&[car]);
    let until = Instant::now() + Duration::from_secs(20);
    let said = |parts: &[&str]| {
        findings()
            .iter()
            .any(|f| parts.iter().all(|part| f.contains(part)))
    };
    while !(said(&["My Car", "Wheel_FL"]) && said(&["Lost"]) && said(&["Bare"])) {
        assert!(Instant::now() < until, "{:?}", findings());
        level.frame();
    }
    // It drives on three it shows; the others are only bodies.
    level.set(&car, |car| car.throttle = 1.0);
    level.run(2.0);
    assert!(level.vehicle(&car).speed > 3.0);
    for car in [other, none] {
        assert!(level.vehicle(&car).kept.live.is_none());
        let on = level.property(car.object, "RigidBodyComponent", "enabled");
        assert_eq!(on, json!(true), "it is a body again");
    }
}

#[test]
fn an_edited_file_is_driven_at_once() {
    let _session = open();
    let mut file = read(HATCHBACK);
    file["id"] = json!("7e1c0000-00ff-4a00-9000-000000000001");
    write(project(), "edited.vehicle", &file);
    let mut level = Level::floored("concrete");
    let car = level.car(
        "car",
        [0.0, 0.0, 0.0],
        0.0,
        json!({ "vehicle_asset": "edited.vehicle" }),
    );
    let other = level.car("other", [20.0, 0.0, 0.0], 0.0, json!({}));
    level.ready(&[car, other]);
    let driven = |level: &Level, car| level.vehicle(car).kept.live.clone().unwrap();
    let [edited, untouched] = [&car, &other].map(|car| driven(&level, car));
    level.set(&car, |car| car.throttle = 1.0);
    level.until(10.0, |level| level.vehicle(&car).speed > 8.0);
    assert_eq!(level.of(car.object, "ColliderComponent").len(), 1);

    file["mass"] = json!(1400);
    file["shapes"][0]["size"] = json!([1.7, 0.9, 3.0]);
    write(project(), "edited.vehicle", &file);
    // Other tests' broken cars are read again too.
    assert!(files::changed(&project().join("edited.vehicle")) >= 1);
    let mass = |level: &Level| level.property(car.object, "RigidBodyComponent", "mass");
    level.until(10.0, |level| {
        std::thread::sleep(Duration::from_millis(1));
        mass(level) == json!(1400.0)
    });
    level.run(0.2);
    assert!(!Arc::ptr_eq(&edited, &driven(&level, &car)));
    assert!(
        Arc::ptr_eq(&untouched, &driven(&level, &other)),
        "whose files are as they were drives on untouched"
    );
    let now = level.vehicle(&car);
    assert!(
        now.speed > 8.0 && now.gear > 0,
        "it drives on: {} {}",
        now.speed,
        now.gear
    );
    assert_eq!(level.of(car.object, "ColliderComponent").len(), 1);
    let half = level.property(car.object, "ColliderComponent", "half_extents");
    assert_eq!(half[2], json!(1.5));

    // Half a file: said, and it goes on with what it had.
    std::fs::write(project().join("edited.vehicle"), "{ \"mass\": ").unwrap();
    files::changed(&project().join("edited.vehicle"));
    level.run(1.0);
    assert!(level.vehicle(&car).kept.live.is_some() && level.vehicle(&car).speed > 8.0);
}

// ── The same again ──────────────────────────────────────────────────────────

/// A drive with steps, a bend and a bump, as bits.
fn drive(level: &mut Level, car: &Car, from: usize, to: usize) -> Vec<[u64; 3]> {
    let mut path = Vec::new();
    for frame in from..to {
        let time = frame as f32 * FRAME;
        level.set(car, |car| {
            car.throttle = if time < 4.0 { 1.0 } else { 0.2 };
            car.steer = (time * 0.7).sin() * 0.4;
            car.brake = if (4.0..4.5).contains(&time) { 0.8 } else { 0.0 };
        });
        level.frame();
        path.push(level.at(car.object).to_array().map(f64::to_bits));
    }
    path
}

fn bumpy() -> Level {
    let mut level = Level::floored("concrete");
    for index in 0..10 {
        let at = [0.0, 0.0, -10.0 - 3.0 * f64::from(index)];
        level.ground(&format!("bump{index}"), at, 0.0, [8.0, 0.04, 0.2], "grass");
    }
    level
}

#[test]
fn the_same_drive_is_the_same_to_the_bit() {
    let _session = open();
    let run = || {
        let mut level = bumpy();
        let car = level.car("car", [0.0, 0.0, 0.0], 0.0, json!({}));
        level.ready(&[car]);
        drive(&mut level, &car, 0, 420)
    };
    assert_eq!(run(), run());
}

#[test]
fn a_saved_drive_goes_on() {
    let _session = open();
    let mut level = bumpy();
    let car = level.car("car", [0.0, 0.0, 0.0], 0.0, json!({}));
    level.ready(&[car]);
    drive(&mut level, &car, 0, 200);
    let saved = component_records(&level.world, car.object);
    let parts: Vec<_> = std::iter::once(car.object)
        .chain(level.world.children_of(Some(car.object)))
        .map(|part| level.world.get::<Transform>(part).unwrap().load())
        .collect();
    let gear = level.vehicle(&car).gear;
    drive(&mut level, &car, 200, 400);
    let want = level.at(car.object);

    let mut again = bumpy();
    let object = again.object("car", [0.0; 3], 0.0);
    for (wheel, name) in WHEELS.iter().enumerate() {
        let part = SpawnObject::new(*name).with_parent(Some(object));
        let part = again.world.spawn_object(part).unwrap();
        again.world.insert(part, Transform::new(parts[wheel + 1]));
        let mesh = json!({ "mesh_asset": "meshes/primitives/SM_Cylinder.fbx" });
        again.place(part, "StaticMeshComponent", mesh);
    }
    again.world.insert(object, Transform::new(parts[0]));
    attach_records(&mut again.world, object, &saved).unwrap();
    let car = Car {
        object,
        vehicle: again.of(object, "VehicleComponent")[0],
    };
    again.ready(&[car]);
    assert_eq!(
        again.of(object, "ColliderComponent").len(),
        1,
        "not a second hull"
    );
    assert_eq!(
        again
            .vehicle(&car)
            .kept
            .live
            .as_ref()
            .unwrap()
            .state()
            .gear
            .gear as i32,
        gear
    );
    let begun = again.at(object);
    assert!((begun - DVec3::from(parts[0].position)).length() < 1.0);
    drive(&mut again, &car, 200, 400);
    let off = (again.at(object) - want).length();
    let drove = (want - DVec3::from(parts[0].position)).length();
    assert!(off < drove * 0.03, "{off} of {drove}");
}

// ── In a ship ───────────────────────────────────────────────────────────────

/// A car in the hold of a ship with a frame of its own, 60 m wide and long.
/// `flies` false leaves the ship where it is.
struct Hold {
    level: Level,
    ship: Entity,
    car: Car,
    flies: bool,
}

impl Hold {
    fn new(at: f64, flies: bool) -> Self {
        let mut level = Level::new();
        let start = [at, 0.0, 0.0];
        let ship = level.object("ship", start, 0.0);
        let room = json!({ "half_extents": [32.0, 8.0, 32.0] });
        level.place(ship, "PhysicsGridComponent", room);
        let deck = SpawnObject::new("deck").with_id("deck");
        let deck = level.world.spawn_object(deck.with_parent(Some(ship)));
        let deck = deck.unwrap();
        let mut under = level.world.get::<Transform>(deck).unwrap().load();
        under.position = [0.0, -0.5, 0.0];
        level.world.insert(deck, Transform::new(under));
        let floor =
            json!({ "half_extents": [30.0, 0.5, 30.0], "physics_material": "concrete.physmat" });
        level.place(deck, "ColliderComponent", floor);
        let car = level.car("car", start, 0.0, json!({}));
        level.ready(&[car]);
        Self {
            level,
            ship,
            car,
            flies,
        }
    }

    /// Move the ship on by `frame`: up to 220 m/s, pitching and rolling right over.
    fn fly(&mut self, frame: usize) {
        if !self.flies {
            return;
        }
        let time = frame as f64 / 60.0;
        let mut transform = self.level.world.get::<Transform>(self.ship).unwrap().load();
        transform.position[1] += 20.0 * time.min(5.0) / 60.0;
        transform.position[2] -= 40.0 * time.min(5.0) / 60.0;
        transform.rotation = [(time * 0.5).sin() as f32 * 40.0, 0.0, time as f32 * 45.0];
        self.level
            .world
            .insert(self.ship, Transform::new(transform));
    }

    /// Where the car is as the ship sees it.
    fn aboard(&self) -> DVec3 {
        let ship = self.level.world.get::<Transform>(self.ship).unwrap().load();
        let [x, y, z] = ship.rotation.map(|angle| f64::from(angle).to_radians());
        let turn = DQuat::from_euler(EulerRot::YXZ, y, x, z);
        turn.inverse() * (self.level.at(self.car.object) - DVec3::from(ship.position))
    }

    /// Off along the hold, round a bend and to a stop; the way it took.
    fn drive(&mut self, frames: std::ops::Range<usize>) -> Vec<DVec3> {
        let mut path = Vec::new();
        for frame in frames {
            let time = frame as f32 * FRAME;
            let car = self.car;
            self.level.set(&car, |car| {
                car.throttle = if time < 4.0 { 0.8 } else { 0.0 };
                car.steer = if time < 1.5 { 0.0 } else { 0.8 };
                car.brake = if time < 5.0 { 0.0 } else { 1.0 };
            });
            self.fly(frame);
            self.level.frame();
            path.push(self.aboard());
        }
        path
    }
}

#[test]
fn a_car_drives_in_a_flying_ship_as_in_a_still_one() {
    let _session = open();
    let still = Hold::new(0.0, false).drive(0..480);
    let far = still.iter().map(|at| at.length()).fold(0.0, f64::max);
    assert!(
        far > 10.0 && far < 28.0,
        "it drives about the hold: {far} m"
    );
    for at in [0.0, 1.0e7] {
        let mut hold = Hold::new(at, true);
        let flying = hold.drive(0..480);
        let off = still.iter().zip(&flying).map(|(a, b)| a.distance(*b));
        let off = off.fold(0.0, f64::max);
        // Places come back from the simulation as `f32` turned with the ship, and
        // each step's grip follows from them: 3 cm at the end of 25 m.
        assert!(off < 0.05, "{off} m off its way, {at} m out");
        assert_eq!(hold.level.vehicle(&hold.car).grounded_wheels, 4);
    }
}

// ── The player ──────────────────────────────────────────────────────────────

#[test]
fn the_players_actions_drive_it() {
    let _session = open();
    use installed_plugins::input_plugin::model::{mapping::MappingAsset, Asset};
    // The mapping the plugin ships names actions that are there.
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../vendor/vehicles/assets/input");
    let text = std::fs::read_to_string(assets.join("mappings/IMC_Vehicle.inputmap")).unwrap();
    let (mapping, problems) = MappingAsset::parse(&text).unwrap();
    assert!(problems.is_empty(), "{problems:?}");
    assert!(mapping.entries().count() > 15);

    let mut level = Level::floored("concrete");
    let car = level.car("car", [0.0, 0.0, 0.0], 0.0, json!({}));
    level.ready(&[car]);
    let say = |level: &Level, event: &str, x: f64| {
        use pulsar_events::gamma::{Channel, DynValue};
        let mut fields = vec![DynValue::F64(x); 7];
        fields[0] = DynValue::U64(car.object.bits());
        let of = Channel::Entity(car.object.bits());
        level
            .hub
            .publish_named(of, &format!("input::{event}"), fields)
            .unwrap();
    };
    for _ in 0..180 {
        say(&level, "IA_VehicleThrottle.triggered", 1.0);
        level.frame();
    }
    assert!(level.vehicle(&car).forward_speed > 4.0);
    say(&level, "IA_VehicleThrottle.completed", 0.0);
    for _ in 0..360 {
        say(&level, "IA_VehicleBrake.triggered", 1.0);
        level.frame();
    }
    assert!(level.vehicle(&car).forward_speed < -1.0, "it backs up");
}

// ── Many ────────────────────────────────────────────────────────────────────

/// `count` cars side by side.
fn fleet(level: &mut Level, count: usize, data: &Value) -> Vec<Car> {
    let cars: Vec<Car> = (0..count)
        .map(|index| {
            let at = [
                index as f64 % 10.0 * 4.0 - 20.0,
                0.0,
                (index / 10) as f64 * 8.0,
            ];
            level.car(&format!("car{index}"), at, 0.0, data.clone())
        })
        .collect();
    level.ready(&cars);
    cars
}

#[test]
fn parked_cars_sleep_and_wake() {
    let _session = open();
    let mut level = Level::floored("concrete");
    let cars = fleet(&mut level, 100, &json!({}));
    level.run(6.0);
    let steps = |level: &Level, car: &Car| {
        level
            .vehicle(car)
            .kept
            .live
            .as_ref()
            .unwrap()
            .look(|shown| shown.steps)
    };
    let before: Vec<u64> = cars.iter().map(|car| steps(&level, car)).collect();
    level.run(1.0);
    let awake = cars
        .iter()
        .zip(&before)
        .filter(|(car, was)| steps(&level, car) != **was);
    assert_eq!(awake.count(), 0, "all sleep");
    assert!(simulated_counts(&level.state).0 >= 100);
    // One of the front row (cars drive towards -Z): the car of a later row
    // meets the one 8 m ahead of it within these two seconds, and its speed
    // is then what the collision left.
    level.set(&cars[2], |car| car.throttle = 1.0);
    level.run(2.0);
    let speed = level.vehicle(&cars[2]).speed;
    assert!(speed > 3.0, "{speed}");
    assert!(level.vehicle(&cars[3]).speed < 1.0e-3);
}

/// What a frame costs with cars: `cargo test --release ... -- --ignored
/// --nocapture what_cars_cost`.
#[test]
#[ignore = "a measurement"]
fn what_cars_cost() {
    let _session = open();
    let cost = |count: usize, data: Value, settle: f32| {
        let mut level = Level::floored("concrete");
        if count > 0 {
            fleet(&mut level, count, &data);
        }
        level.run(settle);
        let mut game = Vec::new();
        let mut all = Vec::new();
        for _ in 0..600 {
            let from = Instant::now();
            tick_live_components(&mut level.world, &level.hub, FRAME, 1, &mut level.state);
            game.push(from.elapsed().as_secs_f64() * 1.0e6);
            wait_idle(&level.state);
            all.push(from.elapsed().as_secs_f64() * 1.0e6);
            level.hub.flush(FlushPoint::AfterSystems);
        }
        let middle = |mut times: Vec<f64>| {
            times.sort_by(f64::total_cmp);
            times[times.len() / 2]
        };
        (middle(game), middle(all))
    };
    let (base, base_all) = cost(0, json!({}), 1.0);
    println!("no car: game thread {base:.1} us, frame with its step {base_all:.1} us");
    let round = json!({ "throttle": 0.5, "steer": 0.3 });
    let rays = json!({ "throttle": 0.5, "steer": 0.3, "simulation_detail": "Simple" });
    let cases = [
        ("driving", 1, round.clone(), 2.0),
        ("driving", 100, round, 2.0),
        ("driving, simple", 100, rays, 2.0),
        ("asleep", 100, json!({}), 6.0),
    ];
    for (name, count, data, settle) in cases {
        let (game, all) = cost(count, data, settle);
        let each = |time: f64, base: f64| (time - base) / count as f64;
        println!(
            "{count} {name}: game thread {:.2} us a car, with its step {:.2} us a car",
            each(game, base),
            each(all, base_all)
        );
    }
}

/// A component that a script or the inspector writes is taken like any other.
#[test]
fn a_property_written_by_name_drives_it() {
    let _session = open();
    let mut level = Level::floored("concrete");
    let car = level.car("car", [0.0, 0.0, 0.0], 0.0, json!({}));
    level.ready(&[car]);
    let world = &mut level.world;
    set_component_property(
        world,
        car.vehicle,
        "VehicleComponent",
        0,
        "throttle",
        json!(1.0),
    )
    .unwrap();
    level.run(2.0);
    let speed = level.property(car.object, "VehicleComponent", "speed");
    assert!(speed.as_f64().unwrap() > 3.0, "{speed}");
}
