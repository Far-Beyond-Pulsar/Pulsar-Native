//! Zones on a planet that flies and turns: what is on it goes from server to
//! server as if it stood still.

use std::collections::BTreeSet;
use std::sync::Mutex;

use engine_backend::scene::frames::{
    self, frame_key, frame_time, pose_at, pose_of, set_pose, FramePose, FrameTime, Place,
    LEVEL_FRAME,
};
use pulsar_class::replication::Copied;
use pulsar_gravity::{GravityRegistration, Well};

use super::gateway::{map_text, which, World, NORTH, SOUTH, WEST};
use super::zones::{change_level, land_project};
use super::*;
use crate::zones::ZoneMap;

const PLANET: &str = "planet of the zones";
/// Under the planet.
const HUT: &str = "hut";
/// Under nothing, and it goes with the planet as physics would have it.
const BIRD: &str = "npc0";
const RADIUS: f64 = 1000.0;

/// How the Earth flies, and turning far faster.
const SPEED: f64 = 29_780.0;
const SPIN: f64 = 0.01;

pulsar_plugins::inventory::submit! {
    GravityRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "test.planet_of_the_zones",
        wells: |world, wells| {
            let planet = world.entity_for(PLANET);
            let place = planet.and_then(|it| Some((it, frames::world_pose_of(world, it)?)));
            wells.extend(place.map(|(object, place)| Well {
                object,
                centre: place.pose.position,
                radius: RADIUS,
                pull: 9.8,
                reach: 3.0 * RADIUS,
            }));
        },
    }
}

/// The land with a planet far away, on which the hut stands.
fn planet_project(at: [f64; 3], hut: [f64; 3]) -> Project {
    let dir = land_project(1);
    change_level(&dir, |level| {
        let objects = level["objects"].as_array_mut().unwrap();
        let mut planet = objects[0].clone();
        planet["id"] = json!(PLANET);
        planet["transform"]["position"] = json!(at);
        planet["props"] = json!({ "rigid_frame": true });
        let mut stands = objects[0].clone();
        stands["id"] = json!(HUT);
        stands["parent"] = json!(PLANET);
        stands["transform"]["position"] = json!(hut);
        objects.extend([planet, stands]);
        let rule = json!({ "class_name": "ReplicationComponent", "enabled": true, "data": {} });
        level["components"][PLANET] = json!([rule]);
        let bird = level["components"][BIRD].as_array_mut().unwrap();
        bird.push(rule.clone());
        level["components"][HUT] = json!([vault(5, None), rule]);
    });
    dir
}

/// The usual map. The planet is moved by the west, and the others share it.
fn planet_map(planet: serde_json::Value) -> ZoneMap {
    let mut map: serde_json::Value = serde_json::from_str(&map_text()).unwrap();
    map["frames"] = json!({ PLANET: planet });
    ZoneMap::read(&map.to_string()).unwrap()
}

fn planet_world() -> World {
    let map = planet_map(json!({ "pose": "west",
        "ground": { "x": 0, "below": "north", "above": "south" } }));
    World::on(planet_project([1e9, 0.0, 0.0], [-20.0, RADIUS, 0.0]), map)
}

/// Where `id` is on the planet.
fn on_planet(game: &TickLoop, id: &str) -> Option<[f64; 3]> {
    let world = &game.scene_store.read().world;
    let from = frames::place_of(world, world.entity_for(id)?)?;
    let there = frames::convert(world, from, frame_key(PLANET), frame_time(world))?;
    Some(there.at.to_array())
}

fn is_at(game: &TickLoop, id: &str, at: [f64; 3]) -> bool {
    let place = on_planet(game, id);
    place.is_some_and(|place| (0..3).all(|axis| (place[axis] - at[axis]).abs() < 0.001))
}

/// Everything that is loose on the planet goes where the planet goes, as physics
/// has it in a game.
#[derive(Clone, Default)]
struct Riders {
    ids: Arc<Mutex<BTreeSet<String>>>,
    /// Where each server had the planet in its last tick.
    last: Arc<Mutex<[Option<FramePose>; 3]>>,
}

fn planet_now(scene: &pulsar_scenedb::World) -> Option<FramePose> {
    let pose = pose_of(scene, scene.entity_for(PLANET)?)?;
    Some(pose_at(&pose, frame_time(scene)))
}

impl Riders {
    fn in_world(world: &mut World) -> Self {
        let riders = Self::default();
        (0..3).for_each(|zone| riders.ride(world, zone));
        let last = Arc::clone(&riders.last);
        world.ticked = Some(Box::new(move |zone, game| {
            last.lock().unwrap()[zone] = planet_now(&game.scene_store.read().world);
        }));
        riders
    }

    fn ride(&self, world: &mut World, zone: usize) {
        let riders = self.clone();
        let game = world.zones[zone].as_mut().unwrap();
        riders.last.lock().unwrap()[zone] = planet_now(&game.scene_store.read().world);
        game.schedule.add_system("riders", move |scene, _| {
            let last = riders.last.lock().unwrap()[zone];
            let (Some(last), Some(now)) = (last, planet_now(scene)) else {
                return;
            };
            let turned = now.rotation * last.rotation.inverse();
            for id in riders.ids.lock().unwrap().iter() {
                let rider = scene.entity_for(id);
                let rider = rider.filter(|it| scene.get::<Copied>(*it).is_none());
                let Some(place) = rider.and_then(|it| frames::place_of(scene, it)) else {
                    continue;
                };
                let at = now.position + turned * (place.at - last.position);
                move_to(scene, id, at.to_array());
            }
        });
    }

    /// Whoever has `id` puts it `at` on the planet, and it goes with that.
    fn put(&self, world: &World, id: &str, at: [f64; 3]) {
        self.ids.lock().unwrap().insert(id.to_owned());
        let zone = world.has(id)[0];
        let scene = &world.zone(zone).scene_store.read().world;
        let from = Place {
            frame: frame_key(PLANET),
            at: at.into(),
        };
        let there = frames::convert(scene, from, LEVEL_FRAME, frame_time(scene)).unwrap();
        move_to(scene, id, there.at.to_array());
    }

    /// Put `id` there, until only `zone` has it. It must be at that place on the
    /// planet from the first tick on.
    #[track_caller]
    fn send(&self, world: &mut World, id: &str, at: [f64; 3], zone: usize) {
        self.put(world, id, at);
        world.until("it goes there", |world| world.has(id) == [zone]);
        let place = on_planet(world.zone(zone), id);
        assert!(is_at(world.zone(zone), id, at), "{id} is at {place:?}");
    }
}

fn time_of(world: &World, zone: usize) -> i64 {
    frame_time(&world.zone(zone).scene_store.read().world).0
}

/// Where the planet is by what `zone` knows, at a time that is the same for all.
fn planet_of(world: &World, zone: usize) -> FramePose {
    let scene = &world.zone(zone).scene_store.read().world;
    let pose = pose_of(scene, scene.entity_for(PLANET).unwrap()).unwrap();
    pose_at(&pose, FrameTime(5_000_000_000))
}

/// All servers have the planet at one place at one time, and it goes as fast as
/// `speed`.
fn agree(world: &World, speed: f64) -> bool {
    let first = planet_of(world, WEST);
    let same = [NORTH, SOUTH].iter().all(|zone| {
        let other = planet_of(world, *zone);
        other.position.distance(first.position) < 0.01
            && other.rotation.angle_between(first.rotation) < 1e-6
            && other.velocity == first.velocity
    });
    let times = [NORTH, SOUTH, WEST].map(|zone| time_of(world, zone));
    let apart = times.iter().max().unwrap() - times.iter().min().unwrap();
    // One tick is 16 ms, and they do not run at the same moment.
    same && first.velocity.x == speed && apart < 25_000_000
}

fn fly(world: &World, zone: usize, speed: f64) {
    let scene = &mut world.zone(zone).scene_store.write().world;
    let planet = entity(scene, PLANET);
    let pose = pose_of(scene, planet).unwrap();
    let pose = FramePose {
        velocity: [speed, 0.0, 0.0].into(),
        spin: [0.0, SPIN, 0.0].into(),
        ..pose
    };
    set_pose(scene, planet, pose).unwrap();
}

#[test]
fn a_planet_in_flight_is_divided_among_servers() {
    let mut world = planet_world();
    let riders = Riders::in_world(&mut world);
    fly(&world, WEST, SPEED);
    world.until("all know how it flies", |world| agree(world, SPEED));
    assert_eq!(world.has(PLANET), [NORTH, SOUTH, WEST]);

    // What is under it, with a copy across the cut.
    assert_eq!(world.has(HUT), [NORTH]);
    let copied = |world: &World, zone: usize, at: [f64; 3]| {
        let game = world.zone(zone);
        let Some(hut) = which(game, HUT) else {
            return false;
        };
        let scene = &game.scene_store.read().world;
        let is_copy = scene.get::<Copied>(hut).is_some();
        is_copy && scene.parent_of(hut) == scene.entity_for(PLANET) && is_at(game, HUT, at)
    };
    world.until("the south sees the hut", |world| {
        copied(world, SOUTH, [-20.0, RADIUS, 0.0])
    });
    assert!(which(world.zone(WEST), HUT).is_none());
    world.put(NORTH, HUT, [20.0, RADIUS, 1.5]);
    world.until("it goes there", |world| {
        world.has(HUT) == [SOUTH] && copied(world, NORTH, [20.0, RADIUS, 1.5])
    });
    assert_eq!(super::gateway::x(world.zone(SOUTH), HUT), Some(20.0));

    // What only flies above it.
    let [west_of, east_of] = [-20.0, 20.0].map(|x| [x, RADIUS + 50.0, 3.0]);
    let first_put = world.has(BIRD);
    assert_eq!(first_put, [NORTH]);
    riders.send(&mut world, BIRD, east_of, SOUTH);
    world.until("the north sees the bird", |world| {
        let game = world.zone(NORTH);
        which(game, BIRD).is_some() && is_at(game, BIRD, east_of)
    });
    riders.send(&mut world, BIRD, west_of, NORTH);

    // A player, and off it again.
    let ann = world.join();
    riders.send(&mut world, &ann, west_of, NORTH);
    riders.send(&mut world, &ann, east_of, SOUTH);
    riders.ids.lock().unwrap().remove(&ann);
    world.put(SOUTH, &ann, [-30.0, 0.0, 0.0]);
    world.until("she is back on the level", |world| {
        world.has(&ann) == [WEST]
    });
}

/// Whichever server ends, the planet flies on as it did, and what is on it stays
/// where it is on it.
#[test]
fn a_planet_flies_on_when_a_server_begins_again() {
    let at = [-20.0, RADIUS + 50.0, 3.0];
    let mut world = planet_world();
    let riders = Riders::in_world(&mut world);
    fly(&world, WEST, SPEED);
    world.until("all know how it flies", |world| agree(world, SPEED));
    riders.send(&mut world, BIRD, at, NORTH);
    for (round, zone) in [WEST, NORTH, SOUTH, WEST].into_iter().enumerate() {
        // The store may not have this yet, the others do.
        let speed = SPEED + 100.0 * (round + 1) as f64;
        fly(&world, WEST, speed);
        world.until("all know how it flies", |world| agree(world, speed));
        let before = time_of(&world, zone);
        world.zones[zone] = None;
        (0..80).for_each(|_| world.tick());
        world.start(zone);
        riders.ride(&mut world, zone);
        // The servers take what is on it along when they set their clocks.
        world.until("all agree again", |world| agree(world, speed));
        assert!(time_of(&world, zone) > before);
        assert_eq!(world.has(BIRD), [NORTH], "after {zone}");
        let place = on_planet(world.zone(NORTH), BIRD).unwrap();
        let slipped = (0..3).map(|axis| (place[axis] - at[axis]).abs());
        assert!(
            slipped.fold(0.0, f64::max) < 0.01,
            "after {zone}: at {place:?}"
        );
    }
}

/// Zones that share a planet are told apart by where it is cut, once the level
/// says how large it is.
#[test]
fn a_shared_planet_is_cut_through_its_middle() {
    let map = planet_map(json!({ "share": ["north", "south"] }));
    let dir = planet_project([1e9, 0.0, 0.0], [0.0, RADIUS, 0.0]);
    let mut world = World::on(dir, map);
    let has = world.has(HUT);
    assert_eq!(has.len(), 1);
    for (from, to) in [(400.0, -400.0), (-400.0, 400.0)] {
        // On some axis they are on two sides.
        let zone = world.has(HUT)[0];
        world.put(zone, HUT, [from; 3]);
        world.rest();
        let one = world.has(HUT);
        world.put(one[0], HUT, [to; 3]);
        world.rest();
        let other = world.has(HUT);
        assert_eq!((one.len(), other.len()), (1, 1));
        assert_ne!(one, other);
    }
}
