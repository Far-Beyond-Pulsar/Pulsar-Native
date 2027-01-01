//! Fluids with the plugins they meet in a game: a pond in a basin of physics
//! colliders, which drains when a wall goes, a crate that floats in it, a
//! Blueprint that fills a bucket from it, and a pond in voxel ground, which
//! drains through a dug channel, and a bucket that a cloud of the sky fills.

use std::any::Any;
use std::sync::Arc;
use std::time::Duration;

use blueprint_compiler::{authored::expand_graph, compile, ClassSource, VariableSource};
use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform};
use glam::{DVec3, Vec3};
use graphy_blueprint::codec::deserialize_blueprint;
use helio_water_api::SurfaceChange;
use installed_plugins::fluids_plugin::fluids_component::ground::to_sim;
use installed_plugins::fluids_plugin::fluids_component::session::FluidSession;
use installed_plugins::fluids_plugin::fluids_component::simulation::Simulation;
use installed_plugins::npcs_plugin::npcs_component::{
    agent, budget, build, NavAgentComponent, NavmeshComponent,
};
use installed_plugins::physics_plugin::wait_idle;
use installed_plugins::voxel_plugin::voxel_component::{
    runtime::wait_for_voxel_worlds, VoxelTerrainComponent, VoxelTerrainLayersComponent,
};
use pulsar_content::ContentRoot;
use pulsar_events::{EventHub, FlushPoint};
use pulsar_liquids::Liquids;
use pulsar_scenedb::{component_id, Entity, World};
use pulsar_script_vm::{Budget, Host, NativeRegistry, Program, Value, Vm};
use pulsar_world_registry::pulsar_component_lifecycle::SessionKind;
use pulsar_world_registry::pulsar_scene_model::attachments::{self, NewInstance};
use pulsar_world_registry::{
    attach_value, tick_live_components, ComponentPayload, ComponentRuntimeState,
};
use serde_json::json;

use crate::common::basin;
use crate::common::session::session;

const FILL_BUCKET: &str = include_str!("../fixtures/fill_bucket.blueprint.json");

struct Level {
    world: World,
    state: ComponentRuntimeState,
    hub: EventHub,
}

impl Level {
    fn new(world: World) -> Self {
        Self {
            world,
            state: ComponentRuntimeState::default(),
            hub: EventHub::new(),
        }
    }

    /// One that somebody sees.
    fn seen(world: World) -> Self {
        let mut level = Self::new(world);
        level.state.scope_mut().set_kind(SessionKind::Standalone);
        level
    }

    /// And one of the basin's walls.
    fn with_a_basin() -> (Self, Entity) {
        let mut world = World::new();
        let wall = basin::build(&mut world);
        (Self::new(world), wall)
    }

    /// Frames of 1/60 s. The physics thread keeps its own time, so waits for
    /// a condition take as many frames as they need.
    fn play_until(&mut self, what: &str, done: impl Fn(&Simulation) -> bool) {
        for _ in 0..60 * 300 {
            tick_live_components(&mut self.world, &self.hub, 1.0 / 60.0, 1, &mut self.state);
            self.hub.flush(FlushPoint::AfterSystems);
            let session = self
                .state
                .scope()
                .resource::<FluidSession>()
                .expect("fluids are in play");
            session.wait();
            if session
                .shared()
                .with(|simulation| done(simulation))
                .expect("it runs")
            {
                return;
            }
        }
        panic!("{what}: not in five minutes of play");
    }

    fn play(&mut self, seconds: f64) {
        for _ in 0..(seconds * 60.0).round() as usize {
            tick_live_components(&mut self.world, &self.hub, 1.0 / 60.0, 1, &mut self.state);
            self.hub.flush(FlushPoint::AfterSystems);
            if let Some(session) = self.state.scope().resource::<FluidSession>() {
                session.wait();
            }
        }
    }

    /// Calls a method of an object's component the way a script does.
    fn ask(
        &mut self,
        object: Entity,
        class: &str,
        method: &str,
        mut args: Vec<Box<dyn Any>>,
    ) -> f64 {
        let is_it = |instance: &Entity| {
            attachments::meta(&self.world, *instance).is_some_and(|meta| meta.class_name == class)
        };
        let instances = attachments::instances(&self.world, object);
        let instance = instances.into_iter().find(is_it).expect("it has one");
        let class = pulsar_world_registry::component_id_for_class(class).expect("registered");
        let answer = self
            .world
            .call_component_method(instance, class, method, &mut args);
        *answer
            .unwrap()
            .expect("a value")
            .downcast()
            .expect("a number")
    }
}

fn surface(simulation: &Simulation, point: [f64; 3]) -> Option<f64> {
    simulation
        .world()
        .sample(to_sim(point))
        .map(|sample| sample.surface)
}

fn fills_the_basin(simulation: &Simulation) -> bool {
    surface(simulation, [0.0, 1.0, 0.0]) == Some(1.5)
}

#[test]
fn a_pond_held_by_colliders_drains_when_a_wall_goes() {
    let _session = session();
    let (mut level, wall) = Level::with_a_basin();
    level.play_until("the basin fills", fills_the_basin);
    level.play_until("it lies still", |simulation| {
        simulation.world().stats().tiles == 0
    });

    level.world.despawn_tree(wall);
    level.play_until("the water comes to rest on the floor", |simulation| {
        let world = simulation.world();
        assert!(world.balance().is_empty(), "off by {:?}", world.balance());
        surface(simulation, [15.0, 0.5, 0.0]).is_some() && world.stats().awake == 0
    });
    // 96 m3 over the open floor, less the walls that still stand.
    level.play_until("it is level", |simulation| {
        let [inside, outside] =
            [[0.0, 0.5, 0.0], [-15.0, 0.5, 0.0]].map(|point| surface(simulation, point));
        let expected = 96.0 / (40.0 * 40.0);
        [inside, outside]
            .iter()
            .all(|surface| surface.is_some_and(|surface| (surface - expected).abs() < 0.02))
    });
}

/// The same basin as triangle meshes, each block a scaled cube mesh: the pond
/// stands in it, and drains when a wall goes.
#[test]
fn a_pond_held_by_mesh_colliders_drains_when_a_wall_goes() {
    let _session = session();
    let project = tempfile::tempdir().unwrap();
    let cube = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../vendor/meshes/component/primitives/SM_Cube.mesh"
    );
    std::fs::copy(cube, project.path().join("cube.mesh")).unwrap();
    let content = ContentRoot::project(project.path());
    pulsar_game::standalone::prepare_engine(&content).unwrap();
    pulsar_content::set_current(Some(content));
    let shape = engine_backend::scene::asset_geometry::asset_geometry("cube.mesh").unwrap();
    let half = f64::from(shape.vertices[0][1].abs());

    let mut world = World::new();
    let mut wall = Entity::DANGLING;
    for (index, (middle, extents)) in basin::blocks().into_iter().enumerate() {
        wall = basin::place(
            &mut world,
            &format!("Mesh block {index}"),
            middle,
            "ColliderComponent",
            // (Boxes this small would hold nothing: it is the mesh that does.)
            &[
                ("shape", json!("TriangleMesh")),
                ("mesh", json!("cube.mesh")),
                ("half_extents", json!([0.01, 0.01, 0.01])),
            ],
        );
        world.get_mut::<Transform>(wall).unwrap().get_mut().scale =
            extents.map(|e| (e / half) as f32);
    }
    basin::place(
        &mut world,
        "Pond",
        [0.0, 1.5, 0.0],
        "FluidBodyComponent",
        &[("size", json!([8.0, 8.0])), ("depth", json!(3.0))],
    );
    let mut level = Level::new(world);
    level.play_until("the basin fills", fills_the_basin);
    level.play_until("it lies still", |simulation| {
        simulation.world().stats().tiles == 0
    });
    // Nothing is outside the walls.
    level.play(2.0);
    level.play_until("the walls hold it", |simulation| {
        fills_the_basin(simulation) && surface(simulation, [15.0, 0.5, 0.0]).is_none()
    });

    level.world.despawn_tree(wall);
    level.play_until("the water comes to rest on the floor", |simulation| {
        let world = simulation.world();
        assert!(world.balance().is_empty(), "off by {:?}", world.balance());
        surface(simulation, [15.0, 0.5, 0.0]).is_some() && world.stats().awake == 0
    });
    pulsar_content::set_current(None);
}

/// A crate half as heavy as water, dropped in the pond, floats half under, lifts
/// the pond by what it pushes aside, and goes along with the water when a wall
/// goes.
#[test]
fn a_crate_floats_in_the_pond_and_goes_with_it() {
    let _session = session();
    let (mut level, wall) = Level::with_a_basin();
    level.play_until("the basin fills", fills_the_basin);
    let crate_ = basin::place(
        &mut level.world,
        "Crate",
        [0.0, 2.5, 0.0],
        "ColliderComponent",
        &[("half_extents", json!([0.5, 0.5, 0.5]))],
    );
    pulsar_world_registry::place_component(
        &mut level.world,
        crate_,
        NewInstance::new("RigidBodyComponent"),
        ComponentPayload::Default,
    )
    .unwrap();
    pulsar_world_registry::set_component_property(
        &mut level.world,
        crate_,
        "RigidBodyComponent",
        0,
        "mass",
        json!(500.0),
    )
    .unwrap();
    let play = |level: &mut Level, seconds: u32| {
        for _ in 0..60 * seconds {
            tick_live_components(
                &mut level.world,
                &level.hub,
                1.0 / 60.0,
                1,
                &mut level.state,
            );
            level.hub.flush(FlushPoint::AfterSystems);
            let fluids = level.state.scope().resource::<FluidSession>();
            fluids.expect("fluids are in play").wait();
            wait_idle(&level.state);
        }
        level
            .world
            .get::<Transform>(crate_)
            .unwrap()
            .load()
            .position
    };
    // It pushes half a cubic metre aside, over the 64 m^2 of the basin, and
    // the waves of its fall are gone in half a minute.
    let level_now = 1.5 + 0.5 / 64.0;
    for seconds in [30, 1, 1, 1] {
        let floats = play(&mut level, seconds);
        assert!(
            (floats[1] - level_now).abs() < 0.02,
            "floats at {floats:?}, not {level_now}"
        );
    }

    // The gap is towards +x.
    level.world.despawn_tree(wall);
    let landed = play(&mut level, 20);
    assert!(landed[0] > 1.0 && landed[2].abs() < 0.2, "{landed:?}");
    assert!((landed[1] - 0.5).abs() < 0.05, "on the floor: {landed:?}");
}

/// An NPC on foot swims in the pond, which is no water volume but simulated,
/// and stands on its floor when it runs out.
#[test]
fn an_npc_swims_in_the_pond_and_stands_when_it_drains() {
    let _session = session();
    budget::take_the_time_it_needs();
    let (mut level, wall) = Level::with_a_basin();
    level.play_until("the basin fills", fills_the_basin);
    let place = |world: &mut World, name: &str, position: [f64; 3]| {
        let named = SpawnObject::new(name).with_id(name);
        let object = world.spawn_object(named).unwrap();
        { world.get_mut::<Transform>(object).unwrap() }
            .get_mut()
            .position = position;
        object
    };
    let home = place(&mut level.world, "navmesh", [0.0; 3]);
    let covers = NavmeshComponent {
        size: [30.0, 10.0, 30.0],
        ..NavmeshComponent::default()
    };
    attach_value(&mut level.world, home, covers).unwrap();
    let floats = 1.5 - 0.7 * 1.8;
    let npc = place(&mut level.world, "npc", [-3.0, floats, 0.0]);
    let agent = attach_value(&mut level.world, npc, NavAgentComponent::default()).unwrap();
    let goal = agent::Goal::Point([3.0, floats, 0.0].into());
    agent::move_to(&mut level.world, agent, goal).unwrap();
    let at = |level: &Level| level.world.get::<Transform>(npc).unwrap().load().position;
    let play = |level: &mut Level, what: &str, done: &dyn Fn(&Level) -> bool| {
        for _ in 0..60 * 120 {
            build::play(&mut level.world);
            level.play_until(what, |_| true);
            if done(level) {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("{what}: not in two minutes, it is at {:?}", at(level));
    };
    let status = |level: &Level| agent::status(&level.world, agent);
    play(&mut level, "it is there", &|level| {
        status(level) != agent::Status::Moving
    });
    assert_eq!(status(&level), agent::Status::Arrived);
    assert!(agent::swims(&level.world, agent));
    let [x, y, _] = at(&level);
    assert!((x - 3.0).abs() < 0.5, "{x}");
    assert!((y - floats).abs() < 0.12, "{y} for {floats}");

    level.world.despawn_tree(wall);
    play(&mut level, "it stands", &|level| {
        !agent::swims(&level.world, agent) && at(level)[1].abs() < 0.12
    });
}

#[test]
fn a_blueprint_fills_a_bucket() {
    let _session = session();
    assert!(!pulsar_std::get_all_nodes().is_empty());
    let asset = deserialize_blueprint(FILL_BUCKET).expect("the graph parses");
    let graph = expand_graph(&asset.main_graph, std::iter::empty()).expect("the graph lowers");
    let natives = NativeRegistry::with_engine_natives();
    let variables = [VariableSource {
        id: Some("var_filled".into()),
        name: "filled".into(),
        type_name: "f64".into(),
        default: Some(json!(0.0)),
        ..Default::default()
    }];
    let source = ClassSource {
        name: "FillBucket",
        graph: &graph,
        variables: &variables,
        events: &[],
        known_events: &[],
        version: 0,
    };
    let module = compile(&source, &natives)
        .unwrap_or_else(|problems| panic!("the graph compiles: {problems:?}"));
    let program = Program::link(Arc::new(module), &natives).expect("the graph links");

    let (mut level, _) = Level::with_a_basin();
    let bucket = basin::place(
        &mut level.world,
        "Bucket",
        [0.0, 1.4, 0.0],
        "FluidContainerComponent",
        &[("capacity_litres", json!(10.0))],
    );
    level.play_until("the basin fills", fills_the_basin);
    let mut instance = program.instantiate();
    Vm::new()
        .call(
            &program,
            &mut instance,
            program.entry("begin_play").unwrap(),
            &[],
            &mut Host::new(&mut level.world, bucket),
            &mut Budget::new(10_000),
        )
        .unwrap_or_else(|error| panic!("the graph runs: {error}"));
    // It asks for 8 litres of the 10 there is room for.
    let filled = program.var(&instance, program.variable("filled").unwrap());
    assert!(
        matches!(filled, Some(Value::Float(litres)) if (litres - 8.0).abs() < 1.0e-3),
        "{filled:?}"
    );
}

/// A cloud over the bucket has as much less as the bucket has more, and rains
/// into a pond for as long as there is one.
#[test]
fn a_bucket_harvests_a_cloud_of_the_sky() {
    let _session = session();
    let mut level = Level::new(World::new());
    let sky = basin::place(
        &mut level.world,
        "Sky",
        [0.0; 3],
        "AtmosphereComponent",
        &[
            ("clouds_enabled", json!(true)),
            // Clouds almost without gaps.
            ("cloud_coverage", json!(0.98)),
            ("cloud_wind", json!([0.0, 0.0, 0.0])),
            ("rain_mm_per_hour", json!(36.0)),
        ],
    );
    let tank = basin::place(
        &mut level.world,
        "Tank",
        [0.0, 1.4, 0.0],
        "FluidContainerComponent",
        &[("capacity_litres", json!(1.0e6))],
    );
    let barrel = basin::place(
        &mut level.world,
        "Rain barrel",
        [4.0, 1.4, 0.0],
        "FluidContainerComponent",
        &[("capacity_litres", json!(1.0e6))],
    );
    basin::attach(
        &mut level.world,
        barrel,
        "FluidPortComponent",
        &[("kind", json!("Rain")), ("catchment_m2", json!(1.0e5))],
    );
    level.play(1.5);
    const SKY: &str = "AtmosphereComponent";
    const HOLDER: &str = "FluidContainerComponent";
    let over = || -> Vec<Box<dyn Any>> { vec![Box::new(Vec3::ZERO), Box::new(500.0f32)] };
    let before = level.ask(sky, SKY, "cloud_litres", over());
    assert!(before > 10_000.0, "{before} litres overhead");
    let mut all = over();
    all.push(Box::new(1.0e9f64));
    let got = level.ask(tank, HOLDER, "fill_from_clouds", all);
    assert!((got - before).abs() < 1.0, "{got} of {before}");
    assert!((level.ask(tank, HOLDER, "litres", vec![]) - got).abs() < 0.01);
    let after = level.ask(sky, SKY, "cloud_litres", over());
    assert!(after < 1.0, "{after} litres are left");

    // It rained on the barrel, and soon it does not.
    level.play(1.1);
    let rained = level.ask(barrel, HOLDER, "litres", vec![]);
    assert!(rained > 100.0, "{rained} litres");
    level.play(2.0);
    let later = level.ask(barrel, HOLDER, "litres", vec![]);
    assert_eq!(later, rained, "the cloud is gone");
}

/// Air in a cube of a voxel terrain, as a script digs it. Returns once the
/// terrain is as dug.
fn dig(world: &mut World, terrain: Entity, [x, y, z]: [f64; 3], half_size: f64) {
    let mut arguments: Vec<Box<dyn Any>> = vec![
        Box::new(x),
        Box::new(y),
        Box::new(z),
        Box::new(half_size),
        Box::new(0u32),
    ];
    world
        .call_component_method(
            terrain,
            component_id::<VoxelTerrainComponent>(),
            "fill_cube",
            &mut arguments,
        )
        .unwrap_or_else(|error| panic!("it digs: {error:?}"));
    assert!(wait_for_voxel_worlds(world, Duration::from_secs(60)));
}

#[test]
fn a_pond_in_voxel_ground_drains_through_a_dug_channel() {
    let _session = session();
    // Level ground at 2 m, in it a pit 6 m wide down to -2 m, and 6 m of
    // land further one 10 m wide down to -6 m.
    let mut world = World::new();
    let ground = world.spawn();
    let terrain = pulsar_world_registry::attach_value(
        &mut world,
        ground,
        VoxelTerrainComponent::plane(512.0),
    )
    .unwrap();
    pulsar_world_registry::attach_value(&mut world, ground, VoxelTerrainLayersComponent::flat(2.0))
        .unwrap();
    assert!(wait_for_voxel_worlds(&mut world, Duration::from_secs(60)));
    dig(&mut world, terrain, [0.0, 1.0, 0.0], 3.0);
    dig(&mut world, terrain, [14.0, -1.0, 0.0], 5.0);
    basin::place(
        &mut world,
        "Pond",
        [0.0, 1.0, 0.0],
        "FluidBodyComponent",
        &[("size", json!([6.0, 6.0])), ("depth", json!(4.0))],
    );

    let mut level = Level::new(world);
    let [pond, valley] = [[0.0, 0.0, 0.0], [14.0, -5.0, 0.0]];
    level.play_until("the pond lies still", |simulation| {
        surface(simulation, pond) == Some(1.0) && simulation.world().stats().tiles == 0
    });
    level.play_until("the land holds it", |simulation| {
        surface(simulation, valley).is_none()
    });

    // A channel through the land between them, its bed at -0.5 m.
    for x in [4.0, 6.0, 8.0] {
        dig(&mut level.world, terrain, [x, 0.5, 0.0], 1.0);
    }
    level.play_until("the pond is down to the channel's bed", |simulation| {
        let world = simulation.world();
        assert!(world.balance().is_empty(), "off by {:?}", world.balance());
        // What was above it, 1.5 m of 36 m2, stands over the valley's 100 m2.
        let expected = [(pond, -0.5), (valley, -6.0 + 0.54)];
        world.stats().awake == 0
            && expected.iter().all(|&(point, height)| {
                surface(simulation, point).is_some_and(|surface| (surface - height).abs() < 0.1)
            })
    });
}

/// A sea a metre under level voxel ground: a pit is part of it, and a cave
/// beside that is not, until somebody digs through to it. A script that asks the
/// water, whatever swims and what is drawn are told the same.
#[test]
fn a_cave_under_the_sea_is_dry_until_it_is_dug_open() {
    let _session = session();
    let mut world = World::new();
    let ground = world.spawn();
    let terrain = pulsar_world_registry::attach_value(
        &mut world,
        ground,
        VoxelTerrainComponent::plane(512.0),
    )
    .unwrap();
    pulsar_world_registry::attach_value(&mut world, ground, VoxelTerrainLayersComponent::flat(2.0))
        .unwrap();
    assert!(wait_for_voxel_worlds(&mut world, Duration::from_secs(60)));
    dig(&mut world, terrain, [0.0, -1.0, 0.0], 4.0);
    dig(&mut world, terrain, [12.0, -3.0, 0.0], 2.0);
    const WATER: &str = "WaterVolumeComponent";
    let sea = basin::place(
        &mut world,
        "Sea",
        [0.0, 1.0, 0.0],
        WATER,
        &[("bounded", json!(false))],
    );
    let [pit, cave] = [[0.0, -2.0, 0.0], [12.0, -4.0, 0.0]];
    world.set_asset_focus(cave);

    let mut level = Level::seen(world);
    let depths = |level: &mut Level, point: [f64; 3]| {
        let felt = Liquids::of(&level.world).at(point.into());
        let point = DVec3::from(point).as_vec3();
        let told = level.ask(sea, WATER, "depth_at", vec![Box::new(point)]);
        (felt.map_or(0.0, |wet| wet.depth), told)
    };
    level.play(1.0);
    assert_eq!(depths(&mut level, pit), (3.0, 3.0));
    // The first question about a place nobody came near may be too early.
    depths(&mut level, cave);
    level.play(0.2);
    assert_eq!(depths(&mut level, cave), (0.0, 0.0));
    // The picture has the sea everywhere but where it is told otherwise.
    let changes = |level: &Level| level.world.query::<&SurfaceChange>().count();
    assert_eq!(changes(&level), 1, "the cave is drawn dry");

    for x in [5.0, 7.0, 9.0] {
        dig(&mut level.world, terrain, [x, -3.5, 0.0], 1.0);
    }
    level.play_until("the cave runs full", |simulation| {
        let world = simulation.world();
        assert!(world.balance().is_empty(), "off by {:?}", world.balance());
        let filled = world.sample(to_sim(cave));
        filled.is_some_and(|sample| sample.under > 2.9) && world.stats().awake == 0
    });
    // Up to its roof, 3 m over there. All of so small a pit was in motion, and it
    // is lower by what ran out.
    assert_eq!(depths(&mut level, cave), (3.0, 3.0));
    let (felt, told) = depths(&mut level, pit);
    assert!((1.2..1.7).contains(&felt) && felt == told, "{felt}, {told}");
}

/// What it costs to find which caves are dry while somebody moves over them:
/// the work of the fluid thread for a frame of the game, and how long it takes
/// until all of them around a place are known.
#[test]
#[ignore = "a measurement: run it alone, with --ignored --nocapture"]
fn what_looking_for_caves_costs() {
    let _session = session();
    let mut world = World::new();
    let ground = world.spawn();
    let terrain = VoxelTerrainComponent::plane(8192.0);
    pulsar_world_registry::attach_value(&mut world, ground, terrain).unwrap();
    // Land everywhere, so every cave is dry and is searched to its end.
    let mut layers = VoxelTerrainLayersComponent::flat(2.0);
    layers.stack.volumes.caves.enabled = true;
    pulsar_world_registry::attach_value(&mut world, ground, layers).unwrap();
    assert!(wait_for_voxel_worlds(&mut world, Duration::from_secs(60)));
    basin::place(
        &mut world,
        "Sea",
        [0.0, 1.0, 0.0],
        "WaterVolumeComponent",
        &[("bounded", json!(false))],
    );
    let mut level = Level::seen(world);
    let mut frame = |at: [f64; 3]| {
        level.world.set_asset_focus(at);
        let begun = std::time::Instant::now();
        level.play(1.0 / 60.0);
        let took = begun.elapsed().as_secs_f64() * 1000.0;
        let changes = level.world.query::<&SurfaceChange>();
        let drawn: usize = changes.map(|(_, change)| change.squares.len()).sum();
        (took, drawn)
    };
    // How fast, at what height, and from where along x. High up no cave is near.
    let ways = [
        ("nobody near", 0.0, 1000.0, -3000.0),
        ("on foot, 5 m/s", 5.0, 10.0, -3000.0),
        ("driving, 30 m/s", 30.0, 10.0, -2000.0),
        ("flying, 100 m/s", 100.0, 10.0, -1000.0),
    ];
    for (name, speed, height, from) in ways {
        let mut settled = None;
        let mut before = 0;
        for n in 0..600 {
            let (_, drawn) = frame([from, height, 0.0]);
            if drawn != before {
                (before, settled) = (drawn, Some(n + 1));
            }
        }
        let mut frames: Vec<f64> = (0..600)
            .map(|n| frame([from + f64::from(n) / 60.0 * speed, height, 0.0]).0)
            .collect();
        frames.sort_by(f64::total_cmp);
        let mean = frames.iter().sum::<f64>() / frames.len() as f64;
        println!(
            "{name}: all {before} dry squares there are known after {settled:?} frames; then ms a frame: \
             mean {mean:.2}, middle {:.2}, 99 % under {:.2}, most {:.2}",
            frames[frames.len() / 2],
            frames[frames.len() * 99 / 100],
            frames[frames.len() - 1]
        );
    }
}
