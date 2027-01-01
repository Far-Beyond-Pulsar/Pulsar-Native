//! Who and what goes with a car in a multiplayer game over a bad network (100 ms
//! each way, one datagram in twenty lost): a passenger in it, a player standing
//! on its roof, and a trailer behind it.

use std::path::Path;
use std::time::{Duration, Instant};

use engine_backend::scene::SceneWorldExt as _;
use engine_backend::scene::lock::SceneLockExt as _;
use glam::{DVec3, EulerRot, Quat};
use installed_plugins as _;
use installed_plugins::physics_plugin::CharacterControllerComponent;
use pulsar_class::replication::{PlayerId, local_player, owner_of, set_owner};
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::HEADLESS_STEP;
use pulsar_game::tick::TickLoop;
use pulsar_net::link_sim::LinkQuality;
use pulsar_world_registry::SessionKind;
use pulsar_world_registry::pulsar_scene_model::hierarchy_transform::{
    world_transform_of, write_transforms,
};
use pulsar_world_registry::pulsar_scene_model::{Transform, attachments};
use serde_json::{Value, json};

use super::vehicles_multiplayer::{at, drives, look, press, write_examples};
use crate::common::blueprint_game::{
    Graph, component, level, object, package_loose, write, write_class,
};
use crate::common::session::session;

const CAR: &str = "car";
const TRAILER: &str = "trailer";
const SERVER: usize = 0;
/// Who drives.
const ANN: usize = 1;
/// Who rides along.
const BOB: usize = 2;
/// Where a passenger sits, in the car.
const SEAT: DVec3 = DVec3::new(0.4, 1.0, 0.0);
/// How far the hitch is behind the car's origin, and before the trailer's.
const HITCH: [f32; 2] = [2.4, 2.0];
const LINK: LinkQuality = LinkQuality {
    loss: 0.05,
    latency: Duration::from_millis(100),
    jitter: Duration::from_millis(10),
    bytes_per_s: 0,
    queue: Duration::ZERO,
};

fn write_project(root: &Path, trailer: bool) {
    write(&root.join("Pulsar.toml"), "[project]\nname = \"t\"\n");
    write_examples(root);
    let project = r#"{ "startup_level": "scene/a.level", "levels": [] }"#;
    write(&root.join("Pulsar/project.json"), project);
    let slot = |n: u32, class: &str| {
        json!({
            "slot_id": format!("9e000000-0000-4000-8000-0000000000{n:02x}"),
            "class_name": class, "enabled": true, "data": {}
        })
    };
    let graph = Graph::default().blueprint(&[], &["pulsar.PlayerCharacter"]);
    write_class(
        root,
        "Rider",
        "9e000000-0000-4000-8000-000000000040",
        &graph,
        json!([
            slot(1, "CharacterComponent"),
            slot(2, "CharacterControllerComponent")
        ]),
    );
    let ground = json!({ "half_extents": [1000.0, 0.5, 1000.0] });
    let mut objects = vec![
        object("ground", -0.5),
        object("camera", 5.0),
        object(CAR, 0.0),
    ];
    let vehicle = |asset: &str| {
        json!([
            component("VehicleComponent", json!({ "vehicle_asset": asset })),
            component("RigidBodyComponent", json!({})),
        ])
    };
    let mut components = json!({
        "ground": [component("ColliderComponent", ground)],
        "camera": [component("CameraComponent", json!({}))],
        CAR: vehicle("examples/vehicles/hatchback.vehicle"),
    });
    if trailer {
        // What the editor's trailer starts as: the hatchback's wheels on one
        // axle, and no engine.
        let path = root.join("examples/vehicles/hatchback.vehicle");
        let text = std::fs::read_to_string(path).unwrap();
        let mut file: Value = serde_json::from_str(&text).unwrap();
        file["id"] = json!("7e1c0000-0003-4a00-9000-0000000000ff");
        file["engine"] = Value::Null;
        file["mass"] = json!(500);
        file["center_of_mass"] = json!([0.0, 0.55, 0.0]);
        file["shapes"] =
            json!([{ "center": [0.0, 0.7, 0.0], "kind": "box", "size": [1.4, 0.5, 2.0] }]);
        file["seats"] = json!([]);
        let mut axle = file["axles"][1].clone();
        for wheel in axle["wheels"].as_array_mut().unwrap() {
            wheel["mount"][2] = json!(0.0);
        }
        axle["handbrake"] = json!(0);
        file["axles"] = json!([axle]);
        write(
            &root.join("examples/vehicles/trailer.vehicle"),
            &file.to_string(),
        );
        let mut it = object(TRAILER, 0.0);
        // Ahead is -z.
        it["transform"]["position"] = json!([0.0, 0.0, HITCH[0] + HITCH[1]]);
        objects.push(it);
        let mut parts = vehicle("examples/vehicles/trailer.vehicle");
        parts.as_array_mut().unwrap().push(component(
            "JointComponent",
            json!({
                "kind": "BallSocket",
                "connected_object": CAR,
                "anchor": [0.0, 0.5, -HITCH[1]],
                "connected_anchor": [0.0, 0.5, HITCH[0]],
            }),
        ));
        components[TRAILER] = parts;
    }
    let settings = json!({
        "player_character_blueprint": "classes/Rider.class/graph_save.json",
        "player_start": [8.0, 1.5, 0.0],
    });
    write(
        &root.join("scene/a.level"),
        &level(objects, components, settings),
    );
    // Compiles the class.
    let out = tempfile::tempdir().expect("a folder");
    package_loose(root, out.path());
}

fn new_game() -> TickLoop {
    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    game.enable_project_scripting().expect("scripting starts");
    game.set_session_kind(SessionKind::Headless);
    game.set_blocking_level_loads(true);
    game
}

fn player(games: &[TickLoop], game: usize) -> PlayerId {
    local_player(&games[game].scene_store.read_traced().world)
}

/// The id of the character of `of`, as the server says: only its own player is
/// told whose it is.
fn character(server: &TickLoop, of: PlayerId) -> Option<String> {
    let store = server.scene_store.read_traced();
    let car = store.world.entity_for(CAR);
    let mut placed = store.world.query::<&Transform>();
    let (it, _) =
        placed.find(|(it, _)| Some(*it) != car && owner_of(&store.world, *it) == Some(of))?;
    store.world.stable_id_of(it).map(str::to_owned)
}

/// Where the character `id` is, seen from the car of the same machine.
fn in_car(game: &TickLoop, id: &str) -> Option<DVec3> {
    let store = game.scene_store.read_traced();
    let it = store.world.entity_for(id)?;
    let car = world_transform_of(&store.world, store.world.entity_for(CAR)?)?;
    let place = world_transform_of(&store.world, it)?;
    let [x, y, z] = car.rotation.map(f32::to_radians);
    let turn = Quat::from_euler(EulerRot::YXZ, y, x, z).as_dquat();
    Some(turn.inverse() * (DVec3::from(place.position) - DVec3::from(car.position)))
}

/// Whether the character `id` walks on `game`.
fn walk(game: &TickLoop, id: &str, walks: bool) {
    let mut store = game.scene_store.write_traced();
    let it = store.world.entity_for(id).expect("it is there");
    let parts = attachments::instances(&store.world, it);
    for part in parts.into_iter().collect::<Vec<_>>() {
        let walker = store.world.get::<CharacterControllerComponent>(part);
        if walker.is_some() {
            attachments::set_enabled(&mut store.world, part, walks);
        }
    }
}

/// Put the character `id` into the seat of the car it is under on `game`.
fn sit(game: &TickLoop, id: &str) {
    let store = game.scene_store.write_traced();
    let it = store.world.entity_for(id).expect("it is there");
    let mut place = store.world.get::<Transform>(it).unwrap().load();
    (place.position, place.rotation) = (SEAT.into(), [0.0; 3]);
    write_transforms(&store.world, &[(it, place)]);
}

struct Session {
    games: Vec<TickLoop>,
    due: Instant,
}

impl Session {
    fn tick(&mut self) {
        for game in &mut self.games {
            game.tick_once();
        }
        self.due += HEADLESS_STEP;
        match self.due.checked_duration_since(Instant::now()) {
            Some(wait) => std::thread::sleep(wait),
            None => self.due = Instant::now(),
        }
    }

    fn run(&mut self, ticks: usize) {
        (0..ticks).for_each(|_| self.tick());
    }

    #[track_caller]
    fn until(&mut self, what: &str, done: impl Fn(&[TickLoop]) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !done(&self.games) {
            if Instant::now() >= deadline {
                let cars: Vec<_> = self.games.iter().map(|game| at(game, CAR)).collect();
                panic!("timed out: {what}: the car is at {cars:?}");
            }
            self.tick();
        }
    }
}

/// A server with the car and two players, whose characters stand aside. Ann's
/// car it is.
fn everyone(project: &Path, trailer: bool) -> Session {
    write_project(project, trailer);
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.to_string_lossy().into_owned());
    engine_fs::virtual_fs::mount_project(project);
    pulsar_content::set_current(Some(ContentRoot::project(project)));

    let mut server = new_game();
    server.request_level("scene/a.level");
    server.process_level_requests().expect("the level loads");
    let address = server
        .serve(([127, 0, 0, 1], 0).into(), None, Some(4))
        .expect("listens")
        .to_string();
    let mut session = Session {
        games: vec![server],
        due: Instant::now(),
    };
    for _ in 0..2 {
        let mut game = new_game();
        game.connect_over(&address, None, LINK).expect("connects");
        session.games.push(game);
    }
    let cars: &[&str] = if trailer { &[CAR, TRAILER] } else { &[CAR] };
    session.until("everyone has the cars and the characters", |games| {
        let there = |id: Option<String>| {
            id.is_some_and(|id| games.iter().all(|game| in_car(game, &id).is_some()))
        };
        games
            .iter()
            .all(|game| cars.iter().all(|car| drives(game, car)))
            && there(character(&games[SERVER], player(games, ANN)))
            && there(character(&games[SERVER], player(games, BOB)))
    });
    let ann = player(&session.games, ANN);
    {
        let mut store = session.games[SERVER].scene_store.write_traced();
        let car = store.world.entity_for(CAR).expect("it is there");
        set_owner(&mut store.world, car, Some(ann));
    }
    session.until("she has it", |games| {
        let store = games[ANN].scene_store.read_traced();
        let car = store.world.entity_for(CAR);
        car.and_then(|car| owner_of(&store.world, car)) == Some(ann)
    });
    session.run(60);
    session
}

/// Ann drives for `ticks`: at first ahead, then in bends.
fn drive(
    session: &mut Session,
    ticks: usize,
    throttle: f32,
    bend: f32,
    mut look_at: impl FnMut(&Session),
) {
    for tick in 0..ticks {
        let steer = match (tick / 90) % 3 {
            0 => 0.0,
            1 => bend,
            _ => -bend,
        };
        press(&session.games[ANN], CAR, |car| {
            (car.throttle, car.steer, car.brake) = (throttle, steer, 0.0);
        });
        session.tick();
        look_at(session);
    }
}

fn stop(session: &mut Session) {
    for _ in 0..30 {
        session.tick();
    }
    session.until("it stands for everyone", |games| {
        press(&games[ANN], CAR, |car| {
            (car.throttle, car.steer, car.brake) = (0.0, 0.0, 1.0);
        });
        games
            .iter()
            .all(|game| look(game, CAR, |car| car.speed < 0.05))
    });
    session.run(90);
}

#[test]
fn a_passenger_stays_in_their_seat_on_every_machine() {
    let _session = session();
    let project = tempfile::tempdir().expect("a folder");
    let mut session = everyone(project.path(), false);
    let bob = player(&session.games, BOB);
    let id = character(&session.games[SERVER], bob).expect("it is there");
    {
        let mut store = session.games[SERVER].scene_store.write_traced();
        let rider = store.world.entity_for(&id).expect("it is there");
        let car = store.world.entity_for(CAR).expect("it is there");
        store.world.reparent(rider, Some(car)).expect("it may");
        let mut place = store.world.get::<Transform>(rider).unwrap().load();
        (place.position, place.rotation) = (SEAT.into(), [0.0; 3]);
        write_transforms(&store.world, &[(rider, place)]);
    }
    // Before a step of the server's simulation, which would push them out of the
    // car while they still walk.
    walk(&session.games[SERVER], &id, false);
    // There is no seat feature: this is what a game does. The character does not
    // walk while it sits, on any machine, as which components are on is not
    // sent; and the player's own machine, which does not take the place of its
    // own character from the server, puts it there itself.
    session.until("everyone knows they are in the car", |games| {
        games.iter().all(|game| {
            let store = game.scene_store.read_traced();
            let rider = store.world.entity_for(&id);
            rider.and_then(|it| store.world.parent_of(it)) == store.world.entity_for(CAR)
        })
    });
    for game in &session.games[ANN..] {
        walk(game, &id, false);
    }
    sit(&session.games[BOB], &id);
    let seated = |games: &[TickLoop]| {
        games
            .iter()
            .all(|game| in_car(game, &id).is_some_and(|at| at.distance(SEAT) < 0.1))
    };
    let seats = |games: &[TickLoop]| games.iter().map(|g| in_car(g, &id)).collect::<Vec<_>>();
    session.run(120);
    assert!(seated(&session.games), "{:?}", seats(&session.games));

    let mut worst = [0.0_f64; 3];
    let begin = at(&session.games[SERVER], CAR);
    drive(&mut session, 360, 0.5, 0.3, |session| {
        for (worst, game) in worst.iter_mut().zip(&session.games) {
            let off = in_car(game, &id).expect("they are there").distance(SEAT);
            *worst = worst.max(off);
        }
    });
    let went = at(&session.games[SERVER], CAR).distance(begin);
    println!("passenger off the seat at most {worst:.3?} m, the car went {went:.1} m");
    assert!(went > 15.0, "it did not drive: {went}");
    assert!(
        worst.iter().all(|off| *off < 0.25),
        "{worst:?} m off the seat"
    );
    stop(&mut session);
    assert!(seated(&session.games));
    assert!(at(&session.games[BOB], CAR).distance(at(&session.games[SERVER], CAR)) < 0.05);
}

#[test]
fn who_stands_on_a_driving_car_stays_on_it_on_every_machine() {
    let _session = session();
    let project = tempfile::tempdir().expect("a folder");
    let mut session = everyone(project.path(), false);
    let bob = player(&session.games, BOB);
    let id = character(&session.games[SERVER], bob).expect("it is there");
    // Onto the roof, which is 1.25 m up.
    {
        let store = session.games[SERVER].scene_store.write_traced();
        let rider = store.world.entity_for(&id).expect("it is there");
        let mut place = store.world.get::<Transform>(rider).unwrap().load();
        place.position = [0.0, 2.4, 0.0];
        write_transforms(&store.world, &[(rider, place)]);
    }
    session.run(180);
    let stood: Vec<_> = session.games.iter().map(|game| in_car(game, &id)).collect();
    println!("stands at {stood:.3?}");
    // Over the roof, and not in the road.
    let on_roof = |at: DVec3| at.x.abs() < 0.85 && at.z.abs() < 1.9 && at.y > 1.25;
    assert!(stood.iter().all(|at| at.is_some_and(on_roof)), "{stood:?}");

    let mut worst = [0.0_f64; 3];
    let begin = at(&session.games[SERVER], CAR);
    let first = stood[SERVER].unwrap();
    // Gently: nothing holds them.
    drive(&mut session, 360, 0.3, 0.1, |session| {
        for (worst, game) in worst.iter_mut().zip(&session.games) {
            let off = in_car(game, &id).expect("they are there").distance(first);
            *worst = worst.max(off);
        }
    });
    let went = at(&session.games[SERVER], CAR).distance(begin);
    println!("moved on the roof at most {worst:.3?} m, the car went {went:.1} m");
    assert!(went > 5.0, "it did not drive: {went}");
    // On a player's machine the car and who stands on it are not of the same
    // moment: the driver's car is ahead of the server's, and a player's own
    // character on a moving thing is not predicted. Both put them up to the way
    // the car goes in the time to the server and back apart while it drives.
    assert!(
        worst[SERVER] < 0.2 && worst[ANN] < 1.5 && worst[BOB] < 1.5,
        "{worst:?} m"
    );
    stop(&mut session);
    let stood: Vec<_> = session.games.iter().map(|game| in_car(game, &id)).collect();
    println!("stands at {stood:.3?}");
    assert!(stood.iter().all(|at| at.is_some_and(on_roof)), "{stood:?}");
    let there = stood[SERVER].unwrap();
    assert!(
        stood.iter().all(|at| at.unwrap().distance(there) < 0.15),
        "the machines disagree: {stood:?}"
    );
}

#[test]
fn a_trailer_follows_its_car_on_every_machine() {
    let _session = session();
    let project = tempfile::tempdir().expect("a folder");
    let mut session = everyone(project.path(), true);
    session.run(60);
    let hitched = |game: &TickLoop| {
        let end = |name: &str, z: f32| {
            let store = game.scene_store.read_traced();
            let object = store.world.entity_for(name).unwrap();
            let place = world_transform_of(&store.world, object).unwrap();
            let [x, y, w] = place.rotation.map(f32::to_radians);
            let turn = Quat::from_euler(EulerRot::YXZ, y, x, w).as_dquat();
            DVec3::from(place.position) + turn * DVec3::new(0.0, 0.5, f64::from(z))
        };
        end(CAR, HITCH[0]).distance(end(TRAILER, -HITCH[1]))
    };
    let begin = at(&session.games[SERVER], TRAILER);
    let mut worst = [0.0_f64; 3];
    let mut late = 0.0_f64;
    drive(&mut session, 420, 0.5, 0.25, |session| {
        for (worst, game) in worst.iter_mut().zip(&session.games) {
            *worst = worst.max(hitched(game));
        }
        let there = at(&session.games[SERVER], TRAILER);
        let speed = f64::from(look(&session.games[SERVER], CAR, |car| car.speed));
        for game in &session.games[ANN..] {
            // 0.4 s behind at most, with what got lost.
            late = late.max(at(game, TRAILER).distance(there) - speed * 0.4);
        }
    });
    let went = at(&session.games[SERVER], TRAILER).distance(begin);
    println!(
        "hitch apart at most {worst:.3?} m, {late:.3} m further off than late, went {went:.1} m"
    );
    assert!(went > 15.0, "it did not drive: {went}");
    assert!(worst.iter().all(|apart| *apart < 0.5), "{worst:?} m apart");
    assert!(late < 0.5, "{late} m");
    stop(&mut session);
    for game in &session.games[ANN..] {
        for name in [CAR, TRAILER] {
            let apart = at(game, name).distance(at(&session.games[SERVER], name));
            assert!(
                apart < 0.05,
                "{name} is {apart} m from where the server has it"
            );
        }
    }
}
