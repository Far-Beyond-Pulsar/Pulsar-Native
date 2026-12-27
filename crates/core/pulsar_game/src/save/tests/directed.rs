//! A world whose zones a director splits, on servers that end at any moment:
//! every server is a program of its own. What is in the world stays, and a
//! player who is in it stays connected.
//!
//! `PULSAR_DIRECTED_KILLS`: how often a server is killed.

use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::time::{Duration, Instant};

use super::gateway::pawn;
use super::killed::Random;
use super::served::{run, Running};
use super::zones::land_project;
use super::*;

const THINGS: usize = 40;
const ZONES: usize = 3;

/// The numbers the director tells, by their names with their labels.
type Numbers = BTreeMap<String, f64>;

struct Programs {
    dir: Project,
    shared: String,
    /// Where the director is.
    at: String,
    metrics: String,
    director: Option<Running>,
    /// By the addresses they are found at.
    servers: BTreeMap<String, Running>,
    _gateway: Running,
    player: TickLoop,
}

fn free_address() -> String {
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    free.local_addr().unwrap().to_string()
}

/// Things far apart, which players have.
fn wide_project() -> Project {
    let dir = land_project(THINGS);
    let path = dir.path().join("test.level");
    let text = std::fs::read_to_string(&path).unwrap();
    let mut level: serde_json::Value = serde_json::from_str(&text).unwrap();
    let rule = json!({ "class_name": "ReplicationComponent", "enabled": true, "data": {} });
    for n in 0..THINGS {
        let id = format!("npc{n}");
        let objects = level["objects"].as_array_mut().unwrap();
        let object = objects.iter_mut().find(|it| it["id"] == id).unwrap();
        let x = (n as f64 - THINGS as f64 / 2.0) * 20.0;
        object["transform"]["position"] = json!([x, 0.0, 0.0]);
        let components = level["components"][id].as_array_mut().unwrap();
        components.push(rule.clone());
    }
    std::fs::write(path, level.to_string()).unwrap();
    dir
}

/// A zone that needs more than `split` of its server's time is split, and two
/// that need less than `merge` become one.
fn write_world(root: &Path, director: &str, split: f64, merge: f64) {
    let world = json!({
        "director": director,
        "border": 20.0,
        "rules": { "split_above": split, "merge_below": merge, "split_after_s": 0.5,
                   "merge_after_s": 0.5, "most_zones": ZONES },
    });
    std::fs::write(root.join("world.json"), world.to_string()).unwrap();
}

impl Programs {
    fn new() -> Self {
        let dir = wide_project();
        let root = dir.path();
        let director = free_address();
        write_world(root, &director, 1e-6, 0.0);
        std::fs::write(root.join("secret"), "nobody else knows this\n").unwrap();
        let shared = format!(
            "--zones {0}/world.json --zone-secret-file {0}/secret --level test.level",
            root.display()
        );
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = socket.local_addr().unwrap().port();
        drop(socket);
        let gateway = run(root, &format!("{shared} --gateway 1 --port {port}"));
        pulsar_settings::register_all_settings(engine_state::settings::global_config());
        let mut player = new_game(root);
        install_log(&mut player.scripts.as_ref().unwrap().lock().unwrap());
        player.connect(&format!("127.0.0.1:{port}"), None).unwrap();
        let mut programs = Self {
            shared,
            at: director,
            metrics: free_address(),
            director: None,
            servers: BTreeMap::new(),
            _gateway: gateway,
            player,
            dir,
        };
        programs.start_director();
        (0..ZONES + 1).for_each(|_| programs.start_server());
        programs
    }

    fn worlds(&self) -> String {
        format!("--world {}/{{zone}}.db", self.dir.path().display())
    }

    fn start_director(&mut self) {
        let arguments = format!(
            "{} {} --director --metrics {}",
            self.shared,
            self.worlds(),
            self.metrics
        );
        self.director = Some(run(self.dir.path(), &arguments));
    }

    fn start_server(&mut self) {
        let address = free_address();
        let arguments = format!("{} {} --host {address}", self.shared, self.worlds());
        let server = run(self.dir.path(), &arguments);
        self.servers.insert(address, server);
    }

    /// Empty while there is no director.
    fn numbers(&self) -> Numbers {
        let ask = || -> std::io::Result<String> {
            let mut asks = std::net::TcpStream::connect(&self.metrics)?;
            asks.write_all(b"GET / HTTP/1.1\r\n\r\n")?;
            let mut heard = String::new();
            asks.read_to_string(&mut heard)?;
            Ok(heard)
        };
        let text = ask().unwrap_or_default();
        let lines = text.lines().filter(|line| line.starts_with("pulsar_"));
        let number = |line: &str| {
            let (name, value) = line.rsplit_once(' ')?;
            Some((name.to_owned(), value.parse().ok()?))
        };
        lines.filter_map(number).collect()
    }

    /// Go on until the numbers are as `done` wants them. Returns how long it
    /// took.
    #[track_caller]
    fn until(&mut self, what: &str, done: impl Fn(&Numbers, &TickLoop) -> bool) -> Duration {
        let began = Instant::now();
        let mut asked = began;
        loop {
            self.player.tick_once();
            std::thread::sleep(Duration::from_millis(5));
            if asked.elapsed() > Duration::from_millis(50) {
                asked = Instant::now();
                let numbers = self.numbers();
                if done(&numbers, &self.player) {
                    return began.elapsed();
                }
                assert!(
                    began.elapsed() < Duration::from_secs(60),
                    "timed out: {what}, {numbers:#?}"
                );
            }
        }
    }

    /// Everything is there, on as many servers as there are zones.
    #[track_caller]
    fn until_whole(&mut self, what: &str, zones: usize) -> Duration {
        self.until(what, |numbers, player| {
            let objects = sum(numbers, "pulsar_zone_objects");
            servers(numbers).len() == zones
                && numbers.get("pulsar_zones") == Some(&(zones as f64))
                && sum(numbers, "pulsar_zone_players") == 1.0
                && objects == (OF_ALL + zones) as f64
                && pawn(player).is_some()
        })
    }
}

/// The things, the crate, the player's character and its blade. Each zone has a
/// game state besides.
const OF_ALL: usize = THINGS + 3;

fn sum(numbers: &Numbers, name: &str) -> f64 {
    let of_zones = numbers.iter().filter(|(it, _)| it.starts_with(name));
    of_zones.map(|(_, value)| value).sum()
}

/// The addresses of the servers that have a zone.
fn servers(numbers: &Numbers) -> Vec<String> {
    let up = numbers.iter().filter(|(_, value)| **value == 1.0);
    let up = up.filter_map(|(name, _)| {
        let (_, server) = name
            .strip_prefix("pulsar_zone_up")?
            .split_once("server=\"")?;
        Some(server.trim_end_matches("\"}").to_owned())
    });
    up.collect()
}

#[test]
fn a_director_splits_a_world_and_its_servers_may_end() {
    let kills = std::env::var("PULSAR_DIRECTED_KILLS");
    let kills = kills.map_or(4, |kills| kills.parse().unwrap());
    let mut random = Random(0xD1CE);
    let mut programs = Programs::new();
    let split = programs.until_whole("one zone becomes three", ZONES);
    println!("split after {split:?}");
    let character = pawn(&programs.player);

    // One that is told to stop hands its zone over, and ends. Windows has no
    // signal that one program sends another to ask that.
    #[cfg(unix)]
    {
        let stops = servers(&programs.numbers())[0].clone();
        let mut stopping = programs.servers.remove(&stops).unwrap();
        let pid = stopping.0.id().to_string();
        let told = std::process::Command::new("kill").arg(&pid).status();
        assert!(told.unwrap().success());
        let took = programs.until("another has its zone", |numbers, _| {
            let up = servers(numbers);
            up.len() == ZONES && !up.contains(&stops)
        });
        println!("handed over after {took:?}");
        assert!(stopping.0.wait().unwrap().success());
        programs.start_server();
        programs.until_whole("it goes on", ZONES);
    }

    let mut longest = Duration::ZERO;
    for kill in 0..kills {
        if random.below(4) == 0 {
            programs.director = None;
            programs.start_director();
        }
        let up = servers(&programs.numbers());
        if up.is_empty() {
            // The new director does not know yet.
            programs.until_whole("the director knows all again", ZONES);
        }
        let up = servers(&programs.numbers());
        let killed = up[random.below(up.len() as u64) as usize].clone();
        programs.servers.remove(&killed).unwrap();
        programs.start_server();
        let took = programs.until("the next has its zone", |numbers, _| {
            let up = servers(numbers);
            up.len() == ZONES && !up.contains(&killed)
        });
        longest = longest.max(took);
        programs.until_whole(&format!("nothing is lost after {} kills", kill + 1), ZONES);
        assert_eq!(pawn(&programs.player), character);
    }
    println!("{kills} killed, the longest without a server {longest:?}");

    // Now all have little to do.
    write_world(programs.dir.path(), &programs.at, 20.0, 10.0);
    programs.director = None;
    programs.start_director();
    let took = programs.until_whole("they are one zone again", 1);
    println!("one zone again after {took:?}");
    assert_eq!(pawn(&programs.player), character);
}
