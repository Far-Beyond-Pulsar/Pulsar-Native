//! The players' process: many [`Bot`]s on a few threads, each behind a bad
//! link of its own.

use pulsar_game::net::{Bot, Seen};
use pulsar_net::game::{bind, Client};
use pulsar_net::link_sim::LinkSim;
use pulsar_net::player::PlayerKey;
use pulsar_net::udp::Datagrams;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::children::{commands, say};
use crate::scenario::{percentile, Every, Random, Scenario, Walker, CELL, MARGIN, RADIUS};
use crate::things::now;
use crate::{Result, JOIN_DEADLINE};

const TIMEOUT_US: u64 = 10_000_000;
/// How long a player who quits is kept, so that the goodbye crosses the link.
const GOODBYE: Duration = Duration::from_secs(1);
const AGES_EVERY: Duration = Duration::from_millis(500);
const COMPARE_EVERY: Duration = Duration::from_millis(100);
/// How many wrong objects a thread tells of.
const EXAMPLES: usize = 8;
/// Players of a thread whose objects are looked at for how old they are.
const SAMPLED: usize = 250;
/// How long the players get to end with the server's state.
const COMPARE_DEADLINE: Duration = Duration::from_secs(15);
/// The position step of the project settings, and rounding.
const STEP: f64 = 0.0021;

type Objects = Vec<(String, [f64; 3])>;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Command {
    /// Measure for the scenario's time.
    Measure,
    /// Stop walking, leaving and joining.
    Stand,
    /// Wait until every player has the server's objects, now at rest.
    Compare { objects: Objects },
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Said {
    Joined {
        joined: usize,
        /// Until the last of them was in.
        join_ms: f64,
    },
    Measured(Measured),
    Compared(Compared),
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Measured {
    /// Datagrams that reached the players' sockets, before the simulated loss.
    pub arrived: u64,
    /// How many sends a moving object is behind the newest one seen.
    pub behind_p50: f64,
    pub behind_p99: f64,
    /// Objects a player has, on average.
    pub objects: f64,
    /// Milliseconds a player who came back took to join.
    pub rejoin_p50: f64,
    pub rejoin_max: f64,
    pub rejoined: usize,
    /// The longest the players' own process was late with a frame, in
    /// milliseconds: what is measured above has it in it.
    pub late_max: f64,
}

/// Counted over every player.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Compared {
    /// Milliseconds until nothing was wrong, or until the wait was over.
    pub settled_ms: f64,
    pub compared: usize,
    /// In range, but the player does not have it.
    pub missing: usize,
    /// Somewhere else than on the server.
    pub misplaced: usize,
    /// Gone from the server or out of range, but the player has it.
    pub extra: usize,
    /// Connections that broke, in the whole case.
    pub lost: usize,
    /// Joins that got no answer in time, in the whole case.
    pub unanswered: usize,
    /// Players without a connection at the end.
    pub absent: usize,
    /// Some of what was wrong, in words.
    pub examples: Vec<String>,
}

impl Compared {
    fn wrong(&self) -> usize {
        self.missing + self.misplaced + self.extra + self.absent
    }
}

/// A socket that counts what arrives.
struct Counted {
    socket: UdpSocket,
    arrived: Arc<AtomicU64>,
}

impl Datagrams for Counted {
    fn send_to(&mut self, buf: &[u8], to: SocketAddr) -> io::Result<usize> {
        self.socket.send_to(buf, to)
    }

    fn recv_from(&mut self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        let received = self.socket.recv_from(buf)?;
        self.arrived.fetch_add(1, Relaxed);
        Ok(received)
    }
}

struct Player {
    bot: Bot,
    walker: Walker,
    asked: Instant,
    /// How long joining took, once it did.
    joined: Option<Duration>,
}

/// What a group of players says back.
enum Answer {
    Joined {
        joined: usize,
        slowest: Duration,
    },
    Measured {
        ages: Vec<f64>,
        objects: Vec<f64>,
        rejoins: Vec<f64>,
        late: Duration,
    },
    Compared(Compared),
}

/// The players of one thread.
struct Group {
    scenario: Scenario,
    /// The gateways, or the one server.
    servers: Vec<SocketAddr>,
    connected: usize,
    arrived: Arc<AtomicU64>,
    players: Vec<Player>,
    /// Those who said goodbye, and when.
    leaving: Vec<(Bot, Instant)>,
    random: Random,
    clock: Instant,
    rejoins: Every,
    next_rejoin: usize,
    lost: usize,
    unanswered: usize,
    /// The longest that a frame was late.
    late: Duration,
    /// Since when nobody walks.
    stood: Option<f64>,
}

impl Group {
    fn connect(&mut self) -> Result<Bot> {
        let socket = Counted {
            socket: bind(([127, 0, 0, 1], 0).into())?,
            arrived: self.arrived.clone(),
        };
        let seed = (self.random.next() * 1e15) as u64;
        let link = LinkSim::new(socket, self.scenario.link(), seed);
        let server = self.servers[self.connected % self.servers.len()];
        self.connected += 1;
        let client = Client::new(Box::new(link), server, None, TIMEOUT_US)?;
        Ok(Bot::new(client, PlayerKey::new()?.0))
    }

    fn fill(&mut self, count: usize) -> Result<()> {
        for _ in 0..count {
            let walker = Walker::new(&mut self.random, self.scenario.side(), true);
            let bot = self.connect()?;
            self.players.push(Player {
                bot,
                walker,
                asked: Instant::now(),
                joined: None,
            });
        }
        Ok(())
    }

    /// Give a player a new connection. Returns the old one.
    fn reconnect(&mut self, index: usize) -> Result<Bot> {
        let bot = self.connect()?;
        let player = &mut self.players[index];
        player.asked = Instant::now();
        player.joined = None;
        Ok(std::mem::replace(&mut player.bot, bot))
    }

    /// One frame of every player. Returns how long those who got in took.
    fn frame(&mut self) -> Result<Vec<Duration>> {
        let now_us = self.clock.elapsed().as_micros() as u64;
        let frame = self.scenario.frame();
        let (standing, side) = (self.stood.is_some(), self.scenario.side());
        let (crowd, time) = (self.scenario.crowd(), self.stood.unwrap_or_else(now));
        let mut entered = Vec::new();
        let mut broken = Vec::new();
        for (index, player) in self.players.iter_mut().enumerate() {
            if !standing {
                player.walker.walk(frame.as_secs_f64(), side);
            }
            let place = crowd.moves(player.walker.position, time);
            player.bot.look_from(place);
            player.bot.tick(now_us);
            let waited = player.asked.elapsed();
            match (player.bot.joined(), player.joined) {
                (true, None) => {
                    player.joined = Some(waited);
                    entered.push(waited);
                }
                (false, Some(_)) => {
                    self.lost += 1;
                    broken.push(index);
                }
                (false, None) if waited.as_micros() > u128::from(TIMEOUT_US) => {
                    self.unanswered += 1;
                    broken.push(index);
                }
                _ => {}
            }
        }
        self.leaving.retain(|(_, since)| since.elapsed() < GOODBYE);
        for (bot, _) in &mut self.leaving {
            bot.tick(now_us);
        }
        for index in broken {
            self.reconnect(index)?;
        }
        if !standing && !self.players.is_empty() {
            for _ in 0..self.rejoins.due(frame.as_secs_f64()) {
                let index = self.next_rejoin % self.players.len();
                self.next_rejoin += 1;
                let mut old = self.reconnect(index)?;
                old.leave(now_us);
                self.leaving.push((old, Instant::now()));
            }
        }
        Ok(entered)
    }

    /// Run frames, on time, until `done` or the deadline.
    fn play(
        &mut self,
        most: Duration,
        mut each: impl FnMut(&mut Self, Vec<Duration>) -> bool,
    ) -> Result<()> {
        let start = Instant::now();
        let mut due = start;
        while start.elapsed() < most {
            let entered = self.frame()?;
            if each(self, entered) {
                break;
            }
            due += self.scenario.frame();
            match due.checked_duration_since(Instant::now()) {
                Some(wait) => std::thread::sleep(wait),
                None => {
                    self.late = self.late.max(due.elapsed());
                    due = Instant::now();
                }
            }
        }
        Ok(())
    }

    fn join(&mut self) -> Result<Answer> {
        let everyone = self.players.len();
        let mut slowest = Duration::ZERO;
        // Nobody leaves before everybody is in.
        let rejoins = std::mem::replace(&mut self.rejoins, Every::new(0.0));
        self.play(JOIN_DEADLINE, |group, entered| {
            slowest = entered.into_iter().fold(slowest, Duration::max);
            group.players.iter().filter(|p| p.bot.joined()).count() == everyone
        })?;
        self.rejoins = rejoins;
        Ok(Answer::Joined {
            joined: self.players.iter().filter(|p| p.bot.joined()).count(),
            slowest,
        })
    }

    fn measure(&mut self) -> Result<Answer> {
        let (mut ages, mut objects, mut rejoins) = (Vec::new(), Vec::new(), Vec::new());
        let mut sampled = Instant::now();
        self.late = Duration::ZERO;
        let most = Duration::from_secs_f64(self.scenario.seconds);
        self.play(most, |group, entered| {
            rejoins.extend(entered.iter().map(|time| time.as_secs_f64() * 1e3));
            if sampled.elapsed() >= AGES_EVERY {
                sampled = Instant::now();
                group.sample(&mut ages, &mut objects);
            }
            false
        })?;
        Ok(Answer::Measured {
            ages,
            objects,
            rejoins,
            late: self.late,
        })
    }

    /// How far behind the newest send each moving object is, everywhere.
    fn sample(&self, ages: &mut Vec<f64>, objects: &mut Vec<f64>) {
        let ticks = |bot: &Bot| bot.objects().map(|seen| seen.tick).max();
        let newest = self.players.iter().filter_map(|p| ticks(&p.bot)).max();
        let Some(newest) = newest else { return };
        // A few of each age are as good as all.
        let every = self.players.len().div_ceil(SAMPLED).max(1);
        let sampled = self.players.iter().step_by(every);
        for player in sampled.filter(|p| p.bot.joined()) {
            objects.push(player.bot.objects().count() as f64);
            ages.extend(
                player
                    .bot
                    .objects()
                    .filter(|seen| seen.id.starts_with("mover"))
                    .map(|seen| f64::from(newest - seen.tick)),
            );
        }
    }

    fn compare(&mut self, objects: &Objects) -> Result<Answer> {
        let truth = Truth::new(objects);
        let start = Instant::now();
        let mut looked = start;
        let mut pause = COMPARE_EVERY;
        let mut compared = Compared::default();
        self.play(COMPARE_DEADLINE, |group, _| {
            if looked.elapsed() < pause {
                return false;
            }
            let begun = Instant::now();
            compared = Compared::default();
            for (index, player) in group.players.iter().enumerate() {
                compare(index, player, &truth, &mut compared);
            }
            compared.settled_ms = start.elapsed().as_secs_f64() * 1e3;
            looked = Instant::now();
            // Most of the time is for playing on.
            pause = COMPARE_EVERY.max(begun.elapsed() * 5);
            compared.wrong() == 0
        })?;
        compared.lost = self.lost;
        compared.unanswered = self.unanswered;
        Ok(Answer::Compared(compared))
    }

    fn run(mut self, commands: &Receiver<Command>, answers: &Sender<Answer>) -> Result<()> {
        answers.send(self.join()?)?;
        loop {
            // Between commands the players play on.
            let mut command = None;
            self.play(Duration::MAX, |_, _| match commands.try_recv() {
                Ok(next) => {
                    command = Some(next);
                    true
                }
                Err(TryRecvError::Empty) => false,
                Err(TryRecvError::Disconnected) => true,
            })?;
            match command {
                Some(Command::Measure) => answers.send(self.measure()?)?,
                Some(Command::Stand) => self.stood = Some(now()),
                Some(Command::Compare { objects }) => answers.send(self.compare(&objects)?)?,
                None => return Ok(()),
            }
        }
    }
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    let squares = (0..3).map(|i| (a[i] - b[i]).powi(2));
    squares.sum::<f64>().sqrt()
}

/// Where every object is, by id and by where it is.
struct Truth<'a> {
    at: HashMap<&'a str, [f64; 3]>,
    /// In squares as wide as a player sees.
    near: HashMap<[i64; 2], Vec<&'a str>>,
}

fn square(at: [f64; 3]) -> [i64; 2] {
    [at[0], at[2]].map(|along| (along / RADIUS).floor() as i64)
}

impl<'a> Truth<'a> {
    fn new(objects: &'a Objects) -> Self {
        let mut near: HashMap<_, Vec<_>> = HashMap::new();
        for (id, at) in objects {
            near.entry(square(*at)).or_default().push(id.as_str());
        }
        let at = objects.iter().map(|(id, at)| (id.as_str(), *at));
        Self {
            at: at.collect(),
            near,
        }
    }

    /// Those that a player who looks from `view` may see, and some more.
    fn around(&self, view: [f64; 3]) -> impl Iterator<Item = &'a str> + '_ {
        let [x, z] = square(view);
        let squares = (x - 1..=x + 1).flat_map(move |x| (z - 1..=z + 1).map(move |z| [x, z]));
        let there = squares.filter_map(|square| self.near.get(&square));
        there.flatten().copied()
    }
}

/// Add to `result` what `bot` has wrong. A metre around the radius is not
/// judged: there rounding decides. A player gets whole cells, so it may have
/// what is a cell's diagonal past the margin.
fn compare(index: usize, player: &Player, truth: &Truth<'_>, result: &mut Compared) {
    let bot = &player.bot;
    if !bot.joined() {
        result.absent += 1;
        return;
    }
    let view = bot.view();
    let mut mine = HashSet::new();
    let wrong = |result: &mut Compared, what: &str, id: &str, seen: Option<Seen<'_>>| {
        if result.examples.len() < EXAMPLES {
            let at = truth.at.get(id);
            let away = at.map(|at| distance(*at, view));
            let since = player.asked.elapsed();
            result.examples.push(format!(
                "player {index}, asked to join {since:?} ago: {what} {id}, which is at {at:?}, \
                 {away:?} away; seen: {seen:?}"
            ));
        }
    };
    for seen in bot.objects() {
        mine.insert(seen.id);
        let Some(at) = truth.at.get(seen.id) else {
            result.extra += 1;
            wrong(result, "gone", seen.id, Some(seen));
            continue;
        };
        result.compared += 1;
        if (0..3).any(|i| (seen.position[i] - at[i]).abs() > STEP) {
            result.misplaced += 1;
            wrong(result, "misplaced", seen.id, Some(seen));
        }
        if distance(*at, view) > RADIUS + MARGIN + CELL * 2.0 {
            result.extra += 1;
            wrong(result, "too far", seen.id, Some(seen));
        }
    }
    for id in truth.around(view) {
        if distance(truth.at[id], view) < RADIUS - 1.0 && !mine.contains(id) {
            result.compared += 1;
            result.missing += 1;
            wrong(result, "missing", id, None);
        }
    }
}

fn sum(parts: Vec<Answer>, arrived: u64) -> Said {
    let (mut ages, mut objects, mut rejoins) = (Vec::new(), Vec::new(), Vec::new());
    let mut total = Compared::default();
    let (mut everyone, mut last) = (0, Duration::ZERO);
    let mut late = Duration::ZERO;
    let (mut measured, mut compared) = (false, false);
    for part in parts {
        match part {
            Answer::Joined { joined, slowest } => {
                everyone += joined;
                last = last.max(slowest);
            }
            Answer::Measured {
                ages: a,
                objects: o,
                rejoins: r,
                late: l,
            } => {
                late = late.max(l);
                measured = true;
                ages.extend(a);
                objects.extend(o);
                rejoins.extend(r);
            }
            Answer::Compared(part) => {
                compared = true;
                total.settled_ms = total.settled_ms.max(part.settled_ms);
                total.compared += part.compared;
                total.missing += part.missing;
                total.misplaced += part.misplaced;
                total.extra += part.extra;
                total.lost += part.lost;
                total.unanswered += part.unanswered;
                total.absent += part.absent;
                total.examples.extend(part.examples);
            }
        }
    }
    if compared {
        Said::Compared(total)
    } else if measured {
        Said::Measured(Measured {
            arrived,
            behind_p50: percentile(&mut ages, 0.5),
            behind_p99: percentile(&mut ages, 0.99),
            objects: objects.iter().sum::<f64>() / objects.len().max(1) as f64,
            rejoin_p50: percentile(&mut rejoins, 0.5),
            rejoin_max: percentile(&mut rejoins, 1.0),
            rejoined: rejoins.len(),
            late_max: late.as_secs_f64() * 1e3,
        })
    } else {
        Said::Joined {
            joined: everyone,
            join_ms: last.as_secs_f64() * 1e3,
        }
    }
}

/// `servers`: their addresses, with commas between.
pub fn run(scenario: &str, servers: &str) -> Result<()> {
    let scenario: Scenario = serde_json::from_str(scenario)?;
    let servers = servers.split(',').map(str::parse);
    let servers = servers.collect::<std::result::Result<Vec<SocketAddr>, _>>()?;
    let arrived = Arc::new(AtomicU64::new(0));
    let threads = scenario.player_threads.clamp(1, scenario.bots.max(1));
    let (answer, answers) = channel();
    let mut groups = Vec::new();
    for thread in 0..threads {
        let count = scenario.bots / threads + usize::from(thread < scenario.bots % threads);
        let mut group = Group {
            scenario: scenario.clone(),
            servers: servers.clone(),
            connected: thread,
            arrived: arrived.clone(),
            players: Vec::with_capacity(count),
            leaving: Vec::new(),
            random: Random::new(100 + thread as u64),
            clock: Instant::now(),
            rejoins: Every::new(scenario.rejoins / threads as f64),
            next_rejoin: 0,
            lost: 0,
            unanswered: 0,
            late: Duration::ZERO,
            stood: None,
        };
        let (command, commands) = channel();
        let answer = answer.clone();
        std::thread::spawn(move || {
            let result = group
                .fill(count)
                .and_then(|()| group.run(&commands, &answer));
            if let Err(error) = result {
                eprintln!("players: {error}");
                std::process::exit(1);
            }
        });
        groups.push(command);
    }
    let hear = || -> Result<Vec<Answer>> {
        let mut parts = Vec::new();
        for _ in 0..threads {
            parts.push(answers.recv()?);
        }
        Ok(parts)
    };

    say(&sum(hear()?, 0))?;
    for command in commands::<Command>() {
        let before = arrived.load(Relaxed);
        for group in &groups {
            group.send(command.clone())?;
        }
        if !matches!(command, Command::Stand) {
            let parts = hear()?;
            say(&sum(parts, arrived.load(Relaxed) - before))?;
        }
    }
    Ok(())
}
