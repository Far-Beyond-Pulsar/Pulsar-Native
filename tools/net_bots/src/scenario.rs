//! What one case loads the server with.

use clap::Args;
use pulsar_net::link_sim::LinkQuality;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::time::Duration;

/// The relevance radius and the exit margin of the project settings.
pub const RADIUS: f64 = 150.0;
pub const MARGIN: f64 = 20.0;
/// The cell size of the project settings.
pub const CELL: f64 = 50.0;
/// Fastest walk of a player or an object, in metres a second and axis.
pub const SPEED: f64 = 5.0;
/// How much closer everyone is where the crowd is: with 1, a tenth of the
/// people are in the hundredth part of the world by its corner.
const CROWDED: f64 = 1.0;
/// How wide a hotspot is, as a part of the world's side.
const HOTSPOT: f64 = 0.2;
/// A game's, at 60 Hz.
const FRAME: Duration = Duration::from_micros(16_667);
/// How long a narrow link lets a datagram wait: a home router's.
const LINK_QUEUE: Duration = Duration::from_millis(400);

#[derive(Clone, Debug, Args, Serialize, Deserialize)]
pub struct Scenario {
    #[arg(skip)]
    pub bots: usize,
    /// Replicated objects in the world.
    #[arg(long, default_value_t = 1000)]
    pub objects: usize,
    /// The objects are NPCs that think, among houses and the players they see.
    #[arg(long)]
    pub npcs: bool,
    /// Servers that share the world, each with a zone of it, behind a gateway
    /// that has the players; 0: one server has it all.
    #[arg(long, default_value_t = 0)]
    pub zones: usize,
    /// A director splits and joins the zones as the load is, on this many
    /// servers; 0: none does.
    #[arg(long, default_value_t = 0, conflicts_with = "zones")]
    pub servers: usize,
    /// The gateways of a world with a director.
    #[arg(long, default_value_t = 1)]
    pub gateways: usize,
    /// The director's rules, as in the file of the world (JSON).
    #[arg(long, default_value = "{}")]
    pub rules: String,
    /// A server is killed and started again this often while it is measured,
    /// in seconds, and the director every fifth time; 0: none is.
    #[arg(long, default_value_t = 0.0)]
    pub kill_every: f64,
    /// What each object takes of a server's tick besides, in microseconds, as
    /// its scripts would. It is waited for and not worked: the players need the
    /// cores. With `servers`.
    #[arg(long, default_value_t = 0)]
    pub work: u64,
    /// Everyone goes to one corner of the world and to the one across once in
    /// this many seconds; 0: they stay spread. With `servers` or `zones`.
    #[arg(long, default_value_t = 0.0)]
    pub day: f64,
    /// Everyone crowds together across the first cut between two zones, with
    /// this many percent of them on its lower side; 0: they stay spread. With
    /// `zones`.
    #[arg(long, default_value_t = 0, requires = "zones", value_parser = clap::value_parser!(u8).range(0..=100), conflicts_with = "day")]
    pub hotspot: u8,
    /// How many of the objects move, in percent.
    #[arg(long, default_value_t = 100)]
    pub moving: usize,
    /// Objects within a player's relevance radius, on average; decides the
    /// size of the world.
    #[arg(long, default_value_t = 100)]
    pub in_sight: usize,
    /// Datagrams lost, in percent, each way.
    #[arg(long, default_value_t = 5.0)]
    pub loss: f64,
    /// Delay each way, in milliseconds.
    #[arg(long, default_value_t = 40)]
    pub latency: u64,
    /// More delay, at most, each way, in milliseconds.
    #[arg(long, default_value_t = 10)]
    pub jitter: u64,
    /// The narrowest part of each player's link, in kB a second each way; 0:
    /// there is none.
    #[arg(long, default_value_t = 0)]
    pub link_kb: u64,
    /// Fake joins that reach the server each second.
    #[arg(long, default_value_t = 0)]
    pub flood: u32,
    /// Objects destroyed and replaced each second.
    #[arg(long, default_value_t = 10.0)]
    pub respawns: f64,
    /// Players who leave and join again each second.
    #[arg(long, default_value_t = 1.0)]
    pub rejoins: f64,
    /// Simulation and send rate, in hertz.
    #[arg(long, default_value_t = 30)]
    pub rate: u32,
    /// How long to measure, in seconds.
    #[arg(long, default_value_t = 20.0)]
    pub seconds: f64,
    /// How long everything runs before that, in seconds.
    #[arg(long, default_value_t = 3.0)]
    pub warmup: f64,
    /// Threads the players run on.
    #[arg(long, default_value_t = 2)]
    pub player_threads: usize,
}

impl Scenario {
    /// The side of the square world.
    pub fn side(&self) -> f64 {
        let in_sight = self.in_sight.max(1) as f64;
        (self.objects as f64 * std::f64::consts::PI * RADIUS * RADIUS / in_sight).sqrt()
    }

    pub fn link(&self) -> LinkQuality {
        LinkQuality {
            loss: self.loss / 100.0,
            latency: Duration::from_millis(self.latency),
            jitter: Duration::from_millis(self.jitter),
            bytes_per_s: self.link_kb * 1000,
            queue: LINK_QUEUE,
        }
    }

    /// How often a player's connection is polled: once a frame, or with few
    /// sends a few times for each, so that more players fit on the machine.
    pub fn frame(&self) -> Duration {
        FRAME.max(Duration::from_secs_f64(0.25 / f64::from(self.rate.max(1))))
    }

    pub fn crowd(&self) -> Crowd {
        Crowd {
            day: self.day,
            hotspot: f64::from(self.hotspot) / 100.0,
            side: self.side(),
        }
    }

    /// Replicated objects at any time. Among NPCs somebody walks for each
    /// player, for them to see.
    pub fn everything(&self) -> usize {
        self.objects + if self.npcs { self.bots } else { 0 }
    }

    /// How many of [`Self::everything`] this tool moves, the first ones.
    pub fn movers(&self) -> usize {
        match self.npcs {
            true => self.bots,
            false => self.objects * self.moving.min(100) / 100,
        }
    }

    /// The id of an object that this tool moves, or does not.
    pub fn id(&self, number: usize, moves: bool) -> String {
        let kind = match (moves, self.npcs) {
            (true, _) => "mover",
            (_, true) => "npc",
            _ => "still",
        };
        format!("{kind}{number}")
    }
}

impl fmt::Display for Scenario {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} players, {} {} ({}% moving, about {} in sight), {}% loss, {} to {} ms each way",
            self.bots,
            self.objects,
            if self.npcs { "NPCs" } else { "objects" },
            self.moving,
            self.in_sight,
            self.loss,
            self.latency,
            self.latency + self.jitter
        )?;
        if self.zones > 0 {
            write!(f, ", {} zones", self.zones)?;
        }
        if self.hotspot > 0 {
            write!(f, ", {}% of a hotspot below the cut", self.hotspot)?;
        }
        if self.servers > 0 {
            write!(f, ", {} servers and a director", self.servers)?;
        }
        if self.work > 0 {
            write!(f, ", {} us of a tick for each object", self.work)?;
        }
        if self.kill_every > 0.0 {
            write!(f, ", one killed every {} s", self.kill_every)?;
        }
        if self.link_kb > 0 {
            write!(f, ", {} kB/s a player", self.link_kb)?;
        }
        if self.flood > 0 {
            write!(f, ", {} fake joins a second", self.flood)?;
        }
        Ok(())
    }
}

/// A repeatable stream of numbers from 0 to 1.
pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// Something walking about the world, turning at its edges.
#[derive(Clone, Debug)]
pub struct Walker {
    pub position: [f64; 3],
    velocity: [f64; 2],
}

impl Walker {
    pub fn new(random: &mut Random, side: f64, moves: bool) -> Self {
        let speed = if moves { SPEED } else { 0.0 };
        Self {
            position: [random.next() * side, 0.0, random.next() * side],
            velocity: [
                (random.next() * 2.0 - 1.0) * speed,
                (random.next() * 2.0 - 1.0) * speed,
            ],
        }
    }

    pub fn walk(&mut self, seconds: f64, side: f64) {
        for (axis, velocity) in [0, 2].into_iter().zip(&mut self.velocity) {
            let next = self.position[axis] + *velocity * seconds;
            if !(0.0..=side).contains(&next) {
                *velocity = -*velocity;
            }
            self.position[axis] = next.clamp(0.0, side);
        }
    }
}

/// Where everyone is drawn to in the course of a day.
#[derive(Clone, Copy, Debug)]
pub struct Crowd {
    day: f64,
    /// The share of a hotspot's crowd that is below the cut; 0: there is none.
    hotspot: f64,
    side: f64,
}

impl Crowd {
    /// Where someone is who would be at `place` if there were no crowd.
    pub fn moves(self, place: [f64; 3], time: f64) -> [f64; 3] {
        if self.hotspot > 0.0 {
            // The first cut is half way along x. The crowd is a part of the
            // world as wide as `HOTSPOT` of it, laid across that cut.
            let width = self.side * HOTSPOT;
            let x = self.side / 2.0 + (place[0] / self.side - self.hotspot) * width;
            let z = self.side / 2.0 + (place[2] / self.side - 0.5) * width;
            return [x, place[1], z];
        }
        if self.day <= 0.0 {
            return place;
        }
        let tide = (time / self.day * std::f64::consts::TAU).sin();
        let draw = |at: f64| {
            let share = (at / self.side).clamp(0.0, 1.0);
            let far = |share: f64| share.powf(1.0 + tide.abs() * CROWDED);
            let share = if tide > 0.0 {
                far(share)
            } else {
                1.0 - far(1.0 - share)
            };
            share * self.side
        };
        [draw(place[0]), place[1], draw(place[2])]
    }
}

/// How many of something that happens `rate` times a second are due.
pub struct Every {
    rate: f64,
    owed: f64,
}

impl Every {
    pub fn new(rate: f64) -> Self {
        Self { rate, owed: 0.0 }
    }

    pub fn due(&mut self, seconds: f64) -> usize {
        self.owed += self.rate * seconds;
        let due = self.owed.floor();
        self.owed -= due;
        due as usize
    }
}

/// The value below which `share` (0 to 1) of `values` lie. Sorts them.
pub fn percentile(values: &mut [f64], share: f64) -> f64 {
    values.sort_by(f64::total_cmp);
    let last = values.len().saturating_sub(1);
    values
        .get((last as f64 * share).round() as usize)
        .copied()
        .unwrap_or(0.0)
}
