//! Fluids with the plugins they meet in a game: a pond in a basin of physics
//! colliders, which drains when a wall goes, and a Blueprint that fills a
//! bucket from it.

use std::sync::Arc;

use blueprint_compiler::{authored::expand_graph, compile, ClassSource, VariableSource};
use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform};
use graphy_blueprint::codec::deserialize_blueprint;
use installed_plugins::fluids_plugin::fluids_component::ground::to_sim;
use installed_plugins::fluids_plugin::fluids_component::session::FluidSession;
use installed_plugins::fluids_plugin::fluids_component::simulation::Simulation;
use pulsar_events::{EventHub, FlushPoint};
use pulsar_scenedb::{Entity, World};
use pulsar_script_vm::{Budget, Host, NativeRegistry, Program, Value, Vm};
use pulsar_world_registry::pulsar_scene_model::attachments::NewInstance;
use pulsar_world_registry::{tick_live_components, ComponentPayload, ComponentRuntimeState};
use serde_json::json;

const FILL_BUCKET: &str = include_str!("fixtures/fill_bucket.blueprint.json");

struct Level {
    world: World,
    state: ComponentRuntimeState,
    hub: EventHub,
    /// One of the basin's walls.
    wall: Entity,
}

impl Level {
    /// An object with one component, as the editor places it.
    fn place(
        &mut self,
        name: &str,
        position: [f64; 3],
        class: &str,
        properties: &[(&str, serde_json::Value)],
    ) -> Entity {
        let object = self
            .world
            .spawn_object(SpawnObject::new(name).with_id(name))
            .unwrap();
        self.world
            .get_mut::<Transform>(object)
            .unwrap()
            .get_mut()
            .position = position;
        pulsar_world_registry::place_component(
            &mut self.world,
            object,
            NewInstance::new(class),
            ComponentPayload::Default,
        )
        .unwrap();
        for (property, value) in properties {
            pulsar_world_registry::set_component_property(
                &mut self.world,
                object,
                class,
                0,
                property,
                value.clone(),
            )
            .unwrap();
        }
        object
    }

    fn block(&mut self, name: &str, position: [f64; 3], half_extents: [f64; 3]) -> Entity {
        self.place(
            name,
            position,
            "ColliderComponent",
            &[("half_extents", json!(half_extents))],
        )
    }

    /// A floor at 0 m walled in at 20 m from the middle, and on it a basin
    /// 8 m wide with walls 2 m high, filled 1.5 m deep.
    fn with_a_basin() -> Self {
        let mut level = Self {
            world: World::new(),
            state: ComponentRuntimeState::default(),
            hub: EventHub::new(),
            wall: Entity::DANGLING,
        };
        level.block("Floor", [0.0, -0.5, 0.0], [22.0, 0.5, 22.0]);
        for (side, [x, z]) in [[1.0, 0.0], [-1.0, 0.0], [0.0, 1.0], [0.0, -1.0]]
            .into_iter()
            .enumerate()
        {
            let along = |thick: f64, long: f64| {
                [
                    if x == 0.0 { long } else { thick },
                    if z == 0.0 { long } else { thick },
                ]
            };
            let [w, d] = along(1.0, 22.0);
            level.block(
                &format!("Edge {side}"),
                [x * 21.0, 2.0, z * 21.0],
                [w, 2.0, d],
            );
            let [w, d] = along(0.5, 5.0);
            level.wall = level.block(
                &format!("Wall {side}"),
                [x * 4.5, 1.0, z * 4.5],
                [w, 1.0, d],
            );
        }
        level.place(
            "Pond",
            [0.0, 1.5, 0.0],
            "FluidBodyComponent",
            &[("size", json!([8.0, 8.0])), ("depth", json!(3.0))],
        );
        level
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
    let mut level = Level::with_a_basin();
    level.play_until("the basin fills", fills_the_basin);
    level.play_until("it lies still", |simulation| {
        simulation.world().stats().tiles == 0
    });

    level.world.despawn_tree(level.wall);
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

    let mut level = Level::with_a_basin();
    let bucket = level.place(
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
