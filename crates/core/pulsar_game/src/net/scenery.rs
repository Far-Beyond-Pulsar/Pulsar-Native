//! What play changed in the scenery of a level that streams, on its way to the
//! players. What a designer replicates goes its own way ([`super::capture`]).
//! The rest of the level each machine has by itself, so only what is not as the
//! level has it is told: of each unit the newest, and only to those near it.
//!
//! It travels as a state ([`super::states`]) that belongs to no plugin. In a
//! world in zones nobody is told: each server has its own scenery there.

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
    /// It was logged that something is too long to be told.
    said_too_long: bool,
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
        let replicated: std::collections::HashSet<&str> = (self.objects.values())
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
            if bytes.len() > LONGEST {
                if !std::mem::replace(&mut self.scenery.said_too_long, true) {
                    tracing::warn!(
                        "Players do not see what play changed in {} and what is under it: it is \
                         {} bytes, and at most {LONGEST} can be sent",
                        told.unit,
                        bytes.len()
                    );
                }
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
