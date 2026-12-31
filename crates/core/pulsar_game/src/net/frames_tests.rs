//! Players on planets that fly and turn: a real server, and clients over the
//! real transport.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::{ObjectType, SceneWorldExt, SpawnObject};
use glam::DVec3;
use pulsar_content::ContentRoot;
use pulsar_gravity::{GravityRegistration, Well};
use pulsar_scene_model::frames::{
    convert_pose, frame_key, frame_time, pose_at, pose_of, set_pose, FramePose, FrameTime,
    LEVEL_FRAME,
};
use pulsar_scene_model::hierarchy_transform::{reparent_keeping_world, world_matrix_of};
use pulsar_scene_model::motion::Mirrored;
use pulsar_scene_model::Transform;
use pulsar_scenedb::{Entity, World};

use super::on::seen_from;
use super::tests::{game, run_until};
use super::Side;
use crate::tick::TickLoop;

const EARTH: &str = "earth of the net";
const MARS: &str = "mars of the net";
/// A frame in Mars, at rest in it until a test says otherwise.
const LIFT: &str = "lift of the net";
const PLANETS: [&str; 2] = [EARTH, MARS];
const RADIUS: f64 = 1000.0;
const LIFT_AT: DVec3 = DVec3::new(4.0, 2.0 * RADIUS, 1.0);
/// One astronomical unit apart.
const FAR: f64 = 7.5e10;

pulsar_plugins::inventory::submit! {
    GravityRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "test.planets_of_the_net",
        wells: |world, wells| {
            for planet in PLANETS {
                let object = world.entity_for(planet);
                let there = object.and_then(|it| Some((it, world_matrix_of(world, it)?)));
                wells.extend(there.map(|(object, there)| Well {
                    object,
                    centre: there.w_axis.truncate(),
                    radius: RADIUS,
                    pull: 9.8,
                    reach: 3.0 * RADIUS,
                }));
            }
        },
    }
}

/// On each planet stand a tree and the eye of whoever plays there. Neither is
/// replicated, but the tree is under the planet for all to see.
fn write_level(project: &std::path::Path) {
    let object = |id: &str, parent: Option<&str>, position: [f64; 3], is_frame: bool| {
        serde_json::json!({
            "id": id, "name": id, "object_type": "Empty", "parent": parent,
            "transform": { "position": position, "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0] },
            "visible": true, "locked": false,
            "props": { "rigid_frame": is_frame }, "component_instances": [],
        })
    };
    let mut objects = Vec::new();
    for (planet, x) in [(EARTH, FAR), (MARS, -FAR)] {
        objects.push(object(planet, None, [x, 0.0, 0.0], true));
        for (what, east) in [("tree", 5.0), ("eye", 0.0)] {
            let id = format!("{what} on {planet}");
            objects.push(object(&id, Some(planet), [east, RADIUS, 0.0], false));
        }
    }
    objects.push(object(LIFT, Some(MARS), LIFT_AT.to_array(), true));
    let level = serde_json::json!({
        "version": "2.3", "objects": objects, "components": {}, "metadata": {},
    });
    engine_fs::virtual_fs::write_file(&project.join("a.level"), level.to_string().as_bytes())
        .expect("a level file");
}

fn find(world: &World, id: &str) -> Entity {
    let found = world.entity_for(id);
    found.unwrap_or_else(|| panic!("no {id}"))
}

/// Where `id` is on `planet`, as the renderer would have it.
fn on(game: &TickLoop, id: &str, planet: &str) -> Option<DVec3> {
    let world = &game.scene_store.read_traced().world;
    let there = world_matrix_of(world, world.entity_for(id)?)?;
    let planet = world_matrix_of(world, world.entity_for(planet)?)?;
    Some(DVec3::from(seen_from(&planet, &there).position))
}

fn pose(game: &TickLoop, planet: &str) -> (FramePose, FrameTime) {
    let world = &game.scene_store.read_traced().world;
    let pose = pose_of(world, find(world, planet)).expect("a frame");
    (pose, frame_time(world))
}

/// Which planet each loose object is on, and where: a server without physics
/// has them go along by this.
type Riders = Arc<Mutex<BTreeMap<String, (&'static str, DVec3, DVec3)>>>;

struct Worlds {
    games: Vec<TickLoop>,
    riders: Riders,
    /// Which project was open before.
    content_before: Option<ContentRoot>,
    _project: tempfile::TempDir,
}

impl Drop for Worlds {
    fn drop(&mut self) {
        pulsar_content::set_current(self.content_before.take());
    }
}

fn put(world: &World, id: &str, at: DVec3, turn: glam::DQuat) {
    let (y, x, z) = turn.to_euler(glam::EulerRot::YXZ);
    let mut transform = world
        .get::<Transform>(find(world, id))
        .expect("it is")
        .load();
    transform.position = at.to_array();
    transform.rotation = [x, y, z].map(|angle| angle.to_degrees() as f32);
    let there = [(find(world, id), transform)];
    pulsar_scene_model::hierarchy_transform::write_transforms(world, &there);
}

impl Worlds {
    /// A server, and a player on each of `planets`.
    fn new(planets: &[&str]) -> Self {
        let project = tempfile::tempdir().expect("a folder");
        write_level(project.path());
        let content_before = pulsar_content::current();
        pulsar_content::set_current(Some(ContentRoot::project(project.path())));
        let mut server = game();
        server.request_level("a.level");
        server.tick_once();
        {
            let world = &mut server.scene_store.write_traced().world;
            for (planet, way) in [(EARTH, 1.0), (MARS, -1.0)] {
                let owner = find(world, planet);
                let had = pose_of(world, owner).expect("a frame");
                let goes = FramePose {
                    velocity: DVec3::new(0.0, 5_000.0, 29_780.0 * way),
                    spin: DVec3::new(0.02, 0.05 * way, 0.0),
                    ..had
                };
                set_pose(world, owner, goes).expect("a frame");
            }
        }
        let riders = Riders::default();
        let on_board = riders.clone();
        server.schedule.add_system("riders", move |world, time| {
            for (id, (planet, at, way)) in on_board.lock().unwrap().iter_mut() {
                *at += *way * time.delta.as_secs_f64();
                let stands = FramePose {
                    position: *at,
                    ..FramePose::still_at(frame_time(world))
                };
                let there = convert_pose(world, frame_key(planet), &stands, LEVEL_FRAME);
                let there = there.expect("a frame");
                put(world, id, there.position, there.rotation);
            }
        });
        let address = server
            .host(([127, 0, 0, 1], 0).into(), None)
            .expect("listens")
            .to_string();
        let mut games = vec![server];
        for _ in planets {
            let mut client = game();
            client.connect(&address, None).expect("connects");
            games.push(client);
        }
        let mut worlds = Self {
            games,
            riders,
            content_before,
            _project: project,
        };
        worlds.until("they load the level", |g| {
            g[1..]
                .iter()
                .all(|it| it.current_level() == Some("a.level"))
        });
        for (game, planet) in worlds.games[1..].iter().zip(planets) {
            let world = &mut game.scene_store.write_traced().world;
            let eye = find(world, &format!("eye on {planet}"));
            world.insert(eye, ObjectType::Camera);
        }
        worlds
    }

    fn until(&mut self, what: &str, done: impl Fn(&[TickLoop]) -> bool) {
        run_until(&mut self.games, what, done);
    }

    fn spawn(&mut self, id: &str, planet: &'static str, at: DVec3, way: DVec3) {
        let object = {
            let world = &mut self.games[0].scene_store.write_traced().world;
            let object = SpawnObject::new(id).with_id(id);
            world.spawn_object(object).expect("a new id")
        };
        self.riders
            .lock()
            .unwrap()
            .insert(id.into(), (planet, at, way));
        self.games[0].replicate(object);
    }

    /// Tick for so long, and look after each.
    fn watch(&mut self, ms: u64, mut look: impl FnMut(&[TickLoop])) {
        let end = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < end {
            for game in &mut self.games {
                game.tick_once();
            }
            look(&self.games);
            std::thread::sleep(Duration::from_millis(3));
        }
    }
}

/// The tick of the newest state of `id` that this player got.
fn heard_in(game: &TickLoop, id: &str) -> Option<u32> {
    match &game.net.as_ref()?.side {
        Side::Client(client) => client.heard_in(&game.scene_store.read_traced().world, id),
        _ => None,
    }
}

const ROCK: DVec3 = DVec3::new(3.25, RADIUS, -2.5);

#[test]
fn two_players_on_two_planets_see_what_is_there_where_it_is() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut worlds = Worlds::new(&PLANETS);
    let names = |planet: &str| [format!("rock on {planet}"), format!("runner on {planet}")];
    for planet in PLANETS {
        let [rock, runner] = names(planet);
        worlds.spawn(&rock, planet, ROCK, DVec3::ZERO);
        let begins = DVec3::new(-4.0, RADIUS, 0.0);
        worlds.spawn(&runner, planet, begins, DVec3::X * 2.0);
    }
    worlds.until("they see them", |g| {
        g[1..].iter().zip(PLANETS).all(|(game, planet)| {
            let world = &game.scene_store.read_traced().world;
            names(planet)
                .iter()
                .all(|it| world.entity_for(it).is_some())
        })
    });
    // Nobody is told of what is on the other planet.
    for (game, other) in worlds.games[1..].iter().zip([MARS, EARTH]) {
        assert_eq!(on(game, &names(other)[0], other), None);
    }
    worlds.watch(400, |_| {});
    // These games run as fast as they can.
    let (began, start) = (Instant::now(), pose(&worlds.games[1], EARTH).1);
    let mut last: [Option<(DVec3, FrameTime)>; 2] = [None; 2];
    let mut seen = 0;
    let mut uneven = 0;
    let mut speeds = Vec::new();
    worlds.watch(1000, |games| {
        let world = &games[1].scene_store.read_traced().world;
        let runner = find(world, &names(EARTH)[1]);
        let velocity = world.get::<Mirrored>(runner).expect("mirrored").velocity;
        speeds.push(glam::Vec3::from(velocity).length());
        for (player, planet) in PLANETS.iter().enumerate() {
            let game = &games[player + 1];
            let (shown, at) = pose(game, planet);
            let (truth, _) = pose(&games[0], planet);
            let truth = pose_at(&truth, at);
            let off = shown.position.distance(truth.position);
            assert!(off < 2e-3, "{planet} is {off} m off");
            assert!(shown.rotation.angle_between(truth.rotation) < 1e-7);
            let [rock, runner] = names(planet);
            let rock = on(game, &rock, planet).expect("it is there");
            assert!(rock.distance(ROCK) < 3e-3, "the rock is at {rock}");
            // It goes on evenly by the time that is shown.
            let runner_at = on(game, &runner, planet).expect("it is there");
            if let Some((was, then)) = last[player] {
                let step = (runner_at - was).length();
                let time = at.seconds_since(then);
                // A busy machine hears late of it, and shows less of a long tick.
                let most = 0.05 + time;
                let off = (step - 2.0 * time).abs();
                // Once it hears of it again, it catches up in one step.
                assert!(off < most + 0.5, "{step} m in {time} s");
                uneven += usize::from(off >= most);
            }
            last[player] = Some((runner_at, at));
            seen += 1;
        }
    });
    assert!(seen > 50, "{seen}");
    assert!(uneven * 20 <= seen, "{uneven} of {seen} steps are uneven");
    let passed = pose(&worlds.games[1], EARTH).1.seconds_since(start);
    let pace = (passed / began.elapsed().as_secs_f64()) as f32;
    // It is seen to go as fast as it runs, not as the planet flies. The pace is
    // that of the whole second, so the speed is too: at one moment, a busy
    // machine shows it catching up.
    speeds.sort_by(f32::total_cmp);
    let speed = speeds[speeds.len() / 2];
    assert!((speed / pace - 2.0).abs() < 0.7, "{speed} at {pace}");
}

#[test]
fn nothing_is_said_of_what_rests_on_a_planet_and_children_come_with_their_parents() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut worlds = Worlds::new(&[EARTH]);
    worlds.spawn("rock", EARTH, ROCK, DVec3::ZERO);
    let hat = {
        let world = &mut worlds.games[0].scene_store.write_traced().world;
        let object = SpawnObject::new("hat").with_id("hat");
        let hat = world.spawn_object(object).expect("a new id");
        let rock = find(world, "rock");
        world.reparent(hat, Some(rock)).expect("no cycle");
        let mut transform = world.get_mut::<Transform>(hat).expect("it is");
        transform.get_mut().position = [0.0, 1.5, 0.0];
        hat
    };
    worlds.games[0].replicate(hat);
    let parent = |game: &TickLoop| {
        let world = &game.scene_store.read_traced().world;
        let parent = world.parent_of(world.entity_for("hat")?)?;
        world.stable_id_of(parent).map(str::to_owned)
    };
    worlds.until("the hat is on the rock", |g| {
        parent(&g[1]).as_deref() == Some("rock")
    });
    worlds.watch(400, |_| {});
    let [rock, hat] = ["rock", "hat"].map(|it| heard_in(&worlds.games[1], it));
    assert!(rock.is_some() && hat.is_some());
    worlds.watch(700, |games| {
        let hat = on(&games[1], "hat", EARTH).expect("there");
        let off = hat.distance(ROCK + DVec3::Y * 1.5);
        assert!(off < 4e-3, "the hat is {off} m off");
    });
    let after = ["rock", "hat"].map(|it| heard_in(&worlds.games[1], it));
    assert_eq!([rock, hat], after, "nothing was said of them");

    // It is taken off, and the rock goes.
    {
        let world = &mut worlds.games[0].scene_store.write_traced().world;
        world.reparent(find(world, "hat"), None).expect("no cycle");
        let hat = (EARTH, ROCK + DVec3::X, DVec3::ZERO);
        worlds.riders.lock().unwrap().insert("hat".into(), hat);
        worlds.riders.lock().unwrap().remove("rock");
        world.despawn_tree(find(world, "rock"));
    }
    worlds.until("the hat is on the ground", |g| {
        let hat = on(&g[1], "hat", EARTH);
        let rock = on(&g[1], "rock", EARTH);
        rock.is_none() && hat.is_some_and(|it| it.distance(ROCK + DVec3::X) < 4e-3)
    });
    assert_eq!(parent(&worlds.games[1]), None);
}

/// A box with a lid goes from a lorry to a rock, from there onto the planet itself
/// and then to nothing, without moving. Players see it do so: each has it under
/// what it is under, with the lid where it belongs, and never anywhere else on
/// the way.
#[test]
fn what_gets_another_parent_in_play_stays_where_it_is_for_everyone() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut worlds = Worlds::new(&[EARTH]);
    let begins = DVec3::new(-3.0, RADIUS, -2.5);
    let speed = 1.5;
    worlds.spawn("rock", EARTH, ROCK, DVec3::ZERO);
    worlds.spawn("lorry", EARTH, begins, DVec3::X * speed);
    const ON_LORRY: DVec3 = DVec3::new(0.0, 2.0, 0.5);
    const ON_BOX: DVec3 = DVec3::new(0.0, 0.75, 0.0);
    for (id, above, at) in [("box", "lorry", ON_LORRY), ("lid", "box", ON_BOX)] {
        let object = {
            let world = &mut worlds.games[0].scene_store.write_traced().world;
            let above = find(world, above);
            let mut transform = Transform::default().load();
            transform.position = at.to_array();
            let object = SpawnObject::new(id).with_id(id);
            let object = object.with_parent(Some(above)).with_transform(transform);
            world.spawn_object(object).expect("a new id")
        };
        worlds.games[0].replicate(object);
    }
    let parent = |game: &TickLoop, id: &str| {
        let world = &game.scene_store.read_traced().world;
        let parent = world.parent_of(world.entity_for(id)?)?;
        world.stable_id_of(parent).map(str::to_owned)
    };
    worlds.until("the box is on the lorry", |g| {
        parent(&g[1], "box").as_deref() == Some("lorry")
            && parent(&g[1], "lid").as_deref() == Some("box")
    });
    worlds.watch(300, |_| {});

    for (step, above) in [Some("rock"), Some(EARTH), None].into_iter().enumerate() {
        let left = {
            let world = &mut worlds.games[0].scene_store.write_traced().world;
            let object = find(world, "box");
            let above = above.map(|id| find(world, id));
            reparent_keeping_world(world, object, above).expect("no cycle");
            object
        };
        let there = on(&worlds.games[0], "box", EARTH).expect("there");
        if above.is_none() {
            // Nothing carries it now but what has the loose objects go along.
            let rides = (EARTH, there, DVec3::ZERO);
            worlds.riders.lock().unwrap().insert("box".into(), rides);
        }
        let mut last: Option<(DVec3, FrameTime)> = None;
        let mut arrived = 0;
        worlds.watch(600, |games| {
            assert_eq!(find(&games[0].scene_store.read_traced().world, "box"), left);
            let shown = on(&games[1], "box", EARTH).expect("it never goes");
            let time = pose(&games[1], EARTH).1;
            if let Some((was, then)) = last {
                let most = speed * time.seconds_since(then) + 0.15;
                let went = shown.distance(was);
                assert!(went < most, "to {above:?}: it jumped {went} m");
            }
            last = Some((shown, time));
            let lid = on(&games[1], "lid", EARTH).expect("it never goes");
            let off = (lid - shown).distance(ON_BOX);
            assert!(off < 4e-3, "the lid is {off} m off the box");
            arrived += usize::from(parent(&games[1], "box").as_deref() == above);
        });
        assert!(
            arrived > 20,
            "step {step}: seen under {above:?} {arrived} times"
        );
        assert_eq!(parent(&worlds.games[1], "box").as_deref(), above);
        assert_eq!(parent(&worlds.games[1], "lid").as_deref(), Some("box"));
        let (shown, _) = last.expect("seen");
        let off = shown.distance(there);
        assert!(off < 0.01, "to {above:?}: it is {off} m off");
    }
}

/// Mars is a ship here, which passes over a planet, and a lift goes up in it. A
/// box with a lid has been in the lift for a while. It is taken out into the
/// ship, and from there down to the planet, each time without moving. Players
/// see it go with what it is in until that moment, and with the next from then
/// on, and the lid with it.
#[test]
fn what_is_carried_from_one_moving_frame_to_the_next_is_seen_where_it_is() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut worlds = Worlds::new(&[EARTH]);
    const IN_LIFT: DVec3 = DVec3::new(0.5, 1.0, -0.25);
    const ON_BOX: DVec3 = DVec3::new(0.0, 0.75, 0.0);
    {
        let world = &mut worlds.games[0].scene_store.write_traced().world;
        let earth = pose_of(world, find(world, EARTH)).expect("a frame");
        let ship = FramePose {
            position: earth.position + DVec3::new(-30.0, 10.0 - RADIUS, 20.0),
            velocity: earth.velocity + DVec3::new(12.0, 0.0, 3.0),
            spin: DVec3::new(0.0, 0.03, 0.0),
            ..earth
        };
        set_pose(world, find(world, MARS), ship).expect("a frame");
        let lift = find(world, LIFT);
        let goes_up = FramePose {
            velocity: DVec3::Y * 1.5,
            ..pose_of(world, lift).expect("a frame")
        };
        set_pose(world, lift, goes_up).expect("a frame");
    }
    for (id, above, at) in [("box", LIFT, IN_LIFT), ("lid", "box", ON_BOX)] {
        let object = {
            let world = &mut worlds.games[0].scene_store.write_traced().world;
            let above = find(world, above);
            let mut transform = Transform::default().load();
            transform.position = at.to_array();
            let object = SpawnObject::new(id).with_id(id);
            let object = object.with_parent(Some(above)).with_transform(transform);
            world.spawn_object(object).expect("a new id")
        };
        worlds.games[0].replicate(object);
    }
    worlds.until("the box is in the lift", |g| {
        on(&g[1], "lid", LIFT).is_some_and(|lid| lid.distance(IN_LIFT + ON_BOX) < 4e-3)
    });
    // It rests there for much longer than what is shown is behind.
    worlds.watch(1000, |_| {});

    let mut within = (LIFT, IN_LIFT);
    // The ground turns by below the ship at 60 m/s, and players are told where
    // things are 30 times a second: it is between the two for that long.
    for (next, most) in [(MARS, 0.25), (EARTH, 2.5)] {
        let moment = {
            let world = &mut worlds.games[0].scene_store.write_traced().world;
            let (object, above) = (find(world, "box"), find(world, next));
            reparent_keeping_world(world, object, Some(above)).expect("no cycle");
            frame_time(world)
        };
        let then = (next, on(&worlds.games[0], "box", next).expect("there"));
        let (mut before, mut after) = (0, 0);
        worlds.watch(700, |games| {
            let game = &games[1];
            let is_before = pose(game, EARTH).1 < moment;
            let (frame, there) = if is_before { within } else { then };
            *(if is_before { &mut before } else { &mut after }) += 1;
            let shown = on(game, "box", frame).expect("it never goes");
            let off = shown.distance(there);
            assert!(off < most, "to {next}, before: {is_before}: {off} m off");
            let world = &game.scene_store.read_traced().world;
            let lid =
                pulsar_scene_model::hierarchy_transform::local_matrix_of(world, find(world, "lid"));
            let lid = lid.expect("placed").w_axis.truncate();
            assert!(lid.distance(ON_BOX) < 4e-3, "the lid is at {lid}");
        });
        assert!(before > 3 && after > 10, "{before} {after}");
        let world = &worlds.games[1].scene_store.read_traced().world;
        assert_eq!(world.parent_of(find(world, "box")), Some(find(world, next)));
        let end = on(&worlds.games[1], "box", next).expect("there");
        assert!(end.distance(then.1) < 4e-3, "{next}: {end}");
        within = then;
    }
}

#[test]
fn who_leaves_a_planet_is_seen_on_their_way() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut worlds = Worlds::new(&[EARTH]);
    // It rises through the edge of what the planet pulls, at 1.02 of its reach.
    // The eye is far below, so the player is to look from up there.
    let edge = 3.0 * RADIUS * 1.02;
    for game in &worlds.games[1..] {
        let world = &mut game.scene_store.write_traced().world;
        let eye = find(world, &format!("eye on {EARTH}"));
        let mut transform = world.get_mut::<Transform>(eye).expect("it is");
        transform.get_mut().position = [0.0, edge, 0.0];
    }
    let begins = DVec3::Y * (3.0 * RADIUS - 5.0);
    let speed = 30.0;
    worlds.spawn("rocket", EARTH, begins, DVec3::Y * speed);
    worlds.until("it is seen", |g| on(&g[1], "rocket", EARTH).is_some());
    let mut last: Option<(f64, FrameTime)> = None;
    let mut most: f64 = 0.0;
    worlds.watch(300, |_| {});
    worlds.watch(2000, |games| {
        if last.is_some_and(|(height, _)| height > edge + 30.0) {
            // It will be out of sight.
            return;
        }
        let at = on(&games[1], "rocket", EARTH).expect("there");
        let (_, time) = pose(&games[1], EARTH);
        if let Some((was, then)) = last {
            let off = (at.y - was - speed * time.seconds_since(then)).abs();
            most = most.max(off);
        }
        assert!(at.x.hypot(at.z) < 0.1, "beside its way: {at}");
        last = Some((at.y, time));
    });
    let (height, _) = last.expect("seen");
    assert!(height > edge + 1.0, "it is out: {height}");
    // Seen from the level its way is a curve, and is shown straight from one
    // state to the next.
    assert!(most < 1.0, "it jumped {most} m");
}

/// A ship is where its engine puts it: it says where it is in every send.
#[test]
fn a_frame_that_is_steered_is_shown_going_smoothly() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut worlds = Worlds::new(&[EARTH]);
    let way = |time: FrameTime| {
        let t = time.0 as f64 / 1e9;
        DVec3::new(FAR + 50.0 * (0.8 * t).sin(), 0.0, 100.0 * t)
    };
    worlds.games[0]
        .schedule
        .add_system("engine", move |world, _| {
            put(world, EARTH, way(frame_time(world)), glam::DQuat::IDENTITY);
        });
    worlds.watch(600, |_| {});
    let mut most: f64 = 0.0;
    worlds.watch(1000, |games| {
        let (shown, at) = pose(&games[1], EARTH);
        most = most.max(shown.position.distance(way(at)));
    });
    assert!(most < 0.05, "{most} m off its way");
}

/// A ship (a frame that is steered) flies up to a player and away again. What
/// rides on it is told to them while it is near, and not before or after.
#[test]
fn what_a_moving_frame_carries_comes_and_goes_with_it() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut worlds = Worlds::new(&[EARTH]);
    // Both planets stand still; Mars is the ship, far from the player.
    {
        let world = &mut worlds.games[0].scene_store.write_traced().world;
        for planet in PLANETS {
            let owner = find(world, planet);
            let had = pose_of(world, owner).expect("a frame");
            let still = FramePose {
                velocity: DVec3::ZERO,
                spin: DVec3::ZERO,
                ..had
            };
            set_pose(world, owner, still).expect("a frame");
        }
    }
    let near = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let is_near = near.clone();
    let cargo = DVec3::new(10.0, RADIUS, 0.0);
    worlds.games[0]
        .schedule
        .add_system("ship", move |world, _| {
            let nearby = is_near.load(std::sync::atomic::Ordering::Relaxed);
            // Beside the player's planet, its cargo stands 20 m east of
            // their eye; the planets had flown a little before they stopped.
            let earth = world_matrix_of(world, find(world, EARTH)).expect("placed");
            let at = match nearby {
                true => earth.w_axis.truncate() + DVec3::X * 10.0,
                false => DVec3::new(-FAR, 0.0, 0.0),
            };
            put(world, MARS, at, glam::DQuat::IDENTITY);
        });
    worlds.spawn("cargo", MARS, cargo, DVec3::ZERO);
    let has_cargo = |games: &[TickLoop]| {
        let world = &games[1].scene_store.read_traced().world;
        world.entity_for("cargo").is_some()
    };
    worlds.watch(700, |games| assert!(!has_cargo(games), "it is far"));
    near.store(true, std::sync::atomic::Ordering::Relaxed);
    worlds.until("the ship brings it", has_cargo);
    near.store(false, std::sync::atomic::Ordering::Relaxed);
    worlds.until("the ship takes it away", |g| !has_cargo(g));
}
