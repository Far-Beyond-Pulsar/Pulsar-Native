//! A world on several servers: one process for each zone and one for the
//! gateway that the players join, as they run in earnest. Objects walk from
//! zone to zone all the time.
//!
//! Where an object is depends on its number and the time alone, so whichever
//! server has it moves it on. An NPC (`--npcs`) decides itself, on the server
//! that has it.

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform, TransformValue};
use engine_fs::virtual_fs;
use pulsar_class::replication::{Copied, ReplicationComponent};
use pulsar_core::TickMode;
use pulsar_game::net::{Gateway, InStep};
use pulsar_game::tick::TickLoop;
use pulsar_game::zones::{Zone, ZoneMap};
use pulsar_scenedb::Entity;
use pulsar_world_registry::instances::attach_value;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::mpsc::TryRecvError;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::children::{commands, say, Child};
use crate::scenario::{Every, Random, Scenario, SPEED};
use crate::server::{configure, open_project, stats, usage, wait, Measuring};
use crate::{npcs, server, Result};

const SECRET: &str = "only for this load test";
const LEVEL: &str = "world.level";
const MAP: &str = "zones.json";
/// How often a server writes what changed: the default of the project settings.
const KEEP_EVERY: Duration = Duration::from_secs(5);
/// How often a zone looks for what came from the others.
const LOOK_EVERY: Duration = Duration::from_millis(100);
/// How long what is on its way at the end gets to arrive.
const SETTLE: Duration = Duration::from_secs(3);
/// The numbers of the objects a zone makes begin this far from the next one's.
const NUMBERS: usize = 100_000_000;

#[derive(Debug, Serialize, Deserialize)]
pub enum Command {
    /// Measure for the scenario's time.
    Measure,
    /// Stop moving, destroying and replacing objects.
    Settle,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Said {
    Ready,
    Measured(Measured),
    Settled { objects: Vec<(String, [f64; 3])> },
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Measured {
    pub served: server::Measured,
    /// Objects it has, without the copies of its neighbours'.
    pub objects: usize,
    /// Objects that came from other zones meanwhile.
    pub came: usize,
}

/// The tool's side: the zones' processes and what they share on disk.
pub struct World {
    zones: Vec<Child>,
    description: String,
    folder: tempfile::TempDir,
    objects: usize,
}

impl World {
    pub fn start(scenario: &Scenario) -> Result<Self> {
        let folder = tempfile::tempdir()?;
        let file = |name: &str| folder.path().join(name);
        virtual_fs::write_file(&file(MAP), map(scenario)?.to_string().as_bytes())?;
        virtual_fs::write_file(&file(LEVEL), level(scenario).to_string().as_bytes())?;
        let description = serde_json::to_string(scenario)?;
        let path = folder
            .path()
            .to_str()
            .ok_or("an unusual temporary folder")?;
        let start = |zone: usize| Child::start(&["zone", &description, path, &zone.to_string()]);
        let mut zones = (0..scenario.zones).map(start).collect::<Result<Vec<_>>>()?;
        for zone in &mut zones {
            let Said::Ready = zone.hear()? else {
                return Err("a zone did not start".into());
            };
        }
        Ok(Self {
            zones,
            description,
            folder,
            objects: scenario.everything(),
        })
    }

    /// Start the gateway. It speaks as a server does.
    pub fn gateway(&self) -> Result<Child> {
        let path = self.folder.path().to_str().ok_or("an unusual folder")?;
        Child::start(&["gateway", &self.description, path])
    }

    pub fn tell(&mut self, command: &Command) -> Result<()> {
        self.zones
            .iter_mut()
            .try_for_each(|zone| zone.tell(command))
    }

    pub fn measured(&mut self) -> Result<Vec<Measured>> {
        let hear = |zone: &mut Child| match zone.hear()? {
            Said::Measured(measured) => Ok(measured),
            _ => Err("a zone sent no measurements".into()),
        };
        self.zones.iter_mut().map(hear).collect()
    }

    /// Where every object is at the end, and how many of them no zone has, or
    /// more than one.
    pub fn settle(&mut self) -> Result<(Vec<(String, [f64; 3])>, usize)> {
        self.tell(&Command::Settle)?;
        let mut everywhere = HashMap::new();
        let mut doubled = 0;
        for zone in &mut self.zones {
            let Said::Settled { objects } = zone.hear()? else {
                return Err("a zone did not say where its objects are".into());
            };
            for (id, at) in objects {
                doubled += usize::from(everywhere.insert(id, at).is_some());
            }
        }
        let lost = self.objects.abs_diff(everywhere.len());
        Ok((everywhere.into_iter().collect(), doubled + lost))
    }
}

/// The world cut in halves until there are as many parts as zones.
fn map(scenario: &Scenario) -> Result<Value> {
    fn cut(zones: std::ops::Range<usize>, low: [f64; 2], high: [f64; 2]) -> Value {
        let count = zones.len();
        if count == 1 {
            return json!(zones.start.to_string());
        }
        let half = zones.start + count / 2;
        let axis = usize::from(high[1] - low[1] > high[0] - low[0]);
        let share = (count / 2) as f64 / count as f64;
        let at = low[axis] + (high[axis] - low[axis]) * share;
        let (mut below, mut above) = (high, low);
        below[axis] = at;
        above[axis] = at;
        json!({
            (["x", "z"][axis]): at,
            "below": cut(zones.start..half, low, below),
            "above": cut(half..zones.end, above, high),
        })
    }
    // Nobody else takes them in the moment until they are used.
    let free = |_| std::net::TcpListener::bind("127.0.0.1:0");
    let held = (0..scenario.zones)
        .map(free)
        .collect::<std::io::Result<Vec<_>>>()?;
    let mut zones = serde_json::Map::new();
    for (number, held) in held.iter().enumerate() {
        zones.insert(number.to_string(), json!(held.local_addr()?.to_string()));
    }
    let side = scenario.side();
    let ground = cut(0..scenario.zones, [0.0; 2], [side; 2]);
    Ok(json!({ "zones": zones, "ground": ground }))
}

fn level(scenario: &Scenario) -> Value {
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
        let navmesh = npcs::navmesh(scenario.side());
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

/// Seconds, the same for every process here.
fn now() -> f64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.unwrap_or_default().as_secs_f64()
}

/// Where an object walks: to and fro between the world's edges.
struct Route {
    start: [f64; 2],
    speed: [f64; 2],
    side: f64,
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
        Self { start, speed, side }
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
        [x, 0.0, z]
    }
}

struct Object {
    entity: Entity,
    /// `None`: it stands, or goes where it wants.
    route: Option<Route>,
}

/// The game of one zone and what is in it.
struct Land {
    game: TickLoop,
    scenario: Scenario,
    objects: HashMap<String, Object>,
    /// Those that came from other zones since it was set to 0.
    came: usize,
    looked: Instant,
    respawns: Every,
    made: usize,
}

impl Land {
    fn new(scenario: Scenario, folder: &Path, number: usize) -> Result<Self> {
        open_project(folder);
        let map = Arc::new(read_map(folder)?);
        let me = zone(&map, number)?;
        let dt = Duration::from_secs_f64(1.0 / f64::from(scenario.rate));
        let mut game = TickLoop::new(TickMode::Fixed { dt }, 1);
        game.enable_scripting(folder);
        let store = folder.join(format!("store{number}"));
        game.keep_world(store.to_str().ok_or("an unusual folder")?, KEEP_EVERY)?;
        game.serve_zone(map, me, SECRET, None)?;
        if scenario.npcs {
            npcs::build(&mut game.scene_store.write_traced().world);
        }
        game.request_level(LEVEL);
        game.process_level_requests()?;
        if scenario.npcs {
            npcs::settle(&mut game)?;
        }
        let mut land = Self {
            game,
            objects: HashMap::new(),
            came: 0,
            looked: Instant::now(),
            respawns: Every::new(scenario.respawns / scenario.zones as f64),
            made: (number + 1) * NUMBERS,
            scenario,
        };
        land.look();
        land.came = 0;
        Ok(land)
    }

    /// Find what came and what went.
    fn look(&mut self) {
        self.looked = Instant::now();
        let store = self.game.scene_store.read_traced();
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
            let mover = id.strip_prefix("mover");
            if mover.is_none() && !id.starts_with("still") && !id.starts_with("npc") {
                continue;
            }
            let number = mover.and_then(|number| number.parse().ok());
            let route = number.map(|number| Route::of(number, &self.scenario));
            self.came += 1;
            self.objects.insert(id.to_owned(), Object { entity, route });
        }
    }

    /// Move the movers, and replace the objects whose turn it is.
    fn step(&mut self, seconds: f64) -> Result<()> {
        if self.looked.elapsed() >= LOOK_EVERY {
            self.look();
        }
        let time = now();
        {
            let mut store = self.game.scene_store.write_traced();
            for object in self.objects.values() {
                let Some(route) = &object.route else { continue };
                if let Some(mut place) = store.world.get_mut::<Transform>(object.entity) {
                    place.get_mut().position = route.at(time);
                }
            }
        }
        for _ in 0..self.respawns.due(seconds) {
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
            self.replace(&old)?;
        }
        Ok(())
    }

    fn replace(&mut self, old: &Object) -> Result<()> {
        let mut store = self.game.scene_store.write_traced();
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
        let number = self.made;
        self.made += 1;
        let id = self.scenario.id(number, false);
        let object = SpawnObject::new("Object")
            .with_id(&id)
            .with_transform(TransformValue {
                position,
                ..TransformValue::default()
            });
        let entity = world.spawn_object(object).map_err(|e| e.to_string())?;
        attach_value(world, entity, ReplicationComponent::default()).map_err(|e| e.to_string())?;
        if self.scenario.npcs {
            npcs::attach(world, entity, npcs::mind(number))?;
        }
        let route = None;
        self.objects.insert(id, Object { entity, route });
        Ok(())
    }

    fn places(&self) -> Vec<(String, [f64; 3])> {
        let store = self.game.scene_store.read_traced();
        let place = |(id, object): (&String, &Object)| {
            let place = store.world.get::<Transform>(object.entity)?;
            Some((id.clone(), place.load().position))
        };
        self.objects.iter().filter_map(place).collect()
    }
}

fn read_map(folder: &Path) -> Result<ZoneMap> {
    Ok(ZoneMap::read(&virtual_fs::read_to_string(
        &folder.join(MAP),
    )?)?)
}

fn zone(map: &ZoneMap, number: usize) -> Result<Zone> {
    let zone = map.named(&number.to_string());
    Ok(zone.ok_or("the map has no such zone")?)
}

/// The process of the zone `number`.
pub fn run(scenario: &str, folder: &Path, number: usize) -> Result<()> {
    let scenario: Scenario = serde_json::from_str(scenario)?;
    configure(&scenario)?;
    let step = Duration::from_secs_f64(1.0 / f64::from(scenario.rate));
    let seconds = scenario.seconds;
    let memory_empty = usage().0;
    let mut land = Land::new(scenario, folder, number)?;
    say(&Said::Ready)?;

    let commands = commands::<Command>();
    let mut measuring: Option<Measuring> = None;
    let mut settling: Option<Instant> = None;
    let mut settled = false;
    let mut due = Instant::now();
    let in_step = InStep::new(step).ok_or("the zones cannot tick at the same time")?;
    loop {
        match commands.try_recv() {
            Ok(Command::Measure) => {
                measuring = Some(Measuring::start(stats(&land.game)));
                land.came = 0;
            }
            Ok(Command::Settle) => settling = Some(Instant::now()),
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => return Ok(()),
        }

        let start = Instant::now();
        if settling.is_none() {
            land.step(step.as_secs_f64())?;
        } else if land.scenario.npcs {
            // Those too that were on their way from another zone.
            npcs::stop(&mut land.game.scene_store.write_traced().world);
        }
        let moved = start.elapsed();
        land.game.tick_once();
        let ticked = start.elapsed().saturating_sub(moved);
        if let Some(error) = land.game.zone_error() {
            return Err(error.to_string().into());
        }
        if let Some(mut current) = measuring.take() {
            current.add(moved, ticked, stats(&land.game));
            if current.started.elapsed().as_secs_f64() < seconds {
                measuring = Some(current);
            } else {
                say(&Said::Measured(Measured {
                    served: current.finish(stats(&land.game), 0, memory_empty),
                    objects: land.objects.len(),
                    came: land.came,
                }))?;
            }
        }
        if !settled && settling.is_some_and(|since| since.elapsed() >= SETTLE) {
            settled = true;
            land.look();
            let objects = land.places();
            say(&Said::Settled { objects })?;
        }
        wait(&mut due, step);
        due = in_step.steer(due);
    }
}

/// The process of the gateway. It says and hears what a server does.
pub fn run_gateway(scenario: &str, folder: &Path) -> Result<()> {
    let scenario: Scenario = serde_json::from_str(scenario)?;
    configure(&scenario)?;
    let map = read_map(folder)?;
    let local = ([127, 0, 0, 1], 0).into();
    let mut gateway = Gateway::open(1, &map, SECRET, local, None, None)?;
    let give_up = Instant::now() + Duration::from_secs(20);
    while gateway.status().objects < scenario.everything() {
        if !gateway.step() || Instant::now() > give_up {
            let status = gateway.status();
            return Err(format!("the gateway does not find the world: {status:?}").into());
        }
    }
    let memory_empty = usage().0;
    say(&server::Said::Listening {
        address: gateway.address().to_string(),
    })?;

    let commands = commands::<server::Command>();
    let mut measuring: Option<Measuring> = None;
    let mut sends = 0;
    loop {
        match commands.try_recv() {
            Ok(server::Command::Measure) => measuring = Some(Measuring::start(gateway.stats())),
            Ok(server::Command::Settle) | Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => return Ok(()),
        }
        if !gateway.step() {
            return Err("the gateway's network thread ended".into());
        }
        let now = gateway.stats();
        if now.sends == sends {
            continue;
        }
        sends = now.sends;
        if let Some(mut current) = measuring.take() {
            current.add(Duration::ZERO, now.times.capture, now);
            if current.started.elapsed().as_secs_f64() < scenario.seconds {
                measuring = Some(current);
            } else {
                let players = gateway.status().players;
                let measured = current.finish(now, players, memory_empty);
                say(&server::Said::Measured(measured))?;
            }
        }
    }
}
