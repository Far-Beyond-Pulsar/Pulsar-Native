//! One crate on a long way with real physics: it lies on a planet that flies on
//! a bend as fast as the Earth and turns, lies in the hold of a ship, falls
//! through a portal to a place 3,000 km away, lands on another planet and goes
//! along as that one sets off. Played again, it goes the same way.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine_backend::scene::frames::{
    convert, frame_key, frame_of, frame_time, place_of, pose_of, set_pose, FramePose, Place,
    LEVEL_FRAME,
};
use engine_backend::scene::hierarchy_transform::{to_matrix, world_transform_of, write_transforms};
use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::{SceneWorldExt as _, Transform};
use glam::{DQuat, DVec3};
use installed_plugins::voxel_plugin::voxel_component::{
    runtime::wait_for_voxel_worlds, VoxelTerrainComponent, VoxelTerrainLayersComponent,
};
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::{self, HeadlessHooks, HEADLESS_STEP};
use pulsar_game::tick::TickLoop;
use pulsar_scenedb::World;
use serde_json::{json, Map, Value};

use crate::common::blueprint_game::{component, level, object, package_loose, write};
use crate::common::session::session;

const RADIUS: f64 = 2000.0;
/// Metres a second, and how fast its way bends, radians a second.
const PLANET_FLIES: f64 = 29_780.0;
const PLANET_BENDS: f64 = 0.02;
const SHIP_FLIES: f64 = 2000.0;
const FIRST: [f64; 3] = [10_000.0, 0.0, 0.0];
const SHIP: [f64; 3] = [0.0, 50_000.0, 0.0];
const GATE: [f64; 3] = [0.0, 0.0, -50_000.0];
const SECOND: [f64; 3] = [0.0, 0.0, 3_000_000.0];
/// Half the crate, and the top of the ship's deck in the ship.
const CRATE: f64 = 0.2;
const DECK: f64 = -4.0;
/// How far it may stray where it lies, m.
const STEADY: f64 = 0.05;
/// How fast the second planet sets off, m/s².
const SETS_OFF: f64 = 2.0;

fn ticks(seconds: f64) -> u64 {
    (seconds / HEADLESS_STEP.as_secs_f64()) as u64
}

fn project(root: &std::path::Path) {
    let mut objects = Vec::new();
    let mut all = Map::new();
    let mut put = |id: &str, at: [f64; 3], turn: f64, parent: Value, parts: Vec<Value>| {
        let mut it = object(id, 0.0);
        it["transform"]["position"] = json!(at);
        it["transform"]["rotation"] = json!([turn, 0.0, 0.0]);
        it["parent"] = parent;
        it["props"] = json!({ "rigid_frame": id.ends_with("planet") });
        objects.push(it);
        all.insert(id.into(), json!(parts));
    };
    let mut ball = VoxelTerrainComponent::planet(RADIUS);
    ball.gravity = 9.81;
    let layers = VoxelTerrainLayersComponent::flat(0.0);
    let ground = vec![
        component("VoxelTerrainComponent", json!(ball)),
        component("VoxelTerrainLayersComponent", json!(layers)),
    ];
    put("first planet", FIRST, 0.0, Value::Null, ground.clone());
    put("second planet", SECOND, 0.0, Value::Null, ground);
    let body = json!({
        "mass": 50000.0, "gravity_scale": 0.0, "linear_damping": 0.0,
        "linear_velocity": [-SHIP_FLIES, 0.0, 0.0],
    });
    let hold = json!({ "half_extents": [12.0, 5.0, 5.0] });
    let ship = vec![
        component("RigidBodyComponent", body),
        component("PhysicsGridComponent", hold),
    ];
    put("ship", SHIP, 0.0, Value::Null, ship);
    let deck = json!({ "half_extents": [12.0, 0.5, 5.0] });
    let deck = vec![component("ColliderComponent", deck)];
    put("deck", [0.0, DECK - 0.5, 0.0], 0.0, json!("ship"), deck);
    // One goes in from above, and comes out over the second planet's pole.
    let portal = json!({ "enabled": true, "link_id": 7, "width": 3.0, "height": 3.0 });
    let portal = vec![component("PortalComponent", portal)];
    put("way in", GATE, 90.0, Value::Null, portal.clone());
    let over = [SECOND[0], SECOND[1] + RADIUS + 3.0, SECOND[2]];
    put("way out", over, -90.0, Value::Null, portal);
    let half = json!({ "half_extents": [CRATE, CRATE, CRATE] });
    let lies = DVec3::from(FIRST) + DVec3::Y * (RADIUS + CRATE);
    let thing = vec![
        component("RigidBodyComponent", json!({})),
        component("ColliderComponent", half),
    ];
    put("crate", lies.to_array(), 0.0, Value::Null, thing);

    let text = level(objects, Value::Object(all), json!({}));
    write(&root.join("scene/a.level"), &text);
    let settings = "[project]\nname = \"Journey\"\nengine_version = \"nightly\"\n";
    write(&root.join("Pulsar.toml"), settings);
    let project = r#"{ "startup_level": "scene/a.level", "levels": [] }"#;
    write(&root.join("Pulsar/project.json"), project);
}

/// Where the crate is in the coordinates of `planet`.
fn on(world: &World, planet: &str) -> DVec3 {
    let it = world.entity_for("crate").expect("the crate");
    let place = place_of(world, it).expect("somewhere");
    let there = convert(world, place, frame_key(planet), frame_time(world));
    there.expect("the planet").at
}

/// Where the crate is in the ship.
fn aboard(world: &World) -> DVec3 {
    let at = |id: &str| {
        let it = world.entity_for(id).expect("it is there");
        world_transform_of(world, it).expect("somewhere")
    };
    let ship = to_matrix(&at("ship")).inverse();
    ship.transform_point3(at("crate").position.into())
}

fn put(world: &World, at: DVec3) {
    let it = world.entity_for("crate").expect("the crate");
    let mut transform = world.get::<Transform>(it).expect("a place").load();
    transform.position = at.to_array();
    write_transforms(world, &[(it, transform)]);
}

fn put_on(world: &World, planet: &str, at: DVec3) {
    let frame = frame_key(planet);
    let there = convert(world, Place { frame, at }, LEVEL_FRAME, frame_time(world));
    put(world, there.expect("the planet").at);
}

fn fly(world: &mut World, planet: &str, change: impl Fn(FramePose) -> FramePose) -> DVec3 {
    let it = frame_of(world, frame_key(planet)).expect("a planet");
    let pose = change(pose_of(world, it).expect("somewhere"));
    set_pose(world, it, pose).expect("it flies");
    pose.position
}

#[derive(Default)]
struct Journey {
    leg: usize,
    ticks: u64,
    /// Where it lay when this leg began to count.
    lay: DVec3,
    /// How far it strayed on each leg.
    strayed: [f64; 4],
    /// Where it was in every tick, in the coordinates of what it was on.
    path: Vec<DVec3>,
}

impl Journey {
    fn next(&mut self) {
        self.leg += 1;
        self.ticks = 0;
    }

    /// It has a second to come to rest, and then lies still.
    fn lies(&mut self, at: DVec3) {
        self.path.push(at);
        if self.ticks <= ticks(1.0) {
            self.lay = at;
        }
        let strayed = &mut self.strayed[self.leg];
        *strayed = strayed.max(at.distance(self.lay));
    }

    fn tick(&mut self, world: &mut World) {
        self.ticks += 1;
        match self.leg {
            // On the first planet, which flies on a bend and turns.
            0 => {
                let step = PLANET_BENDS * HEADLESS_STEP.as_secs_f64() * self.ticks as f64;
                let way = DQuat::from_rotation_y(step) * DVec3::X * PLANET_FLIES;
                let now = fly(world, "first planet", |pose| FramePose {
                    velocity: way,
                    spin: DVec3::new(0.0, 0.05, 0.0),
                    ..pose
                });
                // Nothing goes along with a planet that is at full speed at once.
                if self.ticks == ticks(0.5) {
                    put_on(world, "first planet", DVec3::Y * (RADIUS + CRATE));
                    return;
                }
                if self.ticks > ticks(0.5) {
                    self.lies(on(world, "first planet"));
                }
                if self.ticks == ticks(4.0) {
                    let flown = now.distance(FIRST.into());
                    assert!(flown > 100_000.0, "it flew {flown} m");
                    let ship = world.entity_for("ship").expect("the ship");
                    let ship = world_transform_of(world, ship).expect("somewhere");
                    // Physics has it where it is a tick later than shown.
                    let ahead = DVec3::NEG_X * SHIP_FLIES * HEADLESS_STEP.as_secs_f64();
                    let at = DVec3::from(ship.position) + ahead + DVec3::Y * (DECK + CRATE);
                    put(world, at);
                    self.next();
                }
            }
            // In the ship.
            1 => {
                self.lies(aboard(world));
                if self.ticks == ticks(4.0) {
                    let over = self.lay.y - DECK - CRATE;
                    assert!(over.abs() < STEADY, "{over} m over the deck");
                    put(world, DVec3::from(GATE) + DVec3::Y * 2.0);
                    self.next();
                }
            }
            // Through the portal, and down.
            2 => {
                let at = on(world, "second planet");
                let arrived = at.length() < RADIUS + 10.0;
                let late = self.ticks > ticks(5.0);
                assert!(arrived || !late, "never went through: {at}");
                if arrived {
                    self.path.push(at);
                }
                if late {
                    let up = at.length() - RADIUS;
                    assert!((0.0..2.0 * CRATE + 0.1).contains(&up), "{up} m up");
                    self.next();
                }
            }
            // On the second planet, which sets off.
            3 => {
                let going = ticks(1.0) + 1..=ticks(3.0);
                if going.contains(&self.ticks) {
                    let more = DVec3::X * SETS_OFF * HEADLESS_STEP.as_secs_f64();
                    fly(world, "second planet", |pose| FramePose {
                        velocity: pose.velocity + more,
                        ..pose
                    });
                }
                self.lies(on(world, "second planet"));
                if self.ticks == ticks(5.0) {
                    self.next();
                }
            }
            _ => {}
        }
    }
}

fn travel(content: &ContentRoot) -> Journey {
    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    let journey = Arc::new(Mutex::new(Journey::default()));
    let going = Arc::clone(&journey);
    let hooks = HeadlessHooks {
        after_load: Some(Box::new(|game: &mut TickLoop| {
            let world = &mut game.scene_store.write_traced().world;
            let built = wait_for_voxel_worlds(world, Duration::from_secs(60));
            assert!(built, "the ground is not built");
        })),
        after_tick: Some(Box::new(move |game: &mut TickLoop, _| {
            installed_plugins::physics_plugin::wait_idle(game.session());
            let world = &mut game.scene_store.write_traced().world;
            going.lock().unwrap().tick(world);
        })),
    };
    let report = standalone::run_headless_with(&mut game, content, ticks(20.0), hooks);
    let problems = report.expect("the run completes").problems;
    assert!(problems.is_empty(), "{problems:?}");
    let mut journey = journey.lock().unwrap();
    assert_eq!(journey.leg, 4, "it arrived");
    std::mem::take(&mut *journey)
}

#[test]
fn a_long_journey_ends_where_it_did_before() {
    let _one = session();
    let (source, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    project(source.path());
    package_loose(source.path(), out.path());
    let content = ContentRoot::open(out.path().join("Content")).expect("it was packaged");
    content.install();

    let journeys = [travel(&content), travel(&content)];
    for journey in &journeys {
        println!("strayed {:?} m", journey.strayed);
        assert!(
            journey.strayed.iter().all(|it| *it < STEADY),
            "it strayed {:?} m",
            journey.strayed
        );
    }
    let [first, again] = journeys.map(|journey| journey.path);
    assert_eq!(first.len(), again.len());
    let apart = first.iter().zip(&again).map(|(a, b)| a.distance(*b));
    let apart = apart.fold(0.0, f64::max);
    println!("{apart} m apart");
    assert!(apart < STEADY, "played again it was {apart} m away");
}
