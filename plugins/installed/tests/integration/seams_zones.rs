//! The edge between two servers' ground, cut across x, across z and across y
//! (one zone above the other): each server has copies of what stands just
//! across it, the player sees both sides, and what moves on one side collides
//! with what is on the other.

use std::time::{Duration, Instant};

use engine_backend::scene::hierarchy_transform::world_transform_of;
use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::SceneWorldExt as _;
use installed_plugins as _;
use physics_api::body::RigidBody;
use pulsar_class::replication::Copied;
use pulsar_game::net::Gateway;
use pulsar_game::standalone::HEADLESS_STEP;
use pulsar_game::tick::TickLoop;
use serde_json::{json, Value};

use crate::common::blueprint_game::{component, level, object, write};
use crate::common::shared_world::Shared;

/// The zone below the cut, the one above it, and the player.
const NEAR: usize = 0;
const FAR: usize = 1;
const PLAYER: usize = 2;

/// `along` the axis the world is cut across, `aside` in another one.
fn place(axis: usize, along: f64, aside: f64) -> [f64; 3] {
    let mut at = [0.0; 3];
    at[axis] = along;
    at[(axis + 2) % 3] = aside;
    at
}

/// A ball below the cut and a wall above it; and beside them a second ball and
/// a loose crate above the cut.
fn write_level(root: &std::path::Path, axis: usize) {
    let named = |name: &str, along: f64, aside: f64| {
        let mut it = object(name, 0.0);
        it["transform"]["position"] = json!(place(axis, along, aside));
        it
    };
    let ball = || {
        json!([
            component(
                "ColliderComponent",
                json!({ "shape": "Sphere", "radius": 0.5 })
            ),
            component(
                "RigidBodyComponent",
                json!({ "gravity_scale": 0.0, "can_sleep": false })
            ),
            component("ReplicationComponent", json!({})),
        ])
    };
    let cube = json!({ "half_extents": [0.5, 0.5, 0.5] });
    let components = json!({
        "camera": [component("CameraComponent", json!({}))],
        "ball": ball(),
        "wall": [
            component("ColliderComponent", cube.clone()),
            component("ReplicationComponent", json!({})),
        ],
        "striker": ball(),
        "crate": [
            component("ColliderComponent", cube),
            component("RigidBodyComponent", json!({ "gravity_scale": 0.0, "can_sleep": false })),
            component("ReplicationComponent", json!({})),
        ],
    });
    let objects: Vec<Value> = vec![
        named("camera", -6.0, 3.0),
        named("ball", -3.0, 0.0),
        named("wall", 2.0, 0.0),
        named("striker", -3.0, 6.0),
        named("crate", 2.0, 6.0),
    ];
    let text = level(objects, components, json!({}));
    write(&root.join("scene/a.level"), &text);
}

fn shared(axis: usize) -> Shared {
    let mut ground = json!({ "below": "west", "above": "east" });
    ground[["x", "y", "z"][axis]] = json!(0.0);
    let map = json!({
        "zones": { "west": "", "east": "" },
        "ground": ground,
        "border": 20.0,
    });
    Shared::open(map, "scene/a.level", |root| {
        write(&root.join("Pulsar.toml"), "[project]\nname = \"t\"\n");
        write_level(root, axis);
    })
}

/// Where `game` has `name`, and whether as a copy of another server's.
fn find(game: &TickLoop, name: &str) -> Option<([f64; 3], bool)> {
    let store = game.scene_store.read_traced();
    let object = store.world.entity_for(name)?;
    let at = world_transform_of(&store.world, object)?.position;
    Some((at, store.world.get::<Copied>(object).is_some()))
}

fn go(game: &TickLoop, name: &str, velocity: [f32; 3]) {
    let mut store = game.scene_store.write_traced();
    let world = &mut store.world;
    let object = world.entity_for(name).expect("it is there");
    let bodies = RigidBody::resolve().expect("physics is here");
    let body = bodies.on(world, object).expect("it has a body");
    bodies.linear_velocity.set(world, body, velocity);
}

struct Session {
    gateway: Gateway,
    games: Vec<TickLoop>,
    due: Instant,
}

impl Session {
    fn tick(&mut self) {
        assert!(self.gateway.step());
        for game in &mut self.games {
            game.tick_once();
        }
        self.due += HEADLESS_STEP;
        match self.due.checked_duration_since(Instant::now()) {
            Some(wait) => std::thread::sleep(wait),
            None => self.due = Instant::now(),
        }
    }

    fn until(&mut self, what: &str, done: impl Fn(&[TickLoop]) -> bool) {
        let end = Instant::now() + Duration::from_secs(30);
        while !done(&self.games) {
            if Instant::now() > end {
                let all = ["ball", "wall", "striker", "crate"].map(|name| {
                    let seen = self.games.iter().map(|game| find(game, name));
                    (name, seen.collect::<Vec<_>>())
                });
                panic!("never: {what}: {all:?}");
            }
            self.tick();
        }
    }
}

fn seen_and_solid_across(axis: usize) {
    let world = shared(axis);
    let gateway = world.gateway();
    let mut games = Vec::from(["west", "east"].map(|zone| world.server(zone)));
    games.push(world.player(&gateway));
    let mut session = Session {
        gateway,
        games,
        due: Instant::now(),
    };
    let sides = [
        ("ball", NEAR),
        ("striker", NEAR),
        ("wall", FAR),
        ("crate", FAR),
    ];
    session.until("each side is seen by the other and the player", |games| {
        sides.iter().all(|(name, zone)| {
            let other = if *zone == NEAR { FAR } else { NEAR };
            let there = find(&games[*zone], name).filter(|(_, copied)| !copied);
            let across = find(&games[other], name).filter(|(_, copied)| *copied);
            let seen = find(&games[PLAYER], name);
            there.is_some_and(|(at, _)| {
                across.is_some_and(|it| it.0 == at) && seen.is_some_and(|it| it.0 == at)
            })
        })
    });

    let mut velocity = [0.0; 3];
    velocity[axis] = 2.0;
    go(&session.games[NEAR], "ball", velocity);
    go(&session.games[NEAR], "striker", velocity);
    // Long enough to have gone 6 m.
    let mut furthest = f64::MIN;
    for _ in 0..180 {
        session.tick();
        let (at, _) = find(&session.games[NEAR], "ball")
            .filter(|(_, copied)| !copied)
            .expect("the ball stays with the zone below");
        furthest = furthest.max(at[axis]);
    }
    // The wall's face is at 1.5 and the ball's radius is 0.5.
    assert!(
        (0.8..1.1).contains(&furthest),
        "the ball got to {furthest} along axis {axis}"
    );
    let (ball, _) = find(&session.games[PLAYER], "ball").expect("seen");
    assert!(ball[axis] < 1.1, "the player sees it at {ball:?}");

    // The crate is the other server's, and is pushed there.
    session.until("the crate is pushed away", |games| {
        let moved = |game: &TickLoop| find(game, "crate").is_some_and(|it| it.0[axis] > 2.5);
        moved(&games[FAR]) && moved(&games[PLAYER])
    });
}

#[test]
fn a_seam_across_x_is_seen_and_solid() {
    seen_and_solid_across(0);
}

#[test]
fn a_seam_across_y_is_seen_and_solid() {
    seen_and_solid_across(1);
}

#[test]
fn a_seam_across_z_is_seen_and_solid() {
    seen_and_solid_across(2);
}
