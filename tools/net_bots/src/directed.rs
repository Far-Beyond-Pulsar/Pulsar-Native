//! A world whose zones a director splits and joins, on servers that are killed
//! meanwhile: the programs that `pulsar package --server` builds, with the
//! same command line. Only what moves the objects is this tool's.

use engine_backend::scene::lock::SceneLockExt as _;
use engine_fs::virtual_fs;
use pulsar_game::server::{serve, ServerOptions};
use pulsar_game::tick::TickLoop;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use crate::children::{commands, say, Child};
use crate::scenario::{Random, Scenario};
use crate::server::configure;
use crate::things::{level, lost_or_doubled, Things};
use crate::zones::{LEVEL, SECRET, SETTLE};
use crate::{npcs, Result};

const FILE: &str = "world.json";
const SECRET_FILE: &str = "secret";
/// How often the director is asked how the zones do.
const LOOK_EVERY: Duration = Duration::from_millis(100);
/// How long everything gets to be where it belongs at the end.
const REST: Duration = Duration::from_secs(40);
/// How long a server gets to say what it has.
const ANSWER: Duration = Duration::from_secs(5);
/// The director is killed with every such server.
const DIRECTOR_TOO: usize = 5;

type Places = Vec<(String, [f64; 3])>;

/// What a server is told.
#[derive(Debug, Serialize, Deserialize)]
enum Command {
    /// Stop moving, destroying and replacing objects.
    Stand,
    /// Say what is where, and this number.
    Places(u32),
}

/// What became of the zones.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Directed {
    pub most_zones: usize,
    pub zones_at_end: usize,
    pub splits: f64,
    pub merges: f64,
    /// Servers that were killed while they had a zone.
    pub killed: usize,
    pub directors_killed: usize,
    /// How long zones were without a server after those, in milliseconds.
    pub without_p50: f64,
    pub without_max: f64,
    /// The most a server's tick took of its time, by the director's numbers.
    pub load_max: f64,
}

/// The tool's side: what is asked of the thread that has the programs.
pub struct World {
    gateways: Vec<Child>,
    tell: Sender<Ask>,
    hear: Receiver<std::result::Result<End, String>>,
}

enum Ask {
    /// Begin to kill servers.
    Kill,
    /// Everything is to stand; say where it is.
    Settle,
}

struct End {
    places: Places,
    lost_or_doubled: usize,
    directed: Directed,
}

/// The numbers the director tells, by their names with their labels.
type Numbers = BTreeMap<String, f64>;

struct Programs {
    scenario: Scenario,
    description: String,
    folder: tempfile::TempDir,
    metrics_at: String,
    director: Option<Child>,
    /// By the addresses the others find them at.
    servers: HashMap<String, Child>,
    random: Random,
    found: Directed,
    /// Those that were killed, and when, until another has the zone.
    gone: HashMap<String, Instant>,
    without: Vec<f64>,
    /// Of directors that are gone.
    counted: (f64, f64),
    last: (f64, f64),
}

/// Nobody else takes it in the moment until it is used.
fn free_address() -> Result<String> {
    Ok(TcpListener::bind("127.0.0.1:0")?.local_addr()?.to_string())
}

pub fn director_of(folder: &Path) -> Result<String> {
    let text = virtual_fs::read_to_string(&folder.join(FILE))?;
    let file: Value = serde_json::from_str(&text)?;
    let director = file["director"].as_str().ok_or("no director")?;
    Ok(director.to_owned())
}

impl World {
    pub fn start(scenario: &Scenario) -> Result<Self> {
        let mut programs = Programs::start(scenario)?;
        let path = programs.folder.path().to_str().ok_or("unusual")?;
        let gateways = (1..=scenario.gateways).map(|number| {
            let number = number.to_string();
            Child::start(&["gateway", &programs.description, path, &number])
        });
        let gateways = gateways.collect::<Result<_>>()?;
        let (tell, asks) = channel();
        let (answer, hear) = channel();
        std::thread::spawn(move || {
            let end = programs.run(&asks).map_err(|error| error.to_string());
            // The tool may be gone.
            let _ = answer.send(end);
            // The servers stay: what the players have is compared after this,
            // and a gateway without a zone tells them nothing more.
            while asks.recv().is_ok() {}
            drop(programs);
        });
        Ok(Self {
            gateways,
            tell,
            hear,
        })
    }

    pub fn gateways(&mut self) -> &mut Vec<Child> {
        &mut self.gateways
    }

    /// Servers end from now on.
    pub fn trouble(&self) -> Result<()> {
        Ok(self.tell.send(Ask::Kill)?)
    }

    /// Where every object is at the end, and how many of them no zone has, or
    /// more than one.
    pub fn settle(&self) -> Result<(Places, usize, Directed)> {
        // Whether it goes on is in what is heard.
        let _ = self.tell.send(Ask::Settle);
        let end = self.hear.recv()??;
        Ok((end.places, end.lost_or_doubled, end.directed))
    }
}

impl Programs {
    fn start(scenario: &Scenario) -> Result<Self> {
        let folder = tempfile::tempdir()?;
        let director_at = free_address()?;
        let rules: Value = serde_json::from_str(&scenario.rules)?;
        let world = json!({ "director": director_at, "rules": rules });
        for (name, text) in [
            (FILE, world.to_string()),
            (SECRET_FILE, SECRET.to_owned()),
            (LEVEL, level(scenario).to_string()),
        ] {
            virtual_fs::write_file(&folder.path().join(name), text.as_bytes())?;
        }
        let mut programs = Self {
            scenario: scenario.clone(),
            description: serde_json::to_string(scenario)?,
            folder,
            metrics_at: free_address()?,
            director: None,
            servers: HashMap::new(),
            random: Random::new(11),
            found: Directed::default(),
            gone: HashMap::new(),
            without: Vec::new(),
            counted: (0.0, 0.0),
            last: (0.0, 0.0),
        };
        programs.start_director()?;
        for _ in 0..scenario.servers {
            programs.start_server()?;
        }
        Ok(programs)
    }

    /// A program of the world, with the command line of a real one.
    fn program(&self, own: &[&str]) -> Result<Child> {
        let at = |name: &str| self.folder.path().join(name).display().to_string();
        let (zones, secret, world) = (at(FILE), at(SECRET_FILE), at("{zone}.db"));
        let rate = self.scenario.rate.to_string();
        let shared = [
            "program",
            &self.description,
            "--",
            "--content",
            &at(""),
            "--zones",
            &zones,
            "--zone-secret-file",
            &secret,
            "--world",
            &world,
            "--level",
            LEVEL,
            "--tick-rate",
            &rate,
        ];
        Child::start(&[&shared, own].concat())
    }

    fn start_director(&mut self) -> Result<()> {
        self.director = Some(self.program(&["--director", "--metrics", &self.metrics_at])?);
        self.counted.0 += self.last.0;
        self.counted.1 += self.last.1;
        self.last = (0.0, 0.0);
        Ok(())
    }

    fn start_server(&mut self) -> Result<()> {
        let address = free_address()?;
        let server = self.program(&["--host", &address])?;
        self.servers.insert(address, server);
        Ok(())
    }

    /// Empty while there is no director.
    fn numbers(&self) -> Numbers {
        let ask = || -> std::io::Result<String> {
            let mut asks = TcpStream::connect(&self.metrics_at)?;
            asks.set_read_timeout(Some(Duration::from_secs(5)))?;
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

    fn run(&mut self, asks: &Receiver<Ask>) -> Result<End> {
        let mut next_kill = None;
        let pause = Duration::from_secs_f64(self.scenario.kill_every.max(0.0));
        loop {
            match asks.recv_timeout(LOOK_EVERY) {
                Ok(Ask::Kill) if !pause.is_zero() => next_kill = Some(Instant::now() + pause),
                Ok(Ask::Kill) | Err(RecvTimeoutError::Timeout) => {}
                Ok(Ask::Settle) => break,
                Err(RecvTimeoutError::Disconnected) => return Err("the tool ended".into()),
            }
            let numbers = self.look();
            if next_kill.is_some_and(|at| at <= Instant::now()) {
                next_kill = Some(Instant::now() + pause);
                self.kill_one(&numbers)?;
            }
        }
        self.settle()
    }

    /// Ask the director how the zones do, and keep what the report has of it.
    fn look(&mut self) -> Numbers {
        let numbers = self.numbers();
        let up = with_zones(&numbers);
        let number = |name: &str| numbers.get(name).copied();
        if let Some(zones) = number("pulsar_zones") {
            self.found.most_zones = self.found.most_zones.max(zones as usize);
            self.found.zones_at_end = zones as usize;
            // All of them have a server: those who ended were replaced.
            if up.len() == zones as usize {
                let replaced: Vec<String> = self
                    .gone
                    .keys()
                    .filter(|address| !up.contains(address))
                    .cloned()
                    .collect();
                for address in replaced {
                    if let Some(since) = self.gone.remove(&address) {
                        self.without.push(since.elapsed().as_secs_f64() * 1e3);
                    }
                }
            }
        }
        let count = |name: &str| number(name).unwrap_or(0.0);
        self.last.0 = self.last.0.max(count("pulsar_zone_splits_total"));
        self.last.1 = self.last.1.max(count("pulsar_zone_merges_total"));
        for (name, load) in &numbers {
            if name.starts_with("pulsar_zone_load") {
                self.found.load_max = self.found.load_max.max(*load);
            }
        }
        numbers
    }

    /// Kill a server that has a zone, and start another.
    fn kill_one(&mut self, numbers: &Numbers) -> Result<()> {
        let up = with_zones(numbers);
        let index = (self.random.next() * up.len() as f64) as usize;
        let Some(address) = up.get(index) else {
            // The director does not know yet: the next time.
            return Ok(());
        };
        if self.servers.remove(address).is_none() {
            return Ok(());
        }
        self.gone.insert(address.clone(), Instant::now());
        self.found.killed += 1;
        self.start_server()?;
        if self.found.killed % DIRECTOR_TOO == 0 {
            // The old one ends before the new one starts: they have one address.
            self.director = None;
            self.start_director()?;
            self.found.directors_killed += 1;
        }
        Ok(())
    }

    /// Let everything stand, and wait until each object is in one zone.
    fn settle(&mut self) -> Result<End> {
        for server in self.servers.values_mut() {
            server.tell(&Command::Stand)?;
        }
        let begun = Instant::now();
        let mut before: Option<Places> = None;
        let mut round = 0;
        loop {
            round += 1;
            std::thread::sleep(SETTLE);
            let numbers = self.look();
            let mut places = Places::new();
            for address in with_zones(&numbers) {
                let Some(server) = self.servers.get_mut(&address) else {
                    continue;
                };
                server.tell(&Command::Places(round))?;
                // One that gave its zone away meanwhile has nothing to say, and
                // the next round finds it all elsewhere.
                while let Some((of, there)) = server.hear_within::<(u32, Places)>(ANSWER)? {
                    if of < round {
                        continue;
                    }
                    places.extend(there);
                    break;
                }
            }
            places.sort_by(|(one, _), (other, _)| one.cmp(other));
            let ids = places.iter().map(|(id, _)| id.as_str());
            let wrong = lost_or_doubled(self.scenario.everything(), ids);
            let rests = before.as_ref() == Some(&places);
            if (wrong.is_empty() && rests) || begun.elapsed() > REST {
                wrong
                    .iter()
                    .take(8)
                    .for_each(|wrong| eprintln!("  {wrong}"));
                self.found.splits = self.counted.0 + self.last.0;
                self.found.merges = self.counted.1 + self.last.1;
                self.without.extend(
                    self.gone
                        .values()
                        .map(|since| since.elapsed().as_secs_f64() * 1e3),
                );
                self.found.without_p50 = crate::scenario::percentile(&mut self.without, 0.5);
                self.found.without_max = crate::scenario::percentile(&mut self.without, 1.0);
                return Ok(End {
                    places,
                    lost_or_doubled: wrong.len(),
                    directed: self.found.clone(),
                });
            }
            before = Some(places);
        }
    }
}

/// The addresses of the servers that have a zone.
fn with_zones(numbers: &Numbers) -> Vec<String> {
    let up = numbers.iter().filter(|(_, value)| **value == 1.0);
    let up = up.filter_map(|(name, _)| {
        let (_, server) = name
            .strip_prefix("pulsar_zone_up")?
            .split_once("server=\"")?;
        Some(server.trim_end_matches("\"}").to_owned())
    });
    up.collect()
}

/// One program of the world. What a server is told comes while it has a zone,
/// or waits until it has one.
pub fn run(scenario: &str, arguments: &[String]) -> Result<()> {
    let scenario: Scenario = serde_json::from_str(scenario)?;
    let options = ServerOptions::from_args(arguments.iter().cloned())?;
    let (forward, told) = channel();
    std::thread::spawn(move || {
        for command in commands::<Command>() {
            // It goes on only if the game does.
            let _ = forward.send(command);
        }
        // The tool is gone, and a server that waits for a zone would stay.
        std::process::exit(0);
    });
    let seconds = 1.0 / f64::from(scenario.rate);
    let things: RefCell<Option<Things>> = RefCell::new(None);
    let stands = std::cell::Cell::new(false);
    let content = options.content.clone().ok_or("no --content")?;
    let setup = |game: &mut TickLoop| {
        game.enable_scripting(&content);
        // Another game: what it has is what it finds.
        *things.borrow_mut() = Some(Things::new(scenario.clone()));
        if scenario.npcs {
            npcs::build(&mut game.scene_store.write_traced().world);
        }
        configure(&scenario).map_err(|error| error.to_string())
    };
    let play = |game: &mut TickLoop| {
        let mut things = things.borrow_mut();
        let Some(things) = things.as_mut() else {
            return;
        };
        for command in told.try_iter() {
            match command {
                Command::Stand => stands.set(true),
                Command::Places(round) => {
                    things.look(game);
                    if let Err(error) = say(&(round, things.places(game))) {
                        eprintln!("places: {error}");
                    }
                }
            }
        }
        if stands.get() {
            if scenario.npcs {
                npcs::stop(&mut game.scene_store.write_traced().world);
            }
            return;
        }
        let objects = things.objects.len() as u64;
        std::thread::sleep(Duration::from_micros(scenario.work * objects));
        if let Err(error) = things.step(game, seconds) {
            eprintln!("objects: {error}");
        }
    };
    serve(options, setup, play)?;
    Ok(())
}
