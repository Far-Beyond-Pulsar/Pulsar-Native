//! The servers of a world in zones are killed at random moments, again and
//! again, while things go from one to another and trade: nothing is lost or
//! doubled. Each writes into a log that all have, which is the same everywhere in
//! the end.
//!
//! Each server is this test program, started again
//! ([`the_zone_that_is_killed`]), with a store of its own on the disk; they
//! talk over real connections. At the end they stop moving things, and say
//! what they have.
//!
//! `PULSAR_ZONE_KILLS` is how often (1000 for the whole check).

use std::collections::{BTreeMap, HashSet};
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use pulsar_class::replication::Copied;

use super::gateway::{map_text, NAMES};
use super::killed::Random;
use super::logs::{with_a_diary, WALL};
use super::zones::land_project;
use super::*;
use crate::logs::diary::{lines, pages, write};
use crate::zones::ZoneMap;

const PROJECT: &str = "PULSAR_ZONE_KILLED_PROJECT";
const ZONE: &str = "PULSAR_ZONE_KILLED_ZONE";
const SEED: &str = "PULSAR_ZONE_KILLED_SEED";
/// What a server says begins with this.
const SAYS: &str = "zone: ";
const THINGS: usize = 40;
/// Well inside each zone, in the order of [`NAMES`].
const PLACES: [[f64; 3]; 3] = [[30.0, 0.0, -30.0], [30.0, 0.0, 30.0], [-30.0, 0.0, 0.0]];

/// The things `game` has itself.
fn things(game: &TickLoop) -> Vec<String> {
    let store = game.scene_store.read();
    let all = store.world.query::<&StableId>();
    let own = all.filter(|(object, _)| store.world.get::<Copied>(*object).is_none());
    let ids = own.map(|(_, id)| id.0.clone());
    let mut ids: Vec<String> = ids
        .filter(|id| id.starts_with("npc") && !id.contains('#'))
        .collect();
    ids.sort();
    ids
}

fn coins(game: &TickLoop, id: &str) -> i32 {
    vaults(&game.scene_store.read().world, id)[0].1.coins
}

/// Not a test: a server the test below kills.
#[test]
#[ignore = "started by the test that kills it"]
fn the_zone_that_is_killed() {
    let (Ok(root), Ok(zone), Ok(seed)) = (
        std::env::var(PROJECT),
        std::env::var(ZONE),
        std::env::var(SEED),
    ) else {
        return;
    };
    pulsar_settings::register_all_settings(engine_state::settings::global_config());
    let root = Path::new(&root);
    // No other server has it, before or after.
    let writer: u32 = seed.parse().unwrap();
    let mut random = Random(writer.into());
    let map = std::fs::read_to_string(root.join("zones.json")).unwrap();
    let map = Arc::new(ZoneMap::read(&map).unwrap());
    let me = map.named(&zone).unwrap();
    let mut game = new_game(root);
    install_log(&mut game.scripts.as_ref().unwrap().lock().unwrap());
    let store = root.join(format!("{zone}.db")).display().to_string();
    let known = game.keep_world(&store, Duration::from_millis(500)).unwrap();
    game.serve_zone(map, me, "a secret of the zones", None)
        .unwrap();
    if known {
        assert!(game.request_kept_world());
    } else {
        game.request_level("test.level");
    }
    game.process_level_requests().unwrap();
    let mut sent: HashSet<String> = HashSet::new();
    let mut said = Instant::now();
    loop {
        game.tick_once();
        assert_eq!(game.zone_error(), None);
        let here = things(&game);
        let before = sent.len();
        sent.retain(|id| here.binary_search(id).is_ok());
        let left = before - sent.len();
        if left > 0 {
            println!("{SAYS}left {left}");
        }
        if root.join("quiet").exists() {
            if said.elapsed() > Duration::from_millis(100) {
                said = Instant::now();
                let has = here.iter().map(|id| format!("{id}={}", coins(&game, id)));
                let has = has.collect::<Vec<_>>().join(" ");
                println!("{SAYS}has {} {has}", game.parcels_waiting());
                let log = (pages(&game, WALL), lines(&game, WALL));
                println!("{SAYS}log {}", format!("{log:?}").replace(' ', ""));
            }
        } else {
            let stay: Vec<&String> = here.iter().filter(|id| !sent.contains(*id)).collect();
            play(&game, &stay, &mut random, &mut sent, &zone);
            if random.below(100) == 0 {
                write(&game, WALL, writer, [random.below(1 << 31) as u32]);
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Two of those who `stay` trade, and some go elsewhere.
fn play(
    game: &TickLoop,
    stay: &[&String],
    random: &mut Random,
    sent: &mut HashSet<String>,
    zone: &str,
) {
    if stay.len() > 1 {
        let from = random.below(stay.len() as u64) as usize;
        let to = random.below(stay.len() as u64) as usize;
        if from != to {
            let price = random.below(9) as i32;
            for (who, price) in [(from, -price), (to, price)] {
                let now = coins(game, stay[who]);
                super::players::set_coins(game, stay[who], now + price);
            }
        }
    }
    let at = NAMES.iter().position(|name| *name == zone).unwrap();
    for id in stay {
        if random.below(60) == 0 {
            let to = PLACES[(at + 1 + random.below(2) as usize) % 3];
            move_to(&game.scene_store.read().world, id, to);
            sent.insert((*id).clone());
        }
    }
}

struct Server {
    process: Child,
    says: Receiver<String>,
    /// What it said last of the log.
    log: String,
}

fn start(root: &Path, zone: usize, seed: u64) -> Server {
    let mut process = Command::new(std::env::current_exe().unwrap())
        .args([
            "save::tests::killed_zones::the_zone_that_is_killed",
            "--exact",
        ])
        .args(["--ignored", "--nocapture"])
        .env(PROJECT, root)
        .env(ZONE, NAMES[zone])
        .env(SEED, seed.to_string())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let output = BufReader::new(process.stdout.take().unwrap());
    let (tell, says) = channel();
    std::thread::spawn(move || {
        for line in output.lines().map_while(Result::ok) {
            if let Some((_, said)) = line.split_once(SAYS) {
                let _ = tell.send(said.to_owned());
            }
        }
    });
    let log = String::new();
    Server { process, says, log }
}

/// What it said since the last time: how many things left it, and the last it
/// said of what it has.
fn hear(server: &mut Server) -> (u64, Option<(usize, BTreeMap<String, i32>)>) {
    let (mut left, mut has) = (0, None);
    for said in server.says.try_iter() {
        let mut words = said.split(' ').filter(|word| !word.is_empty());
        match words.next() {
            Some("left") => left += words.next().unwrap().parse::<u64>().unwrap(),
            Some("has") => {
                let waiting = words.next().unwrap().parse().unwrap();
                let things = words.map(|word| {
                    let (id, coins) = word.split_once('=').unwrap();
                    (id.to_owned(), coins.parse().unwrap())
                });
                has = Some((waiting, things.collect()));
            }
            Some("log") => server.log = words.next().unwrap().to_owned(),
            _ => {}
        }
    }
    (left, has)
}

#[test]
fn killed_at_any_moment_nothing_between_zones_is_lost_or_doubled() {
    let kills = std::env::var("PULSAR_ZONE_KILLS").ok();
    let kills: u64 = kills.and_then(|kills| kills.parse().ok()).unwrap_or(6);
    let dir = with_a_diary(land_project(THINGS));
    let root = dir.path();
    std::fs::write(root.join("zones.json"), map_text()).unwrap();
    let mut random = Random(0x2059_4D0E_5EED);
    let mut servers: Vec<Server> = (0..3)
        .map(|zone| start(root, zone, zone as u64 + 1))
        .collect();
    let mut moves = 0;
    let started = Instant::now();
    for kill in 0..kills {
        // Some while they start, most while they play.
        std::thread::sleep(Duration::from_millis(random.below(1500)));
        let zone = random.below(3) as usize;
        let server = &mut servers[zone];
        assert_eq!(
            server.process.try_wait().unwrap(),
            None,
            "it ended by itself"
        );
        server.process.kill().unwrap();
        server.process.wait().unwrap();
        moves += hear(server).0;
        servers[zone] = start(root, zone, kill + 10);
    }
    std::fs::write(root.join("quiet"), "").unwrap();
    let give_up = Instant::now() + Duration::from_secs(60);
    let mut all: [Option<(usize, BTreeMap<String, i32>)>; 3] = Default::default();
    loop {
        for (server, last) in servers.iter_mut().zip(&mut all) {
            let (left, has) = hear(server);
            moves += left;
            *last = has.or(last.take());
        }
        let known: Vec<_> = all.iter().flatten().collect();
        let count: usize = known.iter().map(|(_, things)| things.len()).sum();
        let nothing_waits = known.len() == 3 && known.iter().all(|(waiting, _)| *waiting == 0);
        let log = &servers[0].log;
        let same = !log.is_empty() && servers.iter().all(|server| server.log == *log);
        if nothing_waits && count == THINGS && same {
            break;
        }
        if Instant::now() > give_up {
            let logs: Vec<_> = servers.iter().map(|server| &server.log).collect();
            panic!("it does not settle: {all:?}, {logs:?}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    for server in &mut servers {
        server.process.kill().unwrap();
        server.process.wait().unwrap();
    }
    let mut found: BTreeMap<&String, i32> = BTreeMap::new();
    for (id, coins) in all.iter().flatten().flat_map(|(_, things)| things) {
        assert_eq!(found.insert(id, *coins), None, "{id} is there twice");
    }
    assert_eq!(found.len(), THINGS);
    let total = (0..THINGS as i32).sum::<i32>();
    assert_eq!(found.values().sum::<i32>(), total, "{found:?}");
    println!("{kills} kills in {:?}, {moves} moves", started.elapsed());
    assert!(moves > kills, "hardly anything moved");
    assert_ne!(servers[0].log, "([],[])", "nothing was written");
}
