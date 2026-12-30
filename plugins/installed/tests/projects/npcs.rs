//! Navmeshes over real colliders: the physics plugin's component, read by the
//! NPC plugin through its class contract alone.

use crate::common::session::session;

use std::path::Path;
use std::time::{Duration, Instant};

use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform};
use engine_state::settings::{global_config, NS_PROJECT};
use glam::DVec3;
use installed_plugins as _;
use npcs_plugin::npcs_component::agent::{self, Goal, Status};
use npcs_plugin::npcs_component::budget::{self, FRAME_MS, OWNER};
use npcs_plugin::npcs_component::build::{self, needs_steps, save, NavmeshBuilder};
use npcs_plugin::npcs_component::navigation::{self, follow};
use npcs_plugin::npcs_component::npcs_behavior::{document::ValueType, tree::Value};
use npcs_plugin::npcs_component::{
    senses, NavAgentComponent, NavAreaComponent, NavLinkComponent, NavmeshComponent,
    NoticeableComponent, SensesComponent,
};
use physics_api::world::{
    Blast, Filter, Found, Hit, LayerMask, PhysicsHere, Placed, Push, Ray, Vec3,
};
use pulsar_scenedb::{Entity, World};
use pulsar_solids::absent;
use pulsar_world_registry::pulsar_scene_model::attachments::NewInstance;
use pulsar_world_registry::{
    attach_value, component_id_for_class, get_component_property, place_component,
    ComponentEventOutbox, ComponentPayload,
};
use serde_json::json;

fn world() -> World {
    let mut world = World::new();
    world.attach_change_tracker(pulsar_scenedb::SharedChangeTracker::new());
    world
}

fn object(world: &mut World, name: &str, position: [f64; 3]) -> Entity {
    let owner = world
        .spawn_object(SpawnObject::new(name).with_id(name))
        .unwrap();
    move_to(world, owner, position);
    owner
}

fn move_to(world: &mut World, object: Entity, position: [f64; 3]) {
    let mut transform = world.get::<Transform>(object).unwrap().load();
    transform.position = position;
    world.insert(object, Transform::new(transform));
}

fn collider(world: &mut World, name: &str, position: [f64; 3], half: [f32; 3]) -> Entity {
    let owner = object(world, name, position);
    place_component(
        world,
        owner,
        NewInstance::new("ColliderComponent"),
        ComponentPayload::Json(json!({ "half_extents": half })),
    )
    .unwrap();
    owner
}

/// Step the builder as the editor does: when the world changed, and when the
/// navmesh says it is not done. Stepping it all the time would hide that an
/// edit is only taken in with the next one.
fn settle(builder: &mut NavmeshBuilder, world: &mut World) {
    let until = Instant::now() + Duration::from_secs(20);
    let mut seen = None;
    loop {
        if seen != Some(world.revision()) || needs_steps(world) {
            seen = Some(world.revision());
            builder.update(world);
        }
        if builder.is_idle() && !navigation::of(world).is_some_and(|n| n.read().is_settling()) {
            return;
        }
        assert!(Instant::now() < until, "the navmesh never settled");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The length of the way from here to there, if there is one.
fn walk(world: &World, from: [f64; 3], to: [f64; 3]) -> Option<f64> {
    let navigation = navigation::of(world)?;
    let route = navigation.read().route("", from.into(), to.into()).ok()?;
    (!route.partial).then_some(route.length)
}

const WEST: [f64; 3] = [-10.0, 0.0, 0.0];
const EAST: [f64; 3] = [10.0, 0.0, 0.0];

/// A wall that scales with its object is as long in the navmesh as physics has
/// it, also after its object is scaled; one that does not stays as it is.
#[test]
fn a_navmesh_follows_the_scale_of_a_collider_that_does() {
    let _session = session();
    let project = tempfile::tempdir().unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().to_string_lossy().into_owned());
    for follows in [true, false] {
        let mut world = world();
        let mut builder = NavmeshBuilder::default();
        collider(&mut world, "floor", [0.0, -0.5, 0.0], [20.0, 0.5, 20.0]);
        let wall = object(&mut world, "wall", [0.0, 1.5, 0.0]);
        place_component(
            &mut world,
            wall,
            NewInstance::new("ColliderComponent"),
            ComponentPayload::Json(json!({
                "half_extents": [0.25, 1.5, 5.0], "scale_with_object": follows,
            })),
        )
        .unwrap();
        let home = object(&mut world, "navmesh", [0.0, 0.0, 0.0]);
        let navmesh = NavmeshComponent {
            size: [40.0, 10.0, 40.0],
            ..NavmeshComponent::default()
        };
        attach_value(&mut world, home, navmesh).unwrap();
        settle(&mut builder, &mut world);
        let short = walk(&world, WEST, EAST).expect("around the wall");
        assert!((22.0..25.0).contains(&short), "{short}");

        let mut transform = world.get::<Transform>(wall).unwrap().load();
        transform.scale = [1.0, 1.0, 3.0];
        world.insert(wall, Transform::new(transform));
        settle(&mut builder, &mut world);
        let long = walk(&world, WEST, EAST).expect("around the longer wall");
        if follows {
            assert!(long > 35.0, "{long}");
        } else {
            assert!((long - short).abs() < 0.1, "{long}, not {short}");
        }
    }
}

#[test]
fn a_navmesh_follows_the_level_and_ships_with_it() {
    let _session = session();
    let project = tempfile::tempdir().unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().to_string_lossy().into_owned());
    let mut world = world();
    let mut builder = NavmeshBuilder::default();

    // A floor with a wall across it, and a gap in the wall.
    collider(&mut world, "floor", [0.0, -0.5, 0.0], [20.0, 0.5, 20.0]);
    collider(&mut world, "wall_a", [0.0, 1.5, -11.0], [0.25, 1.5, 9.0]);
    let wall = collider(&mut world, "wall_b", [0.0, 1.5, 11.0], [0.25, 1.5, 9.0]);
    settle(&mut builder, &mut world);
    assert!(navigation::of(&world).is_none(), "no navmesh, no work");

    let home = object(&mut world, "navmesh", [0.0, 0.0, 0.0]);
    attach_value(
        &mut world,
        home,
        NavmeshComponent {
            size: [40.0, 10.0, 40.0],
            ..NavmeshComponent::default()
        },
    )
    .unwrap();
    settle(&mut builder, &mut world);
    let straight = walk(&world, WEST, EAST).expect("through the gap");
    assert!((straight - 20.0).abs() < 0.1, "{straight}");

    // The wall closes the gap: around is off the floor, so there is no way.
    move_to(&mut world, wall, [0.0, 1.5, 7.0]);
    settle(&mut builder, &mut world);
    let around = walk(&world, WEST, EAST).expect("past the other end");
    assert!(around > 35.0, "{around}");
    move_to(&mut world, wall, [0.0, 1.5, 11.0]);
    settle(&mut builder, &mut world);
    assert!((walk(&world, WEST, EAST).unwrap() - straight).abs() < 0.1);

    // A crate that physics moves is not ground; its area blocks instead.
    let door = object(&mut world, "door", [0.0, 1.0, 0.0]);
    attach_value(
        &mut world,
        door,
        NavAreaComponent {
            size: [0.5, 2.0, 4.2],
            ..NavAreaComponent::default()
        },
    )
    .unwrap();
    settle(&mut builder, &mut world);
    assert_eq!(walk(&world, WEST, EAST), None, "the door is shut");

    // Until there is a way over the wall.
    let ladder = object(&mut world, "ladder", [0.0, 0.0, -10.0]);
    attach_value(
        &mut world,
        ladder,
        NavLinkComponent {
            from: [-1.5, 0.0, 0.0],
            to: [1.5, 0.0, 0.0],
            ..NavLinkComponent::default()
        },
    )
    .unwrap();
    settle(&mut builder, &mut world);
    assert!(walk(&world, WEST, EAST).is_some(), "over the ladder");
    world.despawn(ladder);
    settle(&mut builder, &mut world);
    assert_eq!(walk(&world, WEST, EAST), None);
    move_to(&mut world, door, [0.0, 1.0, -30.0]);
    settle(&mut builder, &mut world);
    let open = walk(&world, WEST, EAST).expect("the door is open");
    assert!((open - straight).abs() < 0.5, "{open}");

    // Saved, then read by a game that has no collider to look at.
    let written = save(&mut world);
    assert_eq!(written.len(), 1, "{written:?}");
    assert!(Path::new(project.path()).join(&written[0]).is_file());
    assert!(
        save(&mut world).is_empty(),
        "an unchanged file is not written again"
    );
    let (_, saved) = world.query::<&NavmeshComponent>().next().unwrap();
    let saved = saved.clone();
    let mut game = self::world();
    let home = object(&mut game, "navmesh", [0.0, 0.0, 0.0]);
    attach_value(&mut game, home, saved).unwrap();
    let until = Instant::now() + Duration::from_secs(20);
    while walk(&game, WEST, EAST).is_none() {
        assert!(Instant::now() < until, "the saved tiles never arrived");
        follow(&mut game);
        std::thread::sleep(Duration::from_millis(2));
    }
    while navigation::of(&game).unwrap().read().is_settling() {
        follow(&mut game);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!((walk(&game, WEST, EAST).unwrap() - straight).abs() < 0.1);

    // The region of a wall closes: its colliders go, its navmesh does not.
    let across = ([-10.0, 0.0, 11.0], [10.0, 0.0, 11.0]);
    let around = walk(&world, across.0, across.1).expect("around the wall");
    assert!(around > 21.0, "{around}");
    let closed = absent::Area {
        min: [-5.0, -20.0],
        max: [5.0, 20.0],
    };
    absent::set(&world, &[closed]);
    world.despawn_tree(wall);
    settle(&mut builder, &mut world);
    assert_eq!(walk(&world, across.0, across.1), Some(around));
    assert!(save(&mut world).is_empty(), "the file is as it was");
    // It opens, and the wall is not in it any more.
    absent::set(&world, &[]);
    object(&mut world, "something", [0.0; 3]);
    settle(&mut builder, &mut world);
    let straight = walk(&world, across.0, across.1).expect("through where it was");
    assert!((straight - 20.0).abs() < 0.1, "{straight}");
}

/// Call a component's method as a Blueprint does, on the component's entity.
fn call(
    world: &mut World,
    instance: Entity,
    class: &str,
    method: &str,
    argument: Box<dyn std::any::Any>,
) {
    let class = component_id_for_class(class).unwrap();
    world
        .call_component_method(instance, class, method, &mut [argument])
        .unwrap();
}

/// What was queued for `on`, by name.
fn heard(world: &mut World, on: Entity) -> Vec<String> {
    world
        .remove::<ComponentEventOutbox>(on)
        .map(|outbox| outbox.events.into_iter().map(|event| event.name).collect())
        .unwrap_or_default()
}

fn position(world: &World, object: Entity) -> DVec3 {
    world
        .get::<Transform>(object)
        .unwrap()
        .load()
        .position
        .into()
}

/// Walk until every one of `agents` stands still, and say how long it took.
fn until_still(world: &mut World, agents: &[Entity], limit: f32) -> f32 {
    let mut seconds = 0.0;
    while agents
        .iter()
        .any(|&one| agent::status(world, one) == Status::Moving)
    {
        assert!(seconds < limit, "still walking after {seconds} s");
        follow(world);
        agent::drive(world, 1.0 / 30.0);
        seconds += 1.0 / 30.0;
    }
    seconds
}

/// A path tried in the Navigation mode is found, and drawn, though nothing in
/// the level changes.
#[test]
fn trying_a_path_asks_for_the_steps_it_needs() {
    let _session = session();
    let mut world = world();
    let mut builder = NavmeshBuilder::default();
    collider(&mut world, "floor", [0.0, -0.5, 0.0], [20.0, 0.5, 20.0]);
    let home = object(&mut world, "navmesh", [0.0, 0.0, 0.0]);
    attach_value(&mut world, home, NavmeshComponent::default()).unwrap();
    settle(&mut builder, &mut world);
    assert!(!needs_steps(&world), "a level nobody edits costs nothing");

    let navigation = navigation::of(&world).unwrap();
    // The overlay's part of a frame.
    let draw = || {
        let mut now = navigation.write();
        now.probe.drawn = now.probe.on.then(|| now.shown());
    };
    {
        let mut now = navigation.write();
        now.probe.on = true;
        now.probe.changes += 1;
        now.probe.from = Some(DVec3::from(WEST));
        now.probe.to = Some(DVec3::from(EAST));
    }
    let mut drawn = false;
    for _ in 0..10 {
        if !needs_steps(&world) {
            break;
        }
        draw();
        drawn = matches!(navigation.read().probe.route, Some(Ok(_)));
        builder.update(&mut world);
    }
    assert!(drawn, "the way was drawn");
    assert!(!needs_steps(&world), "and then it is quiet again");

    navigation.write().probe.on = false;
    assert!(needs_steps(&world), "leaving the mode clears the lines");
    draw();
    assert!(!needs_steps(&world));
}

#[test]
fn agents_walk_where_they_are_sent_and_say_how_it_ended() {
    let _session = session();
    let mut world = world();
    let mut builder = NavmeshBuilder::default();
    // Two floors with a gap between them, and a wall on the first.
    collider(&mut world, "floor", [0.0, -0.5, 0.0], [12.0, 0.5, 12.0]);
    collider(&mut world, "island", [20.0, -0.5, 0.0], [4.0, 0.5, 4.0]);
    collider(&mut world, "wall", [0.0, 1.5, -2.0], [0.25, 1.5, 10.0]);
    let home = object(&mut world, "navmesh", [5.0, 0.0, 0.0]);
    let size = [60.0, 10.0, 40.0];
    attach_value(
        &mut world,
        home,
        NavmeshComponent {
            size,
            ..NavmeshComponent::default()
        },
    )
    .unwrap();

    // A cart: its origin is half a metre over the ground, and stays there.
    let cart = object(&mut world, "cart", [-6.0, 0.5, 0.0]);
    let on_cart = attach_value(&mut world, cart, NavAgentComponent::default()).unwrap();
    settle(&mut builder, &mut world);
    agent::move_to(&mut world, on_cart, Goal::Point(DVec3::new(6.0, 0.0, 0.0))).unwrap();
    let took = until_still(&mut world, &[on_cart], 60.0);
    let end = position(&world, cart);
    assert!(end.distance(DVec3::new(6.0, 0.5, 0.0)) < 0.5, "{end}");
    // Round the wall's end, at 1.6 m a second.
    assert!((11.0..17.0).contains(&took), "{took}");
    assert_eq!(heard(&mut world, on_cart), ["NavAgentComponent.arrived"]);

    // Off to the island: no way, so as near as it gets, and it says so.
    agent::move_to(&mut world, on_cart, Goal::Point(DVec3::new(20.0, 0.0, 0.0))).unwrap();
    until_still(&mut world, &[on_cart], 60.0);
    assert!(matches!(agent::status(&world, on_cart), Status::Failed(_)));
    assert!(position(&world, cart).x > 10.5);
    assert_eq!(
        heard(&mut world, on_cart),
        ["NavAgentComponent.could_not_reach"]
    );

    // A link over the gap, and the cart follows something there.
    let bridge = object(&mut world, "bridge", [0.0, 0.0, 0.0]);
    let link = NavLinkComponent {
        from: [11.0, 0.0, 0.0],
        to: [17.0, 0.0, 0.0],
        ..NavLinkComponent::default()
    };
    let on_bridge = attach_value(&mut world, bridge, link).unwrap();
    let lead = object(&mut world, "lead", [22.0, 0.0, 2.0]);
    settle(&mut builder, &mut world);
    agent::move_to(&mut world, on_cart, Goal::Object(lead)).unwrap();
    until_still(&mut world, &[on_cart], 60.0);
    assert_eq!(heard(&mut world, on_bridge), ["NavLinkComponent.used"]);
    let end = position(&world, cart);
    assert!(end.distance(DVec3::new(22.0, 0.5, 2.0)) < 0.5, "{end}");

    // A character is asked to walk, not carried.
    let person = object(&mut world, "person", [-6.0, 0.0, 4.0]);
    place_component(
        &mut world,
        person,
        NewInstance::new("CharacterComponent"),
        ComponentPayload::Json(json!({})),
    )
    .unwrap();
    let on_person = attach_value(&mut world, person, NavAgentComponent::default()).unwrap();
    agent::move_to(
        &mut world,
        on_person,
        Goal::Point(DVec3::new(-6.0, 0.0, 9.0)),
    )
    .unwrap();
    for _ in 0..30 {
        follow(&mut world);
        agent::drive(&mut world, 1.0 / 30.0);
    }
    let asked =
        get_component_property(&world, person, "CharacterComponent", 0, "world_input").unwrap();
    assert!(asked[2].as_f64().unwrap() > 0.9, "{asked}");
    assert_eq!(position(&world, person), DVec3::new(-6.0, 0.0, 4.0));
}

/// Fly to `goal`, and say how many seconds it took.
fn fly(world: &mut World, bird: Entity, goal: [f64; 3]) -> f32 {
    agent::move_to(world, bird, Goal::Point(goal.into())).unwrap();
    let mut seconds = 0.0;
    while agent::status(world, bird) == Status::Moving && seconds < 40.0 {
        build::play(world);
        agent::drive(world, 1.0 / 60.0);
        std::thread::sleep(Duration::from_millis(16));
        seconds += 1.0 / 60.0;
    }
    assert_eq!(agent::status(world, bird), Status::Arrived);
    seconds
}

/// A door on a kinematic body, which physics leaves where a script puts it.
#[test]
fn a_bird_goes_through_a_door_when_a_script_opens_it() {
    let _session = session();
    let mut world = world();
    let world = &mut world;
    for side in [-1.0, 1.0] {
        let at = [0.0, 20.0, side * 21.5];
        collider(world, &format!("wall {side}"), at, [0.5, 40.0, 20.0]);
    }
    let door = collider(world, "door", [0.0, 20.0, 0.0], [0.3, 40.0, 1.5]);
    place_component(
        world,
        door,
        NewInstance::new("RigidBodyComponent"),
        ComponentPayload::Json(json!({ "body_type": "Kinematic" })),
    )
    .unwrap();
    let object = object(world, "bird", [-6.0, 2.0, 0.0]);
    let bird = attach_value(
        world,
        object,
        NavAgentComponent {
            movement: agent::Movement::Flying,
            walk_speed: 5.0,
            ..NavAgentComponent::default()
        },
    )
    .unwrap();
    let shut = fly(world, bird, [6.0, 2.0, 0.0]);
    assert!(shut > 10.0, "{shut} s with the door shut");
    move_to(world, door, [0.0, 20.0, 3.0]);
    // Until that is noticed: a way that is still free is kept.
    for _ in 0..60 {
        build::play(world);
        std::thread::sleep(Duration::from_millis(16));
    }
    let open = fly(world, bird, [-6.0, 2.0, 0.0]);
    assert!(open < 6.0, "{open} s with the door open");
}

#[test]
fn a_crowd_shares_one_goal_and_one_doorway() {
    let _session = session();
    let mut world = world();
    let mut builder = NavmeshBuilder::default();
    collider(&mut world, "floor", [0.0, -0.5, 0.0], [20.0, 0.5, 20.0]);
    collider(&mut world, "wall_a", [0.0, 1.5, -10.6], [0.25, 1.5, 9.4]);
    collider(&mut world, "wall_b", [0.0, 1.5, 10.6], [0.25, 1.5, 9.4]);
    let home = object(&mut world, "navmesh", [0.0, 0.0, 0.0]);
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
    let mut agents = Vec::new();
    for i in 0..50 {
        let side = if i < 25 { -1.0 } else { 1.0 };
        let at = [
            side * (5.0 + f64::from(i % 5) * 1.5),
            0.0,
            f64::from(i % 25 / 5) * 1.5 - 3.0,
        ];
        let owner = object(&mut world, &format!("one_{i}"), at);
        agents.push(attach_value(&mut world, owner, NavAgentComponent::default()).unwrap());
    }
    settle(&mut builder, &mut world);
    // Each side goes to one point on the other: only one can stand on it.
    for (i, &one) in agents.iter().enumerate() {
        let x = if i < 25 { 10.0 } else { -10.0 };
        agent::move_to(&mut world, one, Goal::Point(DVec3::new(x, 0.0, 0.0))).unwrap();
    }
    let started = Instant::now();
    let took = until_still(&mut world, &agents, 120.0);
    println!(
        "50 through one door in {took:.1} s, {:.3} ms a frame",
        started.elapsed().as_secs_f32() * 1000.0 / (took * 30.0)
    );
    let there = agents
        .iter()
        .filter(|&&one| agent::status(&world, one) == Status::Arrived)
        .count();
    assert_eq!(
        there,
        50,
        "{:?}",
        agents
            .iter()
            .map(|&one| agent::status(&world, one))
            .collect::<Vec<_>>()
    );
}

/// A crowd that takes longer than the project allows: those who are far decide
/// less often, and nobody is seen to jump.
#[test]
fn a_crowd_without_time_walks_in_steps_nobody_sees() {
    let _session = session();
    let mut world = world();
    let mut builder = NavmeshBuilder::default();
    collider(&mut world, "floor", [0.0, -0.5, 0.0], [100.0, 0.5, 100.0]);
    let home = object(&mut world, "navmesh", [0.0, 0.0, 0.0]);
    let level = NavmeshComponent {
        size: [200.0, 10.0, 200.0],
        ..NavmeshComponent::default()
    };
    attach_value(&mut world, home, level).unwrap();
    let player = object(&mut world, "player", [-90.0, 0.0, 0.0]);
    let team = NoticeableComponent {
        team: "Player".into(),
        ..NoticeableComponent::default()
    };
    attach_value(&mut world, player, team).unwrap();
    let mut agents = Vec::new();
    for i in 0..600 {
        let at = [
            f64::from(i / 30) * 3.0 - 60.0,
            0.0,
            f64::from(i % 30) * 3.0 - 45.0,
        ];
        let owner = object(&mut world, &format!("one_{i}"), at);
        let one = attach_value(&mut world, owner, NavAgentComponent::default()).unwrap();
        agents.push((owner, one, at));
    }
    // One of them has senses, which know where the players are.
    attach_value(&mut world, agents[0].0, SensesComponent::default()).unwrap();
    settle(&mut builder, &mut world);
    for &(_, one, at) in &agents {
        let to = DVec3::new(at[0] + 30.0, 0.0, at[2]);
        agent::move_to(&mut world, one, Goal::Point(to)).unwrap();
    }
    const FRAME: f64 = 1.0 / 30.0;
    while (agents.iter()).any(|one| agent::ahead(&world, one.1).is_empty()) {
        follow(&mut world);
        agent::drive(&mut world, FRAME as f32);
        std::thread::sleep(Duration::from_millis(1));
    }
    // Far less than a frame of them takes here.
    budget::register(global_config());
    let time = global_config().owner_handle(NS_PROJECT, OWNER).unwrap();
    time.set(FRAME_MS, 0.5).unwrap();
    let places = |world: &World| -> Vec<DVec3> {
        let places = agents.iter().map(|one| position(world, one.0));
        places.collect()
    };
    let started = places(&world);
    let mut before = started.clone();
    let speed = f64::from(NavAgentComponent::default().walk_speed);
    let mut furthest = 0.0_f64;
    for frame in 0..300 {
        follow(&mut world);
        senses::look(&world, FRAME as f32);
        senses::notice(&mut world);
        agent::drive(&mut world, FRAME as f32);
        let now = places(&world);
        for (now, before) in now.iter().zip(&before).filter(|_| frame > 90) {
            // Two thousandths of the way to it, or what it walks in a frame.
            let away = now.distance(DVec3::new(-90.0, 0.0, 0.0));
            let unseen = (away * 0.004).max(speed * FRAME) + speed * FRAME;
            furthest = furthest.max(now.distance(*before) / unseen);
        }
        before = now;
    }
    assert!(
        furthest < 1.05,
        "a step {furthest} times as long as is seen"
    );
    // And they get on as fast as the others.
    let on = before
        .iter()
        .zip(&agents)
        .map(|(now, one)| now.x - one.2[0]);
    let slowest = on.fold(f64::INFINITY, f64::min);
    assert!(slowest > speed * 10.0 * 0.85, "only {slowest} m in 10 s");
}

/// A wall at x = 0, from the ground to 3 m, for z > -5.
struct Wall;

impl physics_api::world::Physics for Wall {
    fn layers(&self, _: &str) -> LayerMask {
        LayerMask::ALL
    }

    fn raycast(&self, ray: &Ray, _: &Filter) -> Option<Hit> {
        let way = ray.direction.normalize().as_dvec3();
        let distance = -ray.origin.x / way.x;
        let point = ray.origin + way * distance;
        let hit = distance > 0.0
            && distance <= f64::from(ray.length)
            && point.z > -5.0
            && (0.0..3.0).contains(&point.y);
        let found = Found {
            object: None,
            component: None,
            layers: LayerMask::ALL,
            surface: "default",
        };
        hit.then_some(Hit {
            found,
            point,
            normal: Vec3::X,
            distance: distance as f32,
        })
    }

    fn raycast_all(&self, ray: &Ray, filter: &Filter) -> Vec<Hit> {
        self.raycast(ray, filter).into_iter().collect()
    }

    fn sweep(&self, _: &Placed, _: Vec3, _: f32, _: &Filter) -> Option<Hit> {
        None
    }

    fn overlaps(&self, _: &Placed, _: &Filter) -> Vec<Found> {
        Vec::new()
    }

    fn push(&self, _: Push) {}

    fn blast(&self, _: Blast) {}
}

#[test]
fn an_npc_sees_hears_and_forgets() {
    let _session = session();
    let mut world = world();
    let physics = world.spawn();
    world.insert(physics, PhysicsHere(std::sync::Arc::new(Wall)));
    let person = |world: &mut World, name: &str, team: &str, at: [f64; 3]| {
        let owner = object(world, name, at);
        let on = attach_value(
            world,
            owner,
            NoticeableComponent {
                team: team.into(),
                ..NoticeableComponent::default()
            },
        )
        .unwrap();
        (owner, on)
    };
    // Looks along -Z.
    let (guard, noticed_guard) = person(&mut world, "guard", "guards", [5.0, 0.0, 5.0]);
    let on_guard = attach_value(
        &mut world,
        guard,
        SensesComponent {
            forgets_after: 1.0,
            ..SensesComponent::default()
        },
    )
    .unwrap();
    let _friend = person(&mut world, "friend", "guards", [5.0, 0.0, 2.0]);
    let (thief, noticed_thief) = person(&mut world, "thief", "thieves", [-5.0, 0.0, 0.0]);
    let run = |world: &mut World, seconds: f32| {
        for _ in 0..(seconds * 30.0).ceil() as u32 {
            senses::look(world, 1.0 / 30.0);
            senses::notice(world);
        }
    };
    let seen = |world: &World| senses::fill(world, guard, "seen", ValueType::Object);

    run(&mut world, 0.5);
    assert_eq!(
        seen(&world),
        Value::None,
        "behind the wall, and a friend is no enemy"
    );
    move_to(&mut world, thief, [5.0, 0.0, 12.0]);
    run(&mut world, 0.5);
    assert_eq!(seen(&world), Value::None, "behind its back");
    move_to(&mut world, thief, [4.0, 0.0, -6.0]);
    run(&mut world, 0.5);
    assert_eq!(seen(&world), Value::Object(thief.bits()));
    assert_eq!(heard(&mut world, on_guard), ["SensesComponent.sensed"]);

    // Gone behind the wall: known for a second, where it was last seen.
    move_to(&mut world, thief, [-5.0, 0.0, 0.0]);
    run(&mut world, 0.5);
    assert_eq!(
        senses::fill(&world, guard, "seen", ValueType::Position),
        Value::Position([4.0, 0.0, -6.0])
    );
    run(&mut world, 1.0);
    assert_eq!(seen(&world), Value::None);
    assert_eq!(heard(&mut world, on_guard), ["SensesComponent.lost"]);

    // A step nobody could hear from here, then a shot through the wall.
    let noise = |world: &mut World, reach: f32| {
        call(
            world,
            noticed_thief,
            "NoticeableComponent",
            "make_noise",
            Box::new(reach),
        );
    };
    noise(&mut world, 5.0);
    run(&mut world, 0.2);
    assert_eq!(
        senses::fill(&world, guard, "heard", ValueType::Position),
        Value::None
    );
    noise(&mut world, 100.0);
    run(&mut world, 0.2);
    assert_eq!(
        senses::fill(&world, guard, "heard", ValueType::Position),
        Value::Position([-5.0, 0.0, 0.0])
    );

    call(
        &mut world,
        noticed_guard,
        "NoticeableComponent",
        "report_damage",
        Box::new(thief),
    );
    assert_eq!(
        senses::fill(&world, guard, "attacker", ValueType::Object),
        Value::Object(thief.bits())
    );
    world.despawn(thief);
    run(&mut world, 0.1);
    assert_eq!(
        senses::fill(&world, guard, "attacker", ValueType::Object),
        Value::None
    );
}
