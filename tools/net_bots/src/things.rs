//! What is in a world on several servers, and how it moves.
//!
//! Where an object is depends on its number and the time alone, so whichever
//! server has it moves it on. An NPC (`--npcs`) decides itself, on the server
//! that has it.

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform, TransformValue};
use engine_fs::virtual_fs;
use pulsar_class::replication::{Copied, ReplicationComponent};
use pulsar_game::tick::TickLoop;
use pulsar_scenedb::Entity;
use pulsar_world_registry::instances::attach_value;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::scenario::{Crowd, Every, Random, Scenario, SPEED};
use crate::zones::LEVEL;
use crate::{npcs, Result};

/// How often a zone looks for what came from the others.
const LOOK_EVERY: Duration = Duration::from_millis(100);

/// Write the level that every zone begins with a part of, and what belongs to
/// it, into the project at `root`.
pub fn write_level(scenario: &Scenario, root: &Path) -> Result<()> {
    let navmesh = match scenario.npcs {
        true => npcs::ship(scenario.side(), root)?,
        false => String::new(),
    };
    let level = level(scenario, &navmesh).to_string();
    Ok(virtual_fs::write_file(&root.join(LEVEL), level.as_bytes())?)
}

fn level(scenario: &Scenario, navmesh: &str) -> Value {
    let mut objects = Vec::with_capacity(scenario.everything() + 1);
    let mut components = serde_json::Map::new();
    let mut add = |id: String, position: [f64; 3], has: Vec<npcs::Component>| {
        objects.push(json!({
            "id": id, "name": "Object", "object_type": "Empty", "parent": null,
            "visible": true, "locked": false, "props": {},
            "transform": { "position": position,
                           "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0] },
        }));
        let has = has
            .into_iter()
            .map(|(class, data)| json!({ "class_name": class, "enabled": true, "data": data }));
        components.insert(id, has.collect());
    };
    if scenario.npcs {
        // Each server has one: it is not replicated.
        let navmesh = npcs::navmesh(scenario.side(), navmesh);
        add("navmesh".into(), [0.0; 3], vec![navmesh]);
    }
    for number in 0..scenario.everything() {
        let moves = number < scenario.movers();
        let mut has = vec![("ReplicationComponent", json!({}))];
        let mut position = Route::of(number, scenario).at(now());
        match (scenario.npcs, moves) {
            (true, true) => has.push(npcs::of_team("Player")),
            (true, false) => {
                position = npcs::outside(position);
                has.extend(npcs::mind(number));
            }
            _ => {}
        }
        add(scenario.id(number, moves), position, has);
    }
    json!({ "version": "2.1", "objects": objects, "components": components })
}

/// The number of the level's object that `id` is, or came to replace.
fn first_of(id: &str) -> Option<usize> {
    let mut kinds = ["mover", "still", "npc"].iter();
    let number = kinds.find_map(|kind| id.strip_prefix(kind))?;
    number.split('.').next()?.parse().ok()
}

/// What is wrong with `ids`, all there are: each of the level's `objects` is
/// there, or one that replaced it, and only once. Whatever ends at whatever
/// moment, both are written together.
pub fn lost_or_doubled<'a>(objects: usize, ids: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut found: Vec<Vec<&str>> = vec![Vec::new(); objects];
    let mut wrong = Vec::new();
    for id in ids {
        match first_of(id).and_then(|first| found.get_mut(first)) {
            Some(found) => found.push(id),
            None => wrong.push(format!("{id} is nobody's")),
        }
    }
    for (first, found) in found.iter().enumerate() {
        if found.len() != 1 {
            wrong.push(format!("{first} is there {} times: {found:?}", found.len()));
        }
    }
    wrong
}

/// Seconds, the same for every process here.
pub fn now() -> f64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.unwrap_or_default().as_secs_f64()
}

/// Where an object walks: to and fro between the world's edges, and with
/// everyone else to where the crowd is at the time.
struct Route {
    start: [f64; 2],
    speed: [f64; 2],
    side: f64,
    crowd: Crowd,
}

impl Route {
    fn of(number: usize, scenario: &Scenario) -> Self {
        let mut random = Random::new(number as u64);
        // The first ones of numbers side by side are alike.
        for _ in 0..4 {
            random.next();
        }
        let side = scenario.side();
        let start = [random.next() * side, random.next() * side];
        let speed = [(); 2].map(|()| (random.next() * 2.0 - 1.0) * SPEED);
        let crowd = scenario.crowd();
        Self {
            start,
            speed,
            side,
            crowd,
        }
    }

    fn at(&self, time: f64) -> [f64; 3] {
        let [x, z] = [0, 1].map(|axis| {
            let way = (self.start[axis] + self.speed[axis] * time).rem_euclid(self.side * 2.0);
            if way > self.side {
                self.side * 2.0 - way
            } else {
                way
            }
        });
        self.crowd.moves([x, 0.0, z], time)
    }
}

pub struct Object {
    entity: Entity,
    /// `None`: it stands, or goes where it wants.
    route: Option<Route>,
}

/// The objects of one zone.
pub struct Things {
    scenario: Scenario,
    pub objects: HashMap<String, Object>,
    /// Those that came from other zones since it was set to 0.
    pub came: usize,
    looked: Instant,
    respawns: Every,
    made: usize,
    /// In the names of those it makes: no other ever has the same.
    mine: String,
}

impl Things {
    pub fn new(scenario: Scenario) -> Self {
        Self {
            objects: HashMap::new(),
            came: 0,
            looked: Instant::now(),
            respawns: Every::new(scenario.respawns),
            made: 0,
            mine: format!("{}-{:x}", std::process::id(), (now() * 1e6) as u64),
            scenario,
        }
    }

    /// Find what came and what went.
    pub fn look(&mut self, game: &TickLoop) {
        self.looked = Instant::now();
        let store = game.scene_store.read_traced();
        let world = &store.world;
        self.objects
            .retain(|_, object| world.is_alive(object.entity));
        for entity in world.children_of(None) {
            let Some(id) = world.stable_id_of(entity) else {
                continue;
            };
            if self.objects.contains_key(id) || world.get::<Copied>(entity).is_some() {
                continue;
            }
            if first_of(id).is_none() {
                continue;
            }
            let mover = id.strip_prefix("mover");
            let number = mover.and_then(|number| number.parse().ok());
            let route = number.map(|number| Route::of(number, &self.scenario));
            self.came += 1;
            self.objects.insert(id.to_owned(), Object { entity, route });
        }
    }

    /// Move the movers, and replace the objects whose turn it is.
    pub fn step(&mut self, game: &mut TickLoop, seconds: f64) -> Result<()> {
        if self.looked.elapsed() >= LOOK_EVERY {
            self.look(game);
        }
        let time = now();
        {
            let mut store = game.scene_store.write_traced();
            for object in self.objects.values() {
                let Some(route) = &object.route else { continue };
                if let Some(mut place) = store.world.get_mut::<Transform>(object.entity) {
                    place.get_mut().position = route.at(time);
                }
            }
        }
        let share = self.objects.len() as f64 / self.scenario.everything().max(1) as f64;
        for _ in 0..self.respawns.due(seconds * share) {
            // A map has no order: any of them, but for whom the NPCs look out.
            let npcs = self.scenario.npcs;
            let mut goes = self.objects.iter();
            let goes = goes.find(|(_, object)| !npcs || object.route.is_none());
            let Some(id) = goes.map(|(id, _)| id.clone()) else {
                break;
            };
            let Some(old) = self.objects.remove(&id) else {
                break;
            };
            self.replace(game, &id, &old)?;
        }
        Ok(())
    }

    fn replace(&mut self, game: &mut TickLoop, before: &str, old: &Object) -> Result<()> {
        let mut store = game.scene_store.write_traced();
        let world = &mut store.world;
        // It may be on its way to the next zone.
        if !world.is_alive(old.entity) {
            return Ok(());
        }
        let Some(position) = world
            .get::<Transform>(old.entity)
            .map(|it| it.load().position)
        else {
            return Ok(());
        };
        world.despawn_tree(old.entity);
        // It stands where the other was: a route of its own is far from here.
        self.made += 1;
        let first = first_of(before).ok_or("an object with another name")?;
        let kind = self.scenario.id(first, false);
        let id = format!("{kind}.{}-{}", self.mine, self.made);
        let object = SpawnObject::new("Object")
            .with_id(&id)
            .with_transform(TransformValue {
                position,
                ..TransformValue::default()
            });
        let entity = world.spawn_object(object).map_err(|e| e.to_string())?;
        attach_value(world, entity, ReplicationComponent::default()).map_err(|e| e.to_string())?;
        if self.scenario.npcs {
            npcs::attach(world, entity, npcs::mind(first))?;
        }
        let route = None;
        self.objects.insert(id, Object { entity, route });
        Ok(())
    }

    pub fn places(&self, game: &TickLoop) -> Vec<(String, [f64; 3])> {
        let store = game.scene_store.read_traced();
        let place = |(id, object): (&String, &Object)| {
            let place = store.world.get::<Transform>(object.entity)?;
            Some((id.clone(), place.load().position))
        };
        self.objects.iter().filter_map(place).collect()
    }
}
