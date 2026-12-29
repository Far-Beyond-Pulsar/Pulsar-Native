//! Fluids in a multiplayer game: the players see the server's water and gas and
//! what is in its tanks, whenever they join, and move none on their own.

#![expect(clippy::disallowed_methods)]

use std::time::{Duration, Instant};

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::SceneWorldExt as _;
use fluids_component::ground::to_sim;
use fluids_component::session::FluidSession;
use fluids_component::simulation::{Point, Reading};
use fluids_sim::Amount;
use installed_plugins::fluids_plugin::fluids_component;
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::HEADLESS_STEP;
use pulsar_game::tick::TickLoop;
use pulsar_scenedb::Entity;
use pulsar_world_registry::pulsar_scene_model::attachments;
use serde_json::json;

#[path = "common/basin.rs"]
mod basin;
#[path = "common/blueprint_game.rs"]
mod blueprint_game;
use blueprint_game::{component, level, object, write};

/// One of the basin's walls.
fn last_block() -> String {
    format!("block-{}", basin::blocks().len() - 1)
}

/// The basin of `common/basin.rs` with the shed beside it, and a tank with a
/// few litres.
fn write_level(project: &std::path::Path) {
    let placed = |id: &str, position: [f64; 3]| {
        let mut object = object(id, 0.0);
        object["transform"]["position"] = json!(position);
        object
    };
    let mut objects = vec![
        placed("pond", [0.0, 1.5, 0.0]),
        placed("tank", [0.0, 5.0, 0.0]),
    ];
    let mut components = json!({
        "pond": [component("FluidBodyComponent", json!({ "size": [8.0, 8.0], "depth": 3.0 }))],
        "tank": [component(
            "FluidContainerComponent",
            json!({ "capacity_litres": 2000.0, "start_litres": 5.0 }),
        )],
    });
    let blocks = basin::blocks().into_iter().chain(basin::shed());
    for (index, (middle, half_extents)) in blocks.enumerate() {
        let id = format!("block-{index}");
        objects.push(placed(&id, middle));
        components[&id] = json!([component(
            "ColliderComponent",
            json!({ "half_extents": half_extents }),
        )]);
    }
    // The wall that goes, on every machine.
    let wall = &mut components[&last_block()];
    let replicated = component(
        "ReplicationComponent",
        json!({ "replicated": true, "seen_by": "Everyone" }),
    );
    wall.as_array_mut().expect("a list").push(replicated);
    write(
        &project.join("a.level"),
        &level(objects, components, json!({})),
    );
}

fn game() -> TickLoop {
    pulsar_settings::register_all_settings(engine_state::settings::global_config());
    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    game.set_blocking_level_loads(true);
    game
}

/// One step of every game, in the time it takes to play: what goes between
/// them does not go faster.
fn tick(games: &mut [TickLoop]) {
    let next = Instant::now() + HEADLESS_STEP;
    for game in games.iter_mut() {
        game.tick_once();
        // As a game that draws and a dedicated server do.
        let mut store = game.scene_store.write_traced();
        pulsar_world_registry::install_scene_subsystems(&mut store);
        store.simulate();
        drop(store);
        if let Some(session) = game.session().scope().resource::<FluidSession>() {
            session.wait();
        }
    }
    std::thread::sleep(next.saturating_duration_since(Instant::now()));
}

#[track_caller]
fn run_until(games: &mut [TickLoop], what: &str, done: impl Fn(&[TickLoop]) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(90);
    while !done(games) {
        assert!(Instant::now() < deadline, "timed out: {what}");
        tick(games);
    }
}

fn fluids<R>(game: &TickLoop, read: impl FnOnce(&FluidSession) -> R) -> Option<R> {
    game.session().scope().resource::<FluidSession>().map(read)
}

/// The surface every metre of the floor and the basin; empty with no fluid in
/// the level.
fn surface(game: &TickLoop) -> Vec<Option<f64>> {
    let read = fluids(game, |session| {
        session.shared().with(|simulation| {
            let world = simulation.world();
            assert!(world.balance().is_empty(), "off by {:?}", world.balance());
            let points =
                (-19..=19).flat_map(|x| (-19..=19).map(move |z| [f64::from(x), 1.0, f64::from(z)]));
            points
                .map(|[x, y, z]| world.sample(to_sim([x + 0.25, y, z + 0.25])))
                .map(|sample| sample.map(|sample| sample.surface))
                .collect()
        })
    });
    read.flatten().unwrap_or_default()
}

/// The largest difference between two surfaces, in metres, and the places in
/// a hundred where only one is wet.
fn apart(a: &[Option<f64>], b: &[Option<f64>]) -> (f64, usize) {
    assert_eq!(a.len(), b.len(), "both have fluid");
    let pairs = || a.iter().zip(b);
    let both = pairs().filter_map(|(a, b)| Some((a.as_ref()? - b.as_ref()?).abs()));
    let one = pairs().filter(|(a, b)| a.is_some() != b.is_some()).count();
    (both.fold(0.0, f64::max), one * 100 / a.len())
}

/// The tank's object and its container.
fn tank(game: &TickLoop) -> (Entity, Entity) {
    let store = game.scene_store.read_traced();
    let object = store.world.entity_for("tank").expect("in the level");
    (object, attachments::instances(&store.world, object)[0])
}

fn litres(game: &TickLoop) -> f64 {
    let (_, container) = tank(game);
    let reading = fluids(game, |session| session.shared().reading(container));
    match reading.flatten() {
        Some(Reading::Container { contents, .. }) => contents.total().litres(),
        _ => f64::NAN,
    }
}

/// How much of the air is gas all over the shed, and the m³ of it.
fn gas(game: &TickLoop) -> (Vec<f32>, f64) {
    let read = fluids(game, |session| {
        session.shared().with(|simulation| {
            let world = simulation.world();
            assert!(world.balance().is_empty(), "off by {:?}", world.balance());
            let part = |point: [f64; 3]| {
                let air = world.air_at(to_sim(point));
                air.map_or(0.0, |air| air.parts.iter().map(|(_, part)| part).sum())
            };
            let all = world.air_contents().total().m3();
            (basin::in_shed().map(part).collect(), all)
        })
    });
    read.flatten().unwrap_or_default()
}

/// Lets smoke out in a corner of the shed.
fn smoke(game: &TickLoop, m3: f64) -> Result<f64, String> {
    let smoke = fluids_component::fluids::named("smoke").unwrap();
    let place = fluids_sim::Place {
        at: to_sim([-13.5, 0.5, 12.0]).into(),
        radius: 1.0,
    };
    let to = Point::Air(place, Some(smoke));
    let moved = fluids(game, |session| {
        let shared = session.shared();
        shared.transfer(Point::Outside(smoke), to, Amount::from_m3(m3))
    });
    Ok(moved.expect("fluid is in play")?.total().m3())
}

/// Scoops litres out of the basin into the tank.
fn scoop(game: &TickLoop, litres: f64) -> Result<f64, String> {
    let (object, _) = tank(game);
    let at = Point::Ground(fluids_sim::Place {
        at: to_sim([0.0, 1.0, 0.0]).into(),
        radius: 2.0,
    });
    let moved = fluids(game, |session| {
        session
            .shared()
            .transfer(at, Point::ContainerOf(object), Amount::from_litres(litres))
    });
    Ok(moved.expect("fluid is in play")?.total().litres())
}

#[test]
fn players_see_the_flood_of_the_server() {
    let project = tempfile::tempdir().expect("a folder");
    write_level(project.path());
    pulsar_content::set_current(Some(ContentRoot::project(project.path())));

    let mut server = game();
    server.request_level("a.level");
    server.tick_once();
    let address = server
        .host(([127, 0, 0, 1], 0).into(), None)
        .expect("listens")
        .to_string();
    let join = || {
        let mut client = game();
        client.connect(&address, None).expect("connects");
        client
    };
    let wet = |game: &TickLoop| surface(game).iter().any(Option::is_some);
    let mut games = vec![server, join()];
    run_until(&mut games, "the player sees the pond", |g| {
        g.iter().all(wet)
    });

    // Buckets are the server's to fill, and what is in them is told.
    let before = litres(&games[1]);
    let refused = scoop(&games[1], 100.0);
    assert!(refused.unwrap_err().contains("only the server"));
    assert_eq!(litres(&games[1]), before);
    let moved = scoop(&games[0], 1000.0).unwrap();
    assert!(moved > 900.0, "{moved}");
    run_until(&mut games, "the player's tank is as full", |g| {
        litres(&g[1]) == litres(&g[0])
    });

    // So is the air.
    assert!(smoke(&games[1], 6.0)
        .unwrap_err()
        .contains("only the server"));
    assert_eq!(smoke(&games[0], 6.0), Ok(6.0));
    assert_eq!(gas(&games[1]).1, 0.0);

    // The dam breaks: they see it run, and someone joins while it does.
    {
        let mut store = games[0].scene_store.write_traced();
        let wall = store.world.entity_for(&last_block()).unwrap();
        store.world.despawn_tree(wall);
    }
    for _ in 0..90 {
        tick(&mut games);
    }
    let (most, only_one) = apart(&surface(&games[0]), &surface(&games[1]));
    println!(
        "a second and a half after the dam broke: {most} m apart, {only_one}% wet in one only"
    );
    assert!(most < 0.25 && only_one < 5);
    games.push(join());
    run_until(&mut games, "someone joins late", |g| wet(&g[2]));
    for _ in 0..90 {
        tick(&mut games);
    }
    for player in &games[1..] {
        let (most, only_one) = apart(&surface(&games[0]), &surface(player));
        println!(
            "a second and a half after someone joined: {most} m apart, {only_one}% wet in one only"
        );
        assert!(most < 0.25 && only_one < 5);
        assert_eq!(litres(player), litres(&games[0]));
    }

    // Later nobody can tell them apart, though it still sways.
    for _ in 0..300 {
        tick(&mut games);
    }
    for player in &games[1..] {
        let (most, only_one) = apart(&surface(&games[0]), &surface(player));
        println!("five seconds later: {most} m apart, {only_one}% wet in one only");
        assert!(most < 0.05 && only_one == 0);
    }

    // The smoke filled the shed, for everyone alike.
    let [here, all] = [gas(&games[0]).0, vec![0.0; 36]];
    let off = |a: &[f32], b: &[f32]| {
        a.iter()
            .zip(b)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max)
    };
    assert!(off(&here, &all) > 0.1, "{here:?}");
    for player in &games[1..] {
        let (there, m3) = gas(player);
        println!("smoke: {m3} m3, {} apart", off(&here, &there));
        assert!(
            (m3 - 6.0).abs() < 0.2 && off(&here, &there) < 0.03,
            "{m3} {there:?}"
        );
    }
}
