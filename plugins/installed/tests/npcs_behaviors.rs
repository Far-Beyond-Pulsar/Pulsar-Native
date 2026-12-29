//! NPCs that run a behavior: the file read from the project, decided in the
//! script driver's frame, walked by the agent.

#![expect(clippy::disallowed_methods)]

use std::sync::Mutex;
use std::time::{Duration, Instant};

use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform};
use glam::DVec3;
use installed_plugins as _;
use npcs_plugin::npcs_component::build::NavmeshBuilder;
use npcs_plugin::npcs_component::controller::{file_changed, Brain, MemoryValues};
use npcs_plugin::npcs_component::navigation::{self, follow};
use npcs_plugin::npcs_component::npcs_behavior::tree::Value;
use npcs_plugin::npcs_component::route::RoutePoint;
use npcs_plugin::npcs_component::{
    AiControllerComponent, NavAgentComponent, NavmeshComponent, PatrolRouteComponent,
};
use pulsar_game::scripting::{new_runtime, ScriptDriver};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_scene_model::attachments::NewInstance;
use pulsar_world_registry::{
    attach_value, component_id_for_class, place_component, ComponentEventOutbox, ComponentPayload,
};
use serde_json::json;

const STEP: f32 = 1.0 / 30.0;

/// The open project is one for the whole process.
static PROJECT: Mutex<()> = Mutex::new(());

fn object(world: &mut World, name: &str, position: [f64; 3]) -> Entity {
    let owner = world
        .spawn_object(SpawnObject::new(name).with_id(name))
        .unwrap();
    let mut transform = world.get::<Transform>(owner).unwrap().load();
    transform.position = position;
    world.insert(owner, Transform::new(transform));
    owner
}

fn position(world: &World, object: Entity) -> DVec3 {
    world
        .get::<Transform>(object)
        .unwrap()
        .load()
        .position
        .into()
}

struct Game {
    world: World,
    driver: ScriptDriver,
    seconds: f32,
}

impl Game {
    fn frame(&mut self) {
        follow(&mut self.world);
        let report = self.driver.run_frame(&mut self.world, f64::from(STEP));
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        assert!(
            report.script_errors.is_empty(),
            "{:?}",
            report.script_errors
        );
        self.seconds += STEP;
    }

    fn until(&mut self, what: &str, limit: f32, mut holds: impl FnMut(&mut World) -> bool) {
        let end = self.seconds + limit;
        while !holds(&mut self.world) {
            assert!(self.seconds < end, "{what}: not within {limit} s");
            self.frame();
        }
    }

    /// Frames until the behavior's file is read: that takes real time.
    fn until_read(&mut self, holds: impl Fn(&Brain) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !self.world.query::<&Brain>().any(|(_, brain)| holds(brain)) {
            assert!(Instant::now() < end, "the behavior was never read");
            self.frame();
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// Chase Target while it is set; else walk the route.
fn guard(within: f64) -> String {
    json!({
        "version": 1, "root": "top",
        "memory": [
            {"id": "m1", "name": "Target", "type": "object"},
            {"id": "m2", "name": "Route", "type": "object", "per_npc": true},
            {"id": "m3", "name": "Seen", "type": "integer", "default": 0}
        ],
        "nodes": {
            "top": {"kind": "selector", "children": ["fight", "patrol"]},
            "fight": {"kind": "sequence", "children": ["chase", "shout", "count", "forget"],
                "conditions": [{"value": "m1", "is": "set", "on_change": "both"}]},
            "chase": {"kind": "move_to", "settings": {"to": {"memory": "m1"}, "within": within, "speed": "run"}},
            "shout": {"kind": "send_event", "settings": {"name": "caught"}},
            "count": {"kind": "set_value", "settings": {"value": "m3", "to": 7}},
            "forget": {"kind": "clear_value", "settings": {"value": "m1"}},
            "patrol": {"kind": "follow_route", "settings": {"route": {"memory": "m2"}, "speed": "walk"}}
        }
    })
    .to_string()
}

#[test]
fn a_guard_patrols_chases_what_it_is_told_of_and_goes_back() {
    let _one = PROJECT.lock().unwrap_or_else(|held| held.into_inner());
    let project = tempfile::tempdir().unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().to_string_lossy().into_owned());
    let file = project.path().join("guard.behavior");
    std::fs::write(&file, guard(1.0)).unwrap();

    let mut world = World::new();
    world.attach_change_tracker(pulsar_scenedb::SharedChangeTracker::new());
    let floor = object(&mut world, "floor", [0.0, -0.5, 0.0]);
    let half = json!({ "half_extents": [20.0, 0.5, 20.0] });
    place_component(
        &mut world,
        floor,
        NewInstance::new("ColliderComponent"),
        ComponentPayload::Json(half),
    )
    .unwrap();
    let home = object(&mut world, "navmesh", [0.0; 3]);
    let size = [40.0, 10.0, 40.0];
    attach_value(
        &mut world,
        home,
        NavmeshComponent {
            size,
            ..NavmeshComponent::default()
        },
    )
    .unwrap();
    let mut builder = NavmeshBuilder::default();
    let end = Instant::now() + Duration::from_secs(20);
    while !builder.is_idle() || navigation::of(&world).is_none_or(|n| n.read().is_settling()) {
        assert!(Instant::now() < end, "the navmesh never settled");
        builder.update(&mut world);
        std::thread::sleep(Duration::from_millis(5));
    }

    // The points of a route are its object's own.
    let route = object(&mut world, "route", [0.0, 0.0, 5.0]);
    let point = |x: f32| RoutePoint {
        position: [x, 0.0, 0.0],
        wait: 0.5,
    };
    let points = vec![point(-4.0), point(4.0)];
    attach_value(
        &mut world,
        route,
        PatrolRouteComponent {
            points,
            ..PatrolRouteComponent::default()
        },
    )
    .unwrap();
    let player = object(&mut world, "player", [0.0, 0.0, -10.0]);
    let guard_1 = object(&mut world, "guard_1", [-6.0, 0.0, 5.0]);
    attach_value(&mut world, guard_1, NavAgentComponent::default()).unwrap();
    let controller = AiControllerComponent {
        behavior_asset: "guard.behavior".into(),
        values: MemoryValues([("Route".to_owned(), json!("route"))].into()),
        ..AiControllerComponent::default()
    };
    let mind = attach_value(&mut world, guard_1, controller).unwrap();

    let driver = ScriptDriver::with_parts(
        new_runtime(),
        project.path(),
        Default::default(),
        Default::default(),
    );
    let mut game = Game {
        world,
        driver,
        seconds: 0.0,
    };
    game.until_read(|brain| brain.runner.is_some());

    // Both ends of its route, and back.
    let near = |x: f64| {
        move |world: &mut World| position(world, guard_1).distance(DVec3::new(x, 0.0, 5.0)) < 0.6
    };
    game.until("the first point", 10.0, near(-4.0));
    game.until("the second point", 12.0, near(4.0));
    game.until("the first point again", 12.0, near(-4.0));

    // Told of the player, from outside: it drops the patrol at once.
    let tell = |world: &mut World, method: &str, mut args: Vec<Box<dyn std::any::Any>>| {
        let class = component_id_for_class("AiControllerComponent").unwrap();
        world
            .call_component_method(mind, class, method, &mut args)
            .unwrap()
    };
    tell(
        &mut game.world,
        "set_object",
        vec![Box::new("Target".to_owned()), Box::new(player)],
    );
    let before = position(&game.world, guard_1);
    for _ in 0..30 {
        game.frame();
    }
    let ran = position(&game.world, guard_1).distance(before);
    assert!(ran > 3.0, "it runs: {ran} m in a second");
    game.until("the player", 10.0, |world| {
        world.get::<ComponentEventOutbox>(mind).is_some()
    });
    assert!(position(&game.world, guard_1).distance(DVec3::new(0.0, 0.0, -10.0)) < 1.6);
    game.until("the patrol again", 20.0, near(-4.0));
    let seen = tell(
        &mut game.world,
        "get_number",
        vec![Box::new("Seen".to_owned())],
    );
    let seen = seen
        .and_then(|seen| seen.downcast::<f64>().ok())
        .map(|seen| *seen);
    assert_eq!(seen, Some(7.0));

    // Saved again while it runs: the new tree, with what it remembers.
    std::fs::write(&file, guard(3.0)).unwrap();
    assert!(file_changed(&mut game.world, &file) > 0);
    game.until_read(|brain| {
        let within = brain
            .runner
            .as_ref()
            .map(|runner| format!("{:?}", runner.tree().cards[2].inputs));
        within.is_some_and(|within| within.contains("3.0"))
    });
    let seen = tell(
        &mut game.world,
        "get_number",
        vec![Box::new("Seen".to_owned())],
    );
    assert_eq!(
        seen.and_then(|seen| seen.downcast::<f64>().ok())
            .map(|seen| *seen),
        Some(7.0)
    );

    // As a save or another server has it: one made from that knows it too.
    let kept = serde_json::to_value(&*game.world.get::<AiControllerComponent>(mind).unwrap());
    let kept = kept.unwrap();
    assert_eq!(kept["remembers"], json!({ "values": { "Seen": 7 } }));
    let guard_2 = object(&mut game.world, "guard_2", [-6.0, 0.0, 8.0]);
    attach_value(&mut game.world, guard_2, NavAgentComponent::default()).unwrap();
    let class = NewInstance::new("AiControllerComponent");
    let kept = ComponentPayload::Json(kept);
    let mind_2 = place_component(&mut game.world, guard_2, class, kept).unwrap();
    game.until("a second one that has counted", 5.0, |world| {
        let brain = world.get::<Brain>(mind_2);
        let runner = brain.as_ref().and_then(|brain| brain.runner.as_ref());
        runner.is_some_and(|runner| runner.memory()[2] == Value::Integer(7))
    });

    // A file that no longer reads: what runs goes on.
    std::fs::write(&file, "{ not a behavior").unwrap();
    assert!(file_changed(&mut game.world, &file) > 0);
    game.until_read(|brain| brain.problem.is_some());
    game.until("still on patrol", 15.0, near(4.0));

    // Stopped: it stands still within a step.
    tell(&mut game.world, "stop_behavior", vec![]);
    game.frame();
    let here = position(&game.world, guard_1);
    for _ in 0..30 {
        game.frame();
    }
    assert!(position(&game.world, guard_1).distance(here) < 0.4);
}

/// Fetch the nearest thing with a `PatrolRouteComponent`, and take it.
fn fetch() -> String {
    json!({
        "version": 1, "root": "plan",
        "memory": [
            {"id": "w", "name": "Weapon", "type": "object",
                "filled_by": {"sense": "nearest", "class": "PatrolRouteComponent"}},
            {"id": "a", "name": "Armed", "type": "yes_no", "default": false},
            {"id": "t", "name": "There", "type": "yes_no", "default": false}
        ],
        "nodes": {
            "plan": {"kind": "plan", "children": ["go", "take"], "goals": [{"id": "g",
                "wants": [{"value": "a", "is": "equal", "than": true}]}]},
            "go": {"kind": "move_to", "settings": {"to": {"memory": "w"}, "within": 1.0},
                "conditions": [{"value": "w", "is": "set"}],
                "action": {"near": {"value": "w"},
                    "effects": [{"value": "t", "do": "set", "to": true, "keep": "plan"}]}},
            "take": {"kind": "send_event", "settings": {"name": "taken"},
                "conditions": [{"value": "t", "is": "equal", "than": true}],
                "action": {"effects": [{"value": "a", "do": "set", "to": true}]}}
        }
    })
    .to_string()
}

#[test]
fn a_plan_fetches_the_nearest_thing_and_is_made_anew_after_a_load() {
    let _one = PROJECT.lock().unwrap_or_else(|held| held.into_inner());
    let project = tempfile::tempdir().unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().to_string_lossy().into_owned());
    std::fs::write(project.path().join("fetch.behavior"), fetch()).unwrap();

    let mut world = World::new();
    world.attach_change_tracker(pulsar_scenedb::SharedChangeTracker::new());
    let floor = object(&mut world, "floor", [0.0, -0.5, 0.0]);
    let half = json!({ "half_extents": [20.0, 0.5, 20.0] });
    place_component(
        &mut world,
        floor,
        NewInstance::new("ColliderComponent"),
        ComponentPayload::Json(half),
    )
    .unwrap();
    let home = object(&mut world, "navmesh", [0.0; 3]);
    let navmesh = NavmeshComponent {
        size: [40.0, 10.0, 40.0],
        ..NavmeshComponent::default()
    };
    attach_value(&mut world, home, navmesh).unwrap();
    let mut builder = NavmeshBuilder::default();
    let end = Instant::now() + Duration::from_secs(20);
    while !builder.is_idle() || navigation::of(&world).is_none_or(|n| n.read().is_settling()) {
        assert!(Instant::now() < end, "the navmesh never settled");
        builder.update(&mut world);
        std::thread::sleep(Duration::from_millis(5));
    }
    for (name, x) in [("close", 8.0), ("far", -14.0)] {
        let thing = object(&mut world, name, [x, 0.0, 0.0]);
        attach_value(&mut world, thing, PatrolRouteComponent::default()).unwrap();
    }
    let guard = object(&mut world, "guard", [0.0, 0.0, 0.0]);
    attach_value(&mut world, guard, NavAgentComponent::default()).unwrap();
    let controller = AiControllerComponent {
        behavior_asset: "fetch.behavior".into(),
        ..AiControllerComponent::default()
    };
    let mind = attach_value(&mut world, guard, controller).unwrap();
    let driver = ScriptDriver::with_parts(
        new_runtime(),
        project.path(),
        Default::default(),
        Default::default(),
    );
    let mut game = Game {
        world,
        driver,
        seconds: 0.0,
    };
    game.until_read(|brain| brain.runner.is_some());
    game.until("on its way", 5.0, |world| position(world, guard).x > 2.0);

    // As after a load: only what is remembered is left, and it plans again.
    game.world.remove::<Brain>(mind);
    game.until_read(|brain| brain.runner.is_some());
    game.until("armed", 15.0, |world| {
        let brain = world.get::<Brain>(mind);
        let runner = brain.as_ref().and_then(|brain| brain.runner.as_ref());
        runner.is_some_and(|runner| runner.memory()[1] == Value::YesNo(true))
    });
    let at = position(&game.world, guard);
    assert!(
        at.distance(DVec3::new(8.0, 0.0, 0.0)) < 1.6,
        "the close one: {at}"
    );
    for _ in 0..3 {
        game.frame();
    }
    let kept = serde_json::to_value(&*game.world.get::<AiControllerComponent>(mind).unwrap());
    assert_eq!(
        kept.unwrap()["remembers"],
        json!({ "values": { "Armed": true } })
    );
}
