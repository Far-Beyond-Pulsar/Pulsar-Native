//! Cars in a multiplayer game over a bad network: the server simulates them,
//! the player whom one belongs to drives it, and everyone sees it go.

use std::path::Path;
use std::time::{Duration, Instant};

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::SceneWorldExt as _;
use glam::{DVec3, Vec3};
use installed_plugins as _;
use installed_plugins::vehicles_plugin::vehicles_component::VehicleComponent;
use physics_api::body::RigidBody;
use pulsar_class::replication::{local_player, owner_of, set_owner, PlayerId};
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::HEADLESS_STEP;
use pulsar_game::tick::TickLoop;
use pulsar_net::link_sim::LinkQuality;
use pulsar_scenedb::Entity;
use pulsar_script_vm::{Host, NativeRegistry, ScriptValue};
use pulsar_world_registry::pulsar_scene_model::hierarchy_transform::world_transform_of;
use pulsar_world_registry::pulsar_scene_model::{attachments, Transform};
use pulsar_world_registry::{get_component_property, SessionKind};
use serde_json::json;

use crate::common::blueprint_game::{component, level, object, write};
use crate::common::session::session;

const LINK: LinkQuality = LinkQuality {
    loss: 0.05,
    latency: Duration::from_millis(50),
    jitter: Duration::from_millis(10),
    bytes_per_s: 0,
    queue: Duration::ZERO,
};
const CARS: [&str; 2] = ["car", "van"];
/// Of the example hatchback, metres.
const RADIUS: f32 = 0.31;

/// Puts the example cars into the project.
pub(super) fn write_examples(root: &Path) {
    let examples =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../vendor/vehicles/examples_assets/examples");
    for folder in ["vehicles", "wheels", "engines"] {
        for file in std::fs::read_dir(examples.join(folder)).unwrap().flatten() {
            let text = std::fs::read_to_string(file.path()).unwrap();
            let to = root.join("examples").join(folder).join(file.file_name());
            write(&to, &text);
        }
    }
}

fn write_project(root: &Path) {
    write(&root.join("Pulsar.toml"), "[project]\nname = \"t\"\n");
    write_examples(root);
    let ground = json!({ "half_extents": [1000.0, 0.5, 1000.0] });
    let mut objects = vec![object("ground", -0.5), object("camera", 5.0)];
    let mut components = json!({
        "ground": [component("ColliderComponent", ground)],
        "camera": [component("CameraComponent", json!({}))],
    });
    for (index, name) in CARS.into_iter().enumerate() {
        let mut car = object(name, 0.0);
        car["transform"]["position"] = json!([index as f64 * 8.0, 0.0, 0.0]);
        objects.push(car);
        let asset = json!({ "vehicle_asset": "examples/vehicles/hatchback.vehicle" });
        components[name] = json!([
            component("VehicleComponent", asset),
            component("RigidBodyComponent", json!({})),
        ]);
    }
    let text = level(objects, components, json!({}));
    write(&root.join("scene/a.level"), &text);
}

fn new_game() -> TickLoop {
    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    game.enable_project_scripting().expect("scripting starts");
    game.set_session_kind(SessionKind::Headless);
    game.set_blocking_level_loads(true);
    game
}

/// The object `name` on a machine and its vehicle.
pub(super) fn find(game: &TickLoop, name: &str) -> Option<(Entity, Entity)> {
    let store = game.scene_store.read_traced();
    let object = store.world.entity_for(name)?;
    let parts = attachments::instances(&store.world, object);
    let mut parts = parts.into_iter();
    let vehicle = parts.find(|part| store.world.get::<VehicleComponent>(*part).is_some())?;
    Some((object, vehicle))
}

pub(super) fn look<R>(game: &TickLoop, name: &str, look: impl FnOnce(&VehicleComponent) -> R) -> R {
    let (_, vehicle) = find(game, name).expect("it is there");
    let store = game.scene_store.read_traced();
    look(store.world.get::<VehicleComponent>(vehicle).unwrap())
}

/// Press its pedals, as a script or the keyboard of that machine does.
pub(super) fn press(game: &TickLoop, name: &str, set: impl FnOnce(&mut VehicleComponent)) {
    let (_, vehicle) = find(game, name).expect("it is there");
    let mut store = game.scene_store.write_traced();
    set(&mut store.world.get_mut::<VehicleComponent>(vehicle).unwrap());
}

pub(super) fn drives(game: &TickLoop, name: &str) -> bool {
    find(game, name).is_some() && look(game, name, |vehicle| vehicle.kept.live.is_some())
}

pub(super) fn at(game: &TickLoop, name: &str) -> DVec3 {
    let (object, _) = find(game, name).expect("it is there");
    let store = game.scene_store.read_traced();
    world_transform_of(&store.world, object)
        .unwrap()
        .position
        .into()
}

fn give(game: &TickLoop, name: &str, owner: Option<PlayerId>) {
    let (object, _) = find(game, name).expect("it is there");
    set_owner(&mut game.scene_store.write_traced().world, object, owner);
}

fn is_owned(game: &TickLoop, name: &str) -> Option<PlayerId> {
    let (object, _) = find(game, name)?;
    owner_of(&game.scene_store.read_traced().world, object)
}

/// Whether its body goes where it is put, and not where physics moves it.
fn is_put(game: &TickLoop, name: &str) -> bool {
    let (object, _) = find(game, name).expect("it is there");
    let store = game.scene_store.read_traced();
    let class = "RigidBodyComponent";
    let kind = get_component_property(&store.world, object, class, 0, "body_type");
    // An enum's value is its place: `BodyType::Kinematic`.
    kind.unwrap() == 1
}

/// How fast its front left tread turns, m/s.
fn tread(game: &TickLoop, name: &str) -> f32 {
    look(game, name, |vehicle| {
        let live = vehicle.kept.live.as_ref().unwrap();
        live.look(|shown| shown.wheels[0].speed) * RADIUS
    })
}

/// The server, then the players.
struct Session {
    games: Vec<TickLoop>,
    due: Instant,
}

impl Session {
    /// One tick of every machine, in real time: the network is.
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

    fn until(&mut self, what: &str, done: impl Fn(&[TickLoop]) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !done(&self.games) {
            assert!(Instant::now() < deadline, "timed out: {what}\n{self:?}");
            self.tick();
        }
    }

    /// How far the players see `name` from where the server has it, at most.
    fn apart(&self, name: &str) -> f64 {
        let there = at(&self.games[0], name);
        let players = self.games[1..].iter();
        players
            .map(|game| at(game, name).distance(there))
            .fold(0.0, f64::max)
    }

    fn player(&self, game: usize) -> PlayerId {
        local_player(&self.games[game].scene_store.read_traced().world)
    }
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (index, game) in self.games.iter().enumerate() {
            for name in CARS.into_iter().filter(|name| find(game, name).is_some()) {
                let (owner, is_put) = (is_owned(game, name), is_put(game, name));
                look(game, name, |car| {
                    let live = car.kept.live.is_some();
                    let (speed, gear, pedals) = (car.forward_speed, car.gear, car.pedals);
                    let (rpm, grounded) = (car.rpm, car.grounded_wheels);
                    writeln!(
                        f,
                        "{index} {name}: put {is_put}, live {live}, {speed} m/s, gear {gear}, {rpm} rpm, \
                         {grounded} wheels down, {pedals:?}, \
                         throttle {}, owner {owner:?}, at {}",
                        car.throttle,
                        at(game, name)
                    )
                })?;
            }
        }
        Ok(())
    }
}

/// A server with the cars in it and two players, over `link`.
fn everyone(project: &Path, link: LinkQuality) -> Session {
    write_project(project);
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
        game.connect_over(&address, None, link).expect("connects");
        session.games.push(game);
    }
    session.until("everyone has the cars", |games| {
        games
            .iter()
            .all(|game| CARS.iter().all(|car| drives(game, car)))
            && games[1..]
                .iter()
                .all(|game| CARS.iter().all(|car| is_put(game, car)))
    });
    assert!(!is_put(&session.games[0], "car"));
    session
}

#[test]
fn its_player_drives_a_car_and_everyone_sees_it() {
    let _session = session();
    let project = tempfile::tempdir().expect("a folder");
    let mut session = everyone(project.path(), LINK);

    // Nobody's: a script of the server drives it, and no player does.
    press(&session.games[1], "car", |car| car.throttle = 1.0);
    session.run(60);
    assert!(look(&session.games[0], "car", |car| car.speed) < 0.1);
    press(&session.games[0], "car", |car| car.throttle = 1.0);
    session.until("it goes for everyone", |games| {
        games
            .iter()
            .all(|game| look(game, "car", |car| car.forward_speed > 4.0))
    });
    press(&session.games[0], "car", |car| {
        (car.throttle, car.brake) = (0.0, 1.0);
    });
    session.until("it stands", |games| {
        look(&games[0], "car", |car| car.speed < 0.05)
    });

    // Player 1's: their pedals count, and nobody else's.
    let ann = session.player(1);
    give(&session.games[0], "car", Some(ann));
    session.until("they know that it is theirs", |games| {
        is_owned(&games[1], "car") == Some(ann)
    });
    session.run(5);
    press(&session.games[1], "car", |car| car.throttle = 1.0);
    press(&session.games[2], "car", |car| car.brake = 1.0);
    let mut most = 0.0_f64;
    for _ in 0..240 {
        session.tick();
        let speed = look(&session.games[0], "car", |car| car.speed);
        // 0.3 s behind at most, with what got lost.
        most = most.max(session.apart("car") - f64::from(speed) * 0.3);
    }
    assert!(
        most < 0.3,
        "{most} m further off than it is late: {session:?}"
    );
    let speed = look(&session.games[0], "car", |car| car.forward_speed);
    assert!(speed > 8.0, "{session:?}");
    for game in &session.games[1..] {
        let (shown, gear, grounded) = look(game, "car", |car| {
            (car.forward_speed, car.gear, car.grounded_wheels)
        });
        assert!((shown - speed).abs() < 0.25 * speed, "{session:?}");
        assert!(gear >= 1 && grounded == 4, "{session:?}");
        let tread = tread(game, "car");
        assert!((tread - shown).abs() < 0.25 * speed, "{tread}: {session:?}");
        assert!(look(game, "car", |car| car.rpm) > 1000.0, "{session:?}");
    }
    assert!(!is_put(&session.games[1], "car"), "it does not wait");
    assert!(is_put(&session.games[2], "car"));
    // What the third one sees the driver do.
    assert_eq!(look(&session.games[2], "car", |car| car.throttle), 1.0);
    assert!(at(&session.games[0], "van").distance(DVec3::X * 8.0) < 0.1);

    // Round a bend, and to a stop.
    press(&session.games[1], "car", |car| {
        (car.throttle, car.steer) = (0.2, 0.5);
    });
    session.run(60);
    let ahead = at(&session.games[0], "car").x;
    assert!(ahead > 0.3, "it turns right: {ahead}");
    assert_eq!(look(&session.games[2], "car", |car| car.steer), 0.5);
    press(&session.games[1], "car", |car| {
        (car.throttle, car.steer, car.brake) = (0.0, 0.0, 1.0);
    });
    session.until("it stands for everyone", |games| {
        games
            .iter()
            .all(|game| look(game, "car", |car| car.speed < 0.02))
    });
    session.run(30);
    assert!(session.apart("car") < 0.02, "{session:?}");

    // On its roof, its player asks for help.
    {
        let (object, _) = find(&session.games[0], "car").unwrap();
        let mut store = session.games[0].scene_store.write_traced();
        let mut turned = store.world.get::<Transform>(object).unwrap().load();
        turned.position[1] = 2.0;
        turned.rotation = [0.0, 0.0, 180.0];
        store.world.insert(object, Transform::new(turned));
    }
    session.run(120);
    let grounded = |games: &[TickLoop]| look(&games[0], "car", |car| car.grounded_wheels);
    assert_eq!(grounded(&session.games), 0, "{session:?}");
    for game in [2, 1] {
        let (object, _) = find(&session.games[game], "car").unwrap();
        let natives = NativeRegistry::with_engine_natives();
        let native = |name: &str| natives.get(&format!("VehicleComponent::{name}")).unwrap();
        let mut store = session.games[game].scene_store.write_traced();
        let mut host = Host::new(&mut store.world, Entity::DANGLING);
        let vehicle = native("of").call(&mut host, &mut [object.into_value()]);
        let args = &mut [vehicle.unwrap()];
        native("reset_upright").call(&mut host, args).unwrap();
        drop(store);
        session.run(90);
        let wheels = if game == 1 { 4 } else { 0 };
        assert_eq!(
            grounded(&session.games),
            wheels,
            "player {game}: {session:?}"
        );
    }

    // They leave with the pedal down: it comes to a stand.
    press(&session.games[1], "car", |car| {
        (car.throttle, car.brake) = (1.0, 0.0);
    });
    session.until("it goes again", |games| {
        look(&games[0], "car", |car| car.speed > 4.0)
    });
    drop(session.games.remove(1));
    session.until("it stands without them", |games| {
        games
            .iter()
            .all(|game| look(game, "car", |car| car.speed < 0.05))
    });
}

/// How fast the body of `name` goes, metres a second.
fn velocity(game: &TickLoop, name: &str) -> DVec3 {
    let (object, _) = find(game, name).expect("it is there");
    let store = game.scene_store.read_traced();
    let bodies = RigidBody::resolve().expect("physics is here");
    let body = bodies.on(&store.world, object).expect("it has a body");
    let velocity = bodies.linear_velocity.get(&store.world, body).copied();
    Vec3::from(velocity.unwrap()).as_dvec3()
}

/// The most a car's way changes from one tick to the next, metres: what a
/// player sees as a jerk.
fn jerk(way: &[DVec3]) -> f64 {
    let steps: Vec<DVec3> = way.windows(2).map(|two| two[1] - two[0]).collect();
    let changes = steps.windows(2).map(|two| two[0].distance(two[1]));
    changes.fold(0.0, f64::max)
}

/// The furthest `way` gets from `other`, metres, whenever each was there.
fn aside(way: &[DVec3], other: &[DVec3]) -> f64 {
    let nearest = |at: &DVec3| {
        let parts = other.windows(2).map(|two| {
            let along = two[1] - two[0];
            let part = (*at - two[0]).dot(along) / along.length_squared().max(1.0e-12);
            at.distance(two[0] + along * part.clamp(0.0, 1.0))
        });
        parts.fold(f64::MAX, f64::min)
    };
    way.iter().map(nearest).fold(0.0, f64::max)
}

/// 100 ms each way, and one datagram in twenty is lost.
#[test]
fn a_driver_does_not_wait_for_the_server() {
    let _session = session();
    let project = tempfile::tempdir().expect("a folder");
    let link = LinkQuality {
        latency: Duration::from_millis(100),
        ..LINK
    };
    let mut session = everyone(project.path(), link);
    let ann = session.player(1);
    give(&session.games[0], "car", Some(ann));
    session.until("they have it", |games| {
        is_owned(&games[1], "car") == Some(ann) && !is_put(&games[1], "car")
    });
    session.run(60);

    // Ann steps on it, and so does a script of the server in the other car.
    press(&session.games[1], "car", |car| car.throttle = 1.0);
    press(&session.games[0], "van", |car| car.throttle = 1.0);
    let begin = at(&session.games[1], "car");
    let mut moved = [None; 4];
    for tick in 1..=120 {
        session.tick();
        let games = &session.games;
        let seen = [(1, "car"), (0, "van"), (0, "car"), (2, "car")];
        for (moved, (game, name)) in moved.iter_mut().zip(seen) {
            let far = velocity(&games[game], name).length() > 0.2
                || at(&games[game], name).distance(begin) > 0.05 && name == "car";
            *moved = moved.or(far.then_some(tick));
        }
    }
    let [own, script, server, other] = moved.map(|tick| tick.expect("it goes"));
    println!("moves after ticks: own {own}, without a network {script}, server {server}, other player {other}");
    assert!(own <= script + 2, "{own} ticks against {script}");
    assert!(server >= own + 6, "the network was not there: {server}");

    // Round bends, for 8 seconds.
    let mut ways = [Vec::new(), Vec::new()];
    for tick in 0..480 {
        let steer = if (tick / 60) % 2 == 0 { 0.35 } else { -0.35 };
        press(&session.games[1], "car", |car| {
            (car.throttle, car.steer) = (0.5, steer);
        });
        session.tick();
        for (way, game) in ways.iter_mut().zip(&session.games) {
            way.push(at(game, "car"));
        }
    }
    // The server is behind: it gets where the player was a little later.
    for _ in 0..60 {
        press(&session.games[1], "car", |car| {
            (car.throttle, car.steer) = (0.0, 0.0)
        });
        session.tick();
        ways[0].push(at(&session.games[0], "car"));
    }
    let [there, here] = &ways;
    let speed = velocity(&session.games[0], "car").length();
    let (aside, own_jerk, their_jerk) = (aside(here, there), jerk(here), jerk(there));
    println!(
        "round bends to {speed:.1} m/s: {aside:.3} m aside of the server's way, \
         changes by {own_jerk:.4} m a tick at most, on the server {their_jerk:.4} m"
    );
    assert!(speed > 8.0, "{session:?}");
    assert!(aside < 0.25, "{aside} m from where the server has it");
    assert!(
        own_jerk < their_jerk + 0.08,
        "{own_jerk} against {their_jerk}"
    );

    // Something hits it on the server, and nothing here knows of it.
    {
        let (object, _) = find(&session.games[0], "car").unwrap();
        let mut store = session.games[0].scene_store.write_traced();
        let world = &mut store.world;
        let bodies = RigidBody::resolve().unwrap();
        let body = bodies.on(world, object).unwrap();
        let mut velocity = *bodies.linear_velocity.get(world, body).unwrap();
        velocity[0] += 4.0;
        bodies.linear_velocity.set(world, body, velocity);
    }
    press(&session.games[1], "car", |car| car.brake = 1.0);
    session.until("it stands for everyone", |games| {
        let stands = |game| look(game, "car", |car| car.speed < 0.02);
        games.iter().all(stands)
    });
    session.run(60);
    println!("stands {:.4} m apart", session.apart("car"));
    assert!(session.apart("car") < 0.02, "{session:?}");

    // It is not hers any more: she sees it as everyone does.
    give(&session.games[0], "car", None);
    session.until("it is nobody's", |games| is_put(&games[1], "car"));
    press(&session.games[0], "car", |car| {
        (car.throttle, car.brake) = (1.0, 0.0);
    });
    session.until("she sees it go", |games| {
        look(&games[1], "car", |car| car.forward_speed > 4.0)
    });
}
