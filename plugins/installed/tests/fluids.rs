//! Fluids with the plugins they meet in a game: a pond in a basin of physics
//! colliders, which drains when a wall goes, a Blueprint that fills a bucket
//! from it, and a pond in voxel ground, which drains through a dug channel.

use std::any::Any;
use std::sync::Arc;
use std::time::Duration;

use blueprint_compiler::{authored::expand_graph, compile, ClassSource, VariableSource};
use engine_backend::scene::SceneWorldExt;
use graphy_blueprint::codec::deserialize_blueprint;
use installed_plugins::fluids_plugin::fluids_component::ground::to_sim;
use installed_plugins::fluids_plugin::fluids_component::session::FluidSession;
use installed_plugins::fluids_plugin::fluids_component::simulation::Simulation;
use installed_plugins::voxel_plugin::voxel_component::{
    runtime::wait_for_voxel_worlds, VoxelTerrainComponent, VoxelTerrainLayersComponent,
};
use pulsar_events::{EventHub, FlushPoint};
use pulsar_scenedb::{component_id, Entity, World};
use pulsar_script_vm::{Budget, Host, NativeRegistry, Program, Value, Vm};
use pulsar_world_registry::{tick_live_components, ComponentRuntimeState};
use serde_json::json;

const FILL_BUCKET: &str = include_str!("fixtures/fill_bucket.blueprint.json");

#[path = "common/basin.rs"]
mod basin;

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

#[test]
fn a_blueprint_fills_a_bucket() {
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
