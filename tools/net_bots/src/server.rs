//! The server's process: a game with no window that hosts, and its clock.

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform, TransformValue};
use pulsar_core::TickMode;
use pulsar_game::net::{PlayerLoad, ServerStats};
use pulsar_game::tick::TickLoop;
use pulsar_scenedb::Entity;
use pulsar_settings::project::multiplayer as settings;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::mpsc::TryRecvError;
use std::time::{Duration, Instant};

use crate::children::{commands, say};
use crate::npcs;
use crate::scenario::{percentile, Every, Random, Scenario, Walker};
use crate::Result;

#[derive(Debug, Serialize, Deserialize)]
pub enum Command {
    /// Measure for the scenario's time.
    Measure,
    /// Stop moving, destroying and replacing objects.
    Settle,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Said {
    Listening { address: String },
    Measured(Measured),
    Settled { objects: Vec<(String, [f64; 3])> },
}

/// Milliseconds of an average tick, by what they went on.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Parts {
    /// This tool moving the objects: what gameplay would do.
    pub objects: f64,
    pub capture: f64,
    /// The rest of the engine's tick.
    pub engine: f64,
    /// From here on it is the network thread's time.
    pub receive: f64,
    pub interest: f64,
    pub encode: f64,
    pub state: f64,
    pub reliable: f64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Measured {
    pub seconds: f64,
    pub ticks: usize,
    /// Sends to every player.
    pub sends: u32,
    /// Milliseconds of one tick.
    pub tick_p50: f64,
    pub tick_p99: f64,
    pub tick_max: f64,
    /// Milliseconds of the network thread for one send.
    pub send_p50: f64,
    pub send_p99: f64,
    pub parts: Parts,
    /// Processor time over wall time: 1 is one core busy.
    pub cores: f64,
    pub sent: u64,
    pub sent_bytes: u64,
    pub refused: u64,
    pub received: u64,
    pub received_bytes: u64,
    pub players: usize,
    /// Each player's connection over the time measured.
    #[serde(default)]
    pub clients: Vec<Client>,
    /// Megabytes held before anyone joined, and at the end.
    pub memory_empty: f64,
    pub memory: f64,
}

/// What one player's connection carried.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct Client {
    pub player: u32,
    /// Most bytes of reliable messages that waited for this player at once.
    pub queued_max: usize,
    /// Bytes waiting at the end.
    pub queued_end: usize,
    /// Kilobytes a second sent to this player, without IP and UDP headers.
    pub kb_per_s: f64,
}

struct Object {
    id: String,
    entity: Entity,
    walker: Walker,
    /// It decides itself where it goes.
    thinks: bool,
}

/// The game and what moves in it.
struct World {
    /// The project whose content the NPCs read.
    _project: tempfile::TempDir,
    scenario: Scenario,
    game: TickLoop,
    objects: Vec<Object>,
    random: Random,
    made: usize,
    respawns: Every,
    next_respawn: usize,
}

fn transform(position: [f64; 3]) -> TransformValue {
    TransformValue {
        position,
        ..TransformValue::default()
    }
}

pub fn configure(scenario: &Scenario) -> Result<()> {
    let config = engine_state::settings::global_config();
    pulsar_settings::register_all_settings(config);
    let project = config
        .owner_handle(settings::NS, settings::OWNER)
        .ok_or("the multiplayer settings are not registered")?;
    let most = settings::MAX_PLAYERS.6;
    project.set(settings::MAX_PLAYERS.0, most)?;
    project.set(settings::SEND_RATE_HZ.0, i64::from(scenario.rate))?;
    Ok(())
}

/// Work in the project at `root`, as a server's process does in its game's.
pub fn open_project(root: &Path) {
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(root.to_string_lossy().into_owned());
    engine_fs::virtual_fs::mount_project(root);
}

impl World {
    fn new(scenario: &Scenario) -> Result<Self> {
        let project = tempfile::tempdir()?;
        open_project(project.path());
        let mut game = TickLoop::new(
            TickMode::Fixed {
                dt: Duration::from_secs_f64(1.0 / f64::from(scenario.rate)),
            },
            1,
        );
        if scenario.npcs {
            game.enable_scripting(project.path());
            {
                let world = &mut game.scene_store.write_traced().world;
                npcs::build(world);
                let home = SpawnObject::new("Navmesh").with_id("navmesh");
                let home = world.spawn_object(home).map_err(|e| e.to_string())?;
                npcs::attach(world, home, [npcs::navmesh(scenario.side(), "")])?;
            }
            npcs::settle(&mut game)?;
        }
        let objects = scenario.everything();
        let mut world = Self {
            _project: project,
            scenario: scenario.clone(),
            game,
            objects: Vec::with_capacity(objects),
            random: Random::new(7),
            made: 0,
            respawns: Every::new(scenario.respawns),
            next_respawn: 0,
        };
        for index in 0..objects {
            let object = world.make(index < scenario.movers())?;
            world.objects.push(object);
        }
        Ok(world)
    }

    fn make(&mut self, moves: bool) -> Result<Object> {
        let mut walker = Walker::new(&mut self.random, self.scenario.side(), moves);
        let thinks = self.scenario.npcs && !moves;
        if thinks {
            walker.position = npcs::outside(walker.position);
        }
        let id = self.scenario.id(self.made, moves);
        self.made += 1;
        let object = SpawnObject::new("Object")
            .with_id(&id)
            .with_transform(transform(walker.position));
        let mut store = self.game.scene_store.write_traced();
        let spawned = store.world.spawn_object(object);
        let entity = spawned.map_err(|error| error.to_string())?;
        if thinks {
            npcs::attach(&mut store.world, entity, npcs::mind(self.made))?;
        } else if self.scenario.npcs {
            npcs::attach(&mut store.world, entity, [npcs::of_team("Player")])?;
        }
        drop(store);
        self.game.replicate(entity);
        Ok(Object {
            id,
            entity,
            walker,
            thinks,
        })
    }

    /// Where everything is, now that nothing moves.
    fn stand_still(&mut self) -> Vec<(String, [f64; 3])> {
        let mut store = self.game.scene_store.write_traced();
        if self.scenario.npcs {
            npcs::stop(&mut store.world);
        }
        let objects = self.objects.iter().map(|object| {
            let own = store.world.get::<Transform>(object.entity);
            let own = own.filter(|_| object.thinks).map(|it| it.load().position);
            let place = own.unwrap_or(object.walker.position);
            (object.id.clone(), place)
        });
        objects.collect()
    }

    /// Move the movers, and replace the objects whose turn it is.
    fn step(&mut self, seconds: f64) -> Result<()> {
        let (movers, side) = (self.scenario.movers(), self.scenario.side());
        {
            let mut store = self.game.scene_store.write_traced();
            for object in &mut self.objects[..movers] {
                object.walker.walk(seconds, side);
                if let Some(mut place) = store.world.get_mut::<Transform>(object.entity) {
                    place.get_mut().position = object.walker.position;
                }
            }
        }
        for _ in 0..self.respawns.due(seconds) {
            let index = self.next_respawn % self.objects.len().max(1);
            self.next_respawn += 1;
            let Some(old) = self.objects.get(index) else {
                break;
            };
            let entity = old.entity;
            self.game
                .scene_store
                .write_traced()
                .world
                .despawn_tree(entity);
            self.objects[index] = self.make(index < movers)?;
        }
        Ok(())
    }
}

/// This process's memory in megabytes and processor time.
pub fn usage() -> (f64, Duration) {
    let mut system = sysinfo::System::new();
    let Ok(id) = sysinfo::get_current_pid() else {
        return (0.0, Duration::ZERO);
    };
    system.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[id]), true);
    system.process(id).map_or((0.0, Duration::ZERO), |process| {
        (
            process.memory() as f64 / 1e6,
            Duration::from_millis(process.accumulated_cpu_time()),
        )
    })
}

/// What is measured, from when it was asked for.
pub struct Measuring {
    pub started: Instant,
    cpu: Duration,
    before: ServerStats,
    ticks: Vec<f64>,
    sends: Vec<f64>,
    parts: Parts,
    /// By player: bytes sent when first seen, and what has been seen since.
    clients: BTreeMap<u32, (u64, u64, Client)>,
}

impl Measuring {
    pub fn start(now: ServerStats) -> Self {
        Self {
            started: Instant::now(),
            cpu: usage().1,
            before: now,
            ticks: Vec::new(),
            sends: Vec::new(),
            parts: Parts::default(),
            clients: BTreeMap::new(),
        }
    }

    /// What the players' connections carry now.
    pub fn add_loads(&mut self, loads: &[PlayerLoad]) {
        for load in loads {
            let new = (load.sent_bytes, load.sent_bytes, Client::default());
            let (_, last, client) = self.clients.entry(load.player).or_insert(new);
            *last = load.sent_bytes;
            client.player = load.player;
            client.queued_max = client.queued_max.max(load.queued_bytes);
            client.queued_end = load.queued_bytes;
        }
    }

    pub fn add(&mut self, objects: Duration, tick: Duration, now: ServerStats) {
        let ms = |time: Duration| time.as_secs_f64() * 1e3;
        let times = now.times;
        self.ticks.push(ms(objects + tick));
        self.sends.push(ms(times.network()));
        self.parts.objects += ms(objects);
        self.parts.capture += ms(times.capture);
        self.parts.engine += ms(tick.saturating_sub(times.capture));
        self.parts.receive += ms(times.receive);
        self.parts.interest += ms(times.interest);
        self.parts.encode += ms(times.encode);
        self.parts.state += ms(times.state);
        self.parts.reliable += ms(times.reliable);
    }

    pub fn finish(mut self, after: ServerStats, players: usize, memory_empty: f64) -> Measured {
        let seconds = self.started.elapsed().as_secs_f64();
        let (memory, cpu) = usage();
        let ticks = self.ticks.len();
        for part in [
            &mut self.parts.objects,
            &mut self.parts.receive,
            &mut self.parts.capture,
            &mut self.parts.interest,
            &mut self.parts.encode,
            &mut self.parts.state,
            &mut self.parts.reliable,
            &mut self.parts.engine,
        ] {
            *part /= ticks.max(1) as f64;
        }
        Measured {
            seconds,
            ticks,
            sends: after.sends - self.before.sends,
            tick_p50: percentile(&mut self.ticks, 0.5),
            tick_p99: percentile(&mut self.ticks, 0.99),
            tick_max: percentile(&mut self.ticks, 1.0),
            send_p50: percentile(&mut self.sends, 0.5),
            send_p99: percentile(&mut self.sends, 0.99),
            parts: self.parts,
            cores: cpu.saturating_sub(self.cpu).as_secs_f64() / seconds,
            sent: after.traffic.sent - self.before.traffic.sent,
            sent_bytes: after.traffic.sent_bytes - self.before.traffic.sent_bytes,
            refused: after.traffic.refused - self.before.traffic.refused,
            received: after.traffic.received - self.before.traffic.received,
            received_bytes: after.traffic.received_bytes - self.before.traffic.received_bytes,
            players,
            memory_empty,
            memory,
            clients: (self.clients.values())
                .map(|&(first, last, client)| Client {
                    kb_per_s: (last - first) as f64 / 1e3 / seconds,
                    ..client
                })
                .collect(),
        }
    }
}

impl Measured {
    /// Two servers of the same world as one: what they did together, and the
    /// slower one's times.
    pub fn with(self, other: Self) -> Self {
        Self {
            seconds: self.seconds.max(other.seconds),
            ticks: self.ticks.min(other.ticks),
            sends: self.sends.min(other.sends),
            tick_p50: self.tick_p50.max(other.tick_p50),
            tick_p99: self.tick_p99.max(other.tick_p99),
            tick_max: self.tick_max.max(other.tick_max),
            send_p50: self.send_p50.max(other.send_p50),
            send_p99: self.send_p99.max(other.send_p99),
            parts: self.parts,
            cores: self.cores + other.cores,
            sent: self.sent + other.sent,
            sent_bytes: self.sent_bytes + other.sent_bytes,
            refused: self.refused + other.refused,
            received: self.received + other.received,
            received_bytes: self.received_bytes + other.received_bytes,
            players: self.players + other.players,
            memory_empty: self.memory_empty + other.memory_empty,
            memory: self.memory + other.memory,
            clients: self.clients.into_iter().chain(other.clients).collect(),
        }
    }
}

pub fn stats(game: &TickLoop) -> ServerStats {
    game.server_stats().unwrap_or_default()
}

pub fn run(scenario: &str) -> Result<()> {
    let scenario: Scenario = serde_json::from_str(scenario)?;
    configure(&scenario)?;
    let mut world = World::new(&scenario)?;
    let address = world.game.host(([127, 0, 0, 1], 0).into(), None)?;
    world.game.tick_once();
    let memory_empty = usage().0;
    say(&Said::Listening {
        address: address.to_string(),
    })?;

    let commands = commands::<Command>();
    let mut measuring = None;
    let mut settled = false;
    let step = Duration::from_secs_f64(1.0 / f64::from(scenario.rate));
    let mut due = Instant::now();
    loop {
        match commands.try_recv() {
            Ok(Command::Measure) => measuring = Some(Measuring::start(stats(&world.game))),
            Ok(Command::Settle) => {
                settled = true;
                say(&Said::Settled {
                    objects: world.stand_still(),
                })?;
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => return Ok(()),
        }

        let start = Instant::now();
        if !settled {
            world.step(step.as_secs_f64())?;
        }
        let moved = start.elapsed();
        world.game.tick_once();
        let ticked = start.elapsed().saturating_sub(moved);
        if let Some(mut current) = measuring.take() {
            current.add(moved, ticked, stats(&world.game));
            current.add_loads(&world.game.server_player_loads());
            if current.started.elapsed().as_secs_f64() < scenario.seconds {
                measuring = Some(current);
            } else {
                let players = world.game.net_status().peers;
                let measured = current.finish(stats(&world.game), players, memory_empty);
                say(&Said::Measured(measured))?;
            }
        }

        wait(&mut due, step);
    }
}

/// Wait for the next tick, as `TickLoop::run_blocking` keeps time: late ticks
/// are caught up with, but not a server that fell far behind.
pub fn wait(due: &mut Instant, step: Duration) {
    *due += step;
    let now = Instant::now();
    match due.checked_duration_since(now) {
        Some(wait) => std::thread::sleep(wait),
        None if *due + step * 4 < now => *due = now,
        None => {}
    }
}
