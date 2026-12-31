//! The rocks of an asteroid field in a world that two servers share: whichever
//! digs, all servers and players have the same rocks, turned the same way.

use std::time::{Duration, Instant};

use engine_backend::scene::lock::SceneLockExt as _;
use installed_plugins::voxel_plugin;
use pulsar_game::net::{standing, Gateway, SessionState};
use pulsar_game::tick::TickLoop;
use pulsar_scenedb::{Entity, World};
use pulsar_solids::loose::{LooseBody, LooseSource as _};
use pulsar_solids::Region;
use serde_json::json;
use voxel_plugin::voxel_component::asteroids::append_rock_edits;
use voxel_plugin::voxel_component::asteroids::field::Field;
use voxel_plugin::voxel_component::runtime::wait_for_voxel_worlds;
use voxel_plugin::voxel_component::{AsteroidFieldComponent, RockEdit};

use crate::common::blueprint_game::{component, level, object, write};
use crate::common::shared_world::Shared;

const WEST: usize = 0;
const EAST: usize = 1;
const ROCKS: u32 = 8;
/// Degrees a second that the fastest rock turns.
const TUMBLE: f64 = 6.0;
/// How far apart, in seconds of turning, two machines may be: what they leave
/// as it is, and what a message takes.
const APART: f64 = 1.0;

fn write_level(root: &std::path::Path) {
    let rocks = AsteroidFieldComponent {
        count: ROCKS,
        shapes: 2,
        radius: 60.0,
        voxel_size: 2.0,
        tumble: TUMBLE as f32,
        ..AsteroidFieldComponent::default()
    };
    let rocks = [component("AsteroidFieldComponent", json!(rocks))];
    let objects = vec![object("rocks", 0.0)];
    let text = level(objects, json!({ "rocks": rocks }), json!({}));
    write(&root.join("scene/a.level"), &text);
}

fn field(world: &World) -> Option<(Entity, &AsteroidFieldComponent)> {
    world.query::<&AsteroidFieldComponent>().next()
}

/// How many edits `game` has.
fn edits(game: &TickLoop) -> Option<usize> {
    let store = game.scene_store.read_traced();
    field(&store.world).map(|(_, field)| field.edits.len())
}

/// The field's own rocks, once they are what the edits say.
fn rocks(game: &TickLoop) -> Vec<LooseBody> {
    at("rocks");
    let mut store = game.scene_store.write_traced();
    let built = wait_for_voxel_worlds(&mut store.world, Duration::from_secs(60));
    assert!(built, "the rocks are not built");
    let (entity, _) = field(&store.world).expect("in the level");
    let field = Field::of(&store.world, entity).expect("it runs");
    let mut all = Vec::new();
    field.near(&Region::EVERYWHERE, &mut all);
    all.sort_by_key(|id| id.0 as u32);
    all.truncate(ROCKS as usize);
    all.iter().filter_map(|id| field.body(*id)).collect()
}

/// The most two machines' rocks are turned from each other, in degrees.
fn turned(one: &[LooseBody], other: &[LooseBody]) -> f64 {
    let pairs = one.iter().zip(other);
    let angles = pairs.map(|(a, b)| a.at.rotation.angle_between(b.at.rotation));
    angles.fold(0.0, f64::max).to_degrees()
}

// TEMPORARY, taken out in the next commit: whoever stands still for a second is looked at.
static AT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static STAGE: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
fn at(stage: &str) {
    static FROM: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let from = *FROM.get_or_init(|| {
        std::thread::spawn(|| {
            let mut seen = u64::MAX;
            loop {
                std::thread::sleep(Duration::from_millis(100));
                let last = AT.load(std::sync::atomic::Ordering::SeqCst);
                let now = FROM.get().unwrap().elapsed().as_millis() as u64;
                if last != 0 && now > last + 1000 && seen != last {
                    seen = last;
                    let stage = STAGE.lock().unwrap().clone();
                    eprintln!("EXPERIMENT stands still in {stage}");
                    let s = std::env::var("JOB_OUT").unwrap_or_else(|_| ".".into());
                    let id = std::process::id().to_string();
                    let exe = std::env::current_exe().unwrap();
                    let out = std::process::Command::new("cdbX64.exe")
                        .env("_NT_SYMBOL_PATH", exe.parent().unwrap())
                        .args(["-pv", "-p", &id, "-c", "~*kn 60; qd"])
                        .stdin(std::process::Stdio::null())
                        .output();
                    let out = out
                        .map(|o| o.stdout)
                        .unwrap_or_else(|e| e.to_string().into_bytes());
                    let _ = std::fs::write(format!("{s}/still-{id}-{last}.txt"), out);
                }
            }
        });
        Instant::now()
    });
    *STAGE.lock().unwrap() = stage.to_owned();
    AT.store(
        from.elapsed().as_millis() as u64 + 1,
        std::sync::atomic::Ordering::SeqCst,
    );
}

struct Play {
    gateway: Gateway,
    /// By [`WEST`] and [`EAST`]; `None`: it is away.
    servers: [Option<TickLoop>; 2],
    players: Vec<TickLoop>,
    edits: usize,
    /// When the games last ran, and the longest they did not: a player who is
    /// not heard of for too long is out.
    ran: Instant,
    longest: Duration,
    /// Last: another test may begin when it is gone.
    shared: Shared,
}

impl Play {
    fn games(&self) -> impl Iterator<Item = &TickLoop> {
        self.servers.iter().flatten().chain(&self.players)
    }

    fn join(&mut self) {
        self.players.push(self.shared.player(&self.gateway));
    }

    fn tick(&mut self) {
        self.longest = self.longest.max(self.ran.elapsed());
        if self.ran.elapsed() > Duration::from_secs(1) {
            eprintln!("EXPERIMENT stood still {:?}", self.ran.elapsed());
        }
        self.ran = Instant::now();
        let servers = self.servers.iter_mut().flatten();
        for game in servers.chain(&mut self.players) {
            at("tick_once");
            game.tick_once();
            at("install");
            // As a dedicated server does.
            let mut store = game.scene_store.write_traced();
            pulsar_world_registry::install_scene_subsystems(&mut store);
            at("simulate");
            store.simulate();
        }
        at("gateway step");
        assert!(self.gateway.step(), "the gateway goes on");
        at("between ticks");
        std::thread::sleep(Duration::from_millis(2));
    }

    #[track_caller]
    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let end = Instant::now() + Duration::from_secs(30);
        while !done(self) {
            assert!(Instant::now() < end, "never {what}: {}", self.how());
            self.tick();
        }
    }

    /// How everyone is, for a test that fails.
    fn how(&self) -> String {
        let edits: Vec<_> = self.games().map(edits).collect();
        let players = self.players.iter();
        let players: Vec<SessionState> = players
            .map(|game| standing(&game.scene_store.read_traced().world).state)
            .collect();
        let (gateway, longest) = (self.gateway.status(), self.longest);
        format!("edits {edits:?}, players {players:?}, {gateway:?}, longest pause {longest:?}")
    }

    /// The server `zone` digs into `rock`, `side` metres from its middle.
    fn dig(&mut self, zone: usize, rock: u32, side: f32) {
        let hole = RockEdit {
            rock,
            centre: [side, 0.0, 0.0],
            radius: 4.0,
            material: 0,
        };
        let game = self.servers[zone].as_ref().expect("it is there");
        let mut store = game.scene_store.write_traced();
        let (entity, _) = field(&store.world).expect("in the level");
        append_rock_edits(&mut store.world, entity, vec![hole]).expect("a server digs");
        self.edits += 1;
    }

    /// Until all have the same rocks, which then turn the same way.
    #[track_caller]
    fn agree(&mut self) -> Vec<LooseBody> {
        let count = self.edits;
        self.until("they have the same edits", |play| {
            play.games().all(|game| edits(game) == Some(count))
        });
        // Whoever was told late how long they turn is told again.
        (0..200).for_each(|_| self.tick());
        let mut all: Vec<Vec<LooseBody>> = self.games().map(rocks).collect();
        let first = all.remove(0);
        assert_eq!(first.len(), ROCKS as usize);
        for other in &all {
            let weigh = |rocks: &[LooseBody]| -> Vec<f32> {
                rocks.iter().map(|rock| rock.weight.mass).collect()
            };
            assert_eq!(weigh(other), weigh(&first));
            let apart = turned(other, &first);
            assert!(apart <= TUMBLE * APART, "{apart} degrees apart");
        }
        first
    }
}

#[test]
fn servers_that_dig_a_rock_at_once_have_the_same_rock() {
    let shared = Shared::new(write_level);
    let mut play = Play {
        gateway: shared.gateway(),
        servers: ["west", "east"].map(|zone| Some(shared.server(zone))),
        players: Vec::new(),
        edits: 0,
        ran: Instant::now(),
        longest: Duration::ZERO,
        shared,
    };
    play.until("the gateway finds both", |play| {
        play.gateway.status().zones == 2
    });
    play.join();
    let start = play.agree();
    for side in [0.0, 2.0, 4.0] {
        play.dig(WEST, 3, side);
        play.dig(EAST, 3, -side);
        play.dig(EAST, 5, side);
    }
    let dug = play.agree();
    assert!(dug[3].weight.mass < start[3].weight.mass);
    assert_eq!(dug[4].weight.mass, start[4].weight.mass);

    // Its store is written every second.
    let end = Instant::now() + Duration::from_secs(2);
    play.until("it is kept", |_| Instant::now() > end);
    let before = play.agree();
    // Far more than what is let pass.
    let since = turned(&before, &start);
    assert!(since > 5.0 * TUMBLE * APART, "{since} degrees");
    for (away, digs) in [(EAST, WEST), (WEST, EAST)] {
        at("a server goes");
        play.servers[away] = None;
        at("it is gone");
        play.dig(digs, 3, 1.0);
        play.agree();
        let zone = ["west", "east"][away];
        at("a server comes");
        play.servers[away] = Some(play.shared.server(zone));
        at("it is there");
        play.agree();
        play.join();
        play.agree();
        play.dig(away, 5, 1.0);
        play.agree();
        let end = Instant::now() + Duration::from_secs(2);
        play.until("it is kept", |_| Instant::now() > end);
    }
    AT.store(0, std::sync::atomic::Ordering::SeqCst);
}
