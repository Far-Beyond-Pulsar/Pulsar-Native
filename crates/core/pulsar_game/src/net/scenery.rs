//! What play changed in the scenery of a level that streams, on its way to the
//! players. What a designer replicates goes its own way ([`super::capture`]).
//! The rest of the level each machine has by itself, so only what is not as the
//! level has it is told: of each unit the newest, and only to those near it.
//!
//! It travels as a state ([`super::states`]) that belongs to no plugin. In a
//! world in zones nobody is told: each server has its own scenery there.

use std::collections::HashSet;

use engine_backend::scene::level_streaming::{LevelStreaming, UnitNow};
use serde::{Deserialize, Serialize};

use super::server::Server;
use super::states::{Near, Piece};
use crate::tick::TickLoop;

/// The name of the state.
pub(super) const SCENERY: &str = "pulsar.scenery";

/// How often it is looked at, in microseconds. Scenery is not followed in its
/// movement: what moves all the time is to be replicated.
const EVERY_US: u64 = 500_000;

/// How many units are looked at in one go. Each may be compared with the level.
/// While there are more, as after a player joined a long game, the next send
/// goes on.
const AT_ONCE: usize = 32;

/// The longest piece: a message has to hold it, and with it what it is of.
const LONGEST: usize = pulsar_net::reliable::MAX_MESSAGE - 1024;

/// What the players are to be told next.
#[derive(Default)]
pub(super) struct Told {
    next_us: u64,
    pub news: Vec<(Piece, Near)>,
    /// The units it was logged of that they are too long to be told.
    too_long: HashSet<String>,
}

impl Told {
    /// Whether the `length` bytes of `unit` can be sent; once per unit, it is
    /// logged that they cannot.
    fn fits(&mut self, unit: &str, length: usize) -> bool {
        let fits = length <= LONGEST;
        if !fits && self.too_long.insert(unit.to_owned()) {
            tracing::warn!(
                "What play changed in {unit} and what is under it is {length} bytes, and at most \
                 {LONGEST} can be sent: players keep what they were last told of it, or what \
                 their level has"
            );
        }
        fits
    }
}

/// What is told of a unit.
#[derive(Serialize, Deserialize)]
struct Unit {
    unit: String,
    now: Option<UnitNow>,
}

impl Server {
    /// Read what became of the scenery, for the next publication.
    pub(super) fn look_at_scenery(&mut self, game: &mut TickLoop, now: u64) {
        self.has_players = self.counts().0 > 0;
        if self.zone || !self.has_players {
            return;
        }
        // Who is the first to come, or comes to a new level, knows nothing yet.
        let anew = !self.told_states;
        if !anew && now < self.scenery.next_us {
            return;
        }
        profiling::profile_scope!("net::look_at_scenery");
        self.scenery.news.clear();
        let replicated: HashSet<&str> = (self.objects.values())
            .map(|it| it.stable_id.as_str())
            .collect();
        let shared = game.share_scenery(anew, AT_ONCE, &|id| replicated.contains(id));
        let has_more = game.level_streaming();
        let has_more = has_more.is_some_and(LevelStreaming::has_more_to_share);
        self.scenery.next_us = if has_more { now } else { now + EVERY_US };
        for unit in shared {
            let key = key_of(&unit.unit);
            let told = Unit {
                unit: unit.unit,
                now: unit.now,
            };
            let bytes = match serde_json::to_vec(&told) {
                Ok(json) => crate::save::keep::pack(json),
                Err(error) => {
                    tracing::error!(unit = told.unit, "Scenery cannot be told of: {error}");
                    continue;
                }
            };
            if !self.scenery.fits(&told.unit, bytes.len()) {
                continue;
            }
            let piece = Piece {
                state: SCENERY.to_owned(),
                key,
                bytes,
            };
            self.scenery.news.push((piece, unit.near));
        }
    }
}

impl TickLoop {
    /// Take in what the server said of the scenery. `false`: not yet.
    pub(super) fn hear_scenery(&mut self, piece: &Piece) -> bool {
        let told = crate::save::keep::unpack::<Unit>(SCENERY, &piece.bytes);
        let done = told.map_err(|error| error.to_string()).and_then(|told| {
            self.mirror_scenery(&told.unit, told.now.as_ref())
                .map_err(|error| format!("{}: {error}", told.unit))
        });
        done.unwrap_or_else(|error| {
            tracing::warn!("Scenery is not as it is on the server: {error}");
            true
        })
    }
}

/// The same on every machine and in every version.
fn key_of(unit: &str) -> u64 {
    twox_hash::XxHash3_128::oneshot(unit.as_bytes()) as u64
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Log {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn each_unit_too_long_to_be_told_is_logged_once() {
        let log = Log::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        let mut told = Told::default();
        tracing::subscriber::with_default(subscriber, || {
            assert!(told.fits("small", LONGEST));
            for unit in ["gate", "gate", "wall", "gate", "wall"] {
                assert!(!told.fits(unit, LONGEST + 1));
            }
        });
        let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
        let lines: Vec<&str> = log.lines().collect();
        assert_eq!(lines.len(), 2, "{log}");
        assert!(
            lines[0].contains("gate") && lines[1].contains("wall"),
            "{log}"
        );
    }
}
