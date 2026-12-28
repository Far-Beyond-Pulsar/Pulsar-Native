//! What is one and the same in every zone
//! ([`replication::SharedStateRegistration`]): each server tells the others
//! what it has of it when that changed, and all of it to one it meets.
//!
//! The layers of the level are such a state: what one server sets a layer to, it
//! is everywhere. A store keeps what they are set to, and not since when. When
//! all servers begin anew and their stores differ, a layer is on if one of them
//! has it on, or else ready if one has it ready, also when that store is the
//! oldest.
//!
//! **Limit.** A server that has not heard the others since it began, or since
//! it was cut off, may set a layer with a lower number than theirs. When they
//! meet, the others' older setting holds.

use std::collections::{BTreeMap, BTreeSet};

use engine_backend::scene::level_streaming::layers;
use pulsar_class::replication::{shared_states, SharedStateRegistration};
use pulsar_scenedb::World;

use crate::zones::moves::Word;
use crate::zones::Zone;

pulsar_plugins::inventory::submit! {
    SharedStateRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "level.layers",
        class: None,
        now: layers::told,
        hear: layers::hear,
    }
}

/// Whether every server has its own object with a component of this class.
pub(super) fn is_on_every_server(class: &str) -> bool {
    shared_states().any(|state| state.class == Some(class))
}

/// What one server has told of what all share, and whom it tells.
#[derive(Default)]
pub(super) struct Shared {
    /// What was told last, by the name of the state.
    told: BTreeMap<&'static str, Vec<u8>>,
    /// The zones whose servers are there and know who this one is.
    met: BTreeSet<Zone>,
}

impl Shared {
    /// Another server said this. Words that are about something else are
    /// skipped, but its greeting is answered with all that was told.
    pub fn hear(
        &mut self,
        from: Zone,
        word: &Word,
        world: &World,
        mut say: impl FnMut(Zone, Word),
    ) {
        match word {
            Word::Hello { .. } => {
                self.met.insert(from);
                for (state, bytes) in &self.told {
                    say(from, word_of(state, bytes));
                }
            }
            Word::Shared { state, bytes } => {
                // A server with another set of plugins may tell of more.
                let Some(known) = shared_states().find(|known| known.name == state) else {
                    return;
                };
                if let Err(why) = (known.hear)(world, bytes) {
                    tracing::warn!(state, "Another zone told of it what nobody can read: {why}");
                }
            }
            Word::Parcel { .. } | Word::Kept { .. } => {}
        }
    }

    /// The server of `zone` is gone. It is told everything when it greets again.
    pub fn lost(&mut self, zone: Zone) {
        self.met.remove(&zone);
    }

    /// Tell the others what is not as it was at the last call.
    pub fn tell(&mut self, world: &World, mut say: impl FnMut(Zone, Word)) {
        for state in shared_states() {
            let Some(now) = (state.now)(world) else {
                continue;
            };
            if self.told.get(state.name) == Some(&now) {
                continue;
            }
            for zone in &self.met {
                say(*zone, word_of(state.name, &now));
            }
            self.told.insert(state.name, now);
        }
    }
}

fn word_of(state: &str, bytes: &[u8]) -> Word {
    Word::Shared {
        state: state.to_owned(),
        bytes: bytes.to_vec(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_backend::scene::level_streaming::layers::LayerState;

    struct Server {
        zone: Zone,
        world: World,
        shared: Shared,
        /// What waits for it.
        post: Vec<(Zone, Word)>,
    }

    fn server(zone: u16, saved: &[(&str, bool)]) -> Server {
        let world = World::new();
        let level = ["east".to_owned(), "west".to_owned()];
        let saved = saved
            .iter()
            .map(|(layer, on)| (layer.to_string(), (*on).into()));
        layers::begin(&world, &level, &serde_json::Value::Null, saved.collect());
        Server {
            zone: Zone(zone),
            world,
            shared: Shared::default(),
            post: Vec::new(),
        }
    }

    fn hello() -> Word {
        Word::Hello {
            ground: String::new(),
            life: 1,
            yours: 1,
            kept: 0,
        }
    }

    /// Everyone is told, and hears, until nothing is on its way.
    fn settle(servers: &mut [Server]) {
        loop {
            let mut sent = Vec::new();
            for server in servers.iter_mut() {
                let from = server.zone;
                let mut say = |to, word| sent.push((to, from, word));
                server.shared.tell(&server.world, &mut say);
                for (zone, word) in std::mem::take(&mut server.post) {
                    server.shared.hear(zone, &word, &server.world, &mut say);
                }
            }
            if sent.is_empty() {
                return;
            }
            for (to, from, word) in sent {
                let to = servers.iter_mut().find(|server| server.zone == to);
                to.unwrap().post.push((from, word));
            }
        }
    }

    fn meet(servers: &mut [Server], a: usize, b: usize) {
        let (from_a, from_b) = (servers[a].zone, servers[b].zone);
        servers[a].post.push((from_b, hello()));
        servers[b].post.push((from_a, hello()));
    }

    fn on(servers: &[Server], layer: &str) -> Vec<bool> {
        let of = |server: &Server| layers::is_on(&server.world, layer);
        servers.iter().map(of).collect()
    }

    #[test]
    fn what_was_set_last_holds_everywhere() {
        let mut servers: Vec<Server> = (0..3).map(|zone| server(zone, &[])).collect();
        for (a, b) in [(0, 1), (1, 2), (0, 2)] {
            meet(&mut servers, a, b);
        }
        settle(&mut servers);
        layers::set_on(&servers[2].world, "east", false);
        settle(&mut servers);
        assert_eq!(on(&servers, "east"), [false; 3]);
        layers::set_on(&servers[0].world, "east", true);
        settle(&mut servers);
        assert_eq!(on(&servers, "east"), [true; 3]);

        // Loaded and not in the world is a setting like the others.
        layers::set(&servers[1].world, "east", LayerState::Ready);
        settle(&mut servers);
        for server in &servers {
            let east = layers::state(&server.world, "east");
            assert_eq!(east, Some(LayerState::Ready));
        }

        // Two set one at the same time: all agree.
        layers::set_on(&servers[0].world, "west", false);
        settle(&mut servers);
        layers::set_on(&servers[0].world, "west", true);
        layers::set_on(&servers[1].world, "east", false);
        layers::set_on(&servers[2].world, "east", true);
        settle(&mut servers);
        assert_eq!(on(&servers, "west"), [true; 3]);
        let east = on(&servers, "east");
        assert!(east.iter().all(|on| *on == east[0]), "{east:?}");
    }

    #[test]
    fn a_server_that_was_away_learns_what_it_missed() {
        let mut servers = vec![server(0, &[]), server(1, &[])];
        meet(&mut servers, 0, 1);
        settle(&mut servers);
        for on in [false, true, false] {
            layers::set_on(&servers[0].world, "east", on);
            settle(&mut servers);
        }
        // It ends, and begins anew from a store that has an older setting.
        servers[1] = server(1, &[("east", true)]);
        servers[0].shared.lost(Zone(1));
        layers::set_on(&servers[0].world, "west", false);
        settle(&mut servers);
        meet(&mut servers, 0, 1);
        settle(&mut servers);
        assert_eq!(on(&servers, "east"), [false; 2]);
        assert_eq!(on(&servers, "west"), [false; 2]);

        // And what only its store had is not forgotten.
        let mut servers = vec![server(0, &[]), server(1, &[("west", false)])];
        meet(&mut servers, 0, 1);
        settle(&mut servers);
        assert_eq!(on(&servers, "west"), [false; 2]);
    }
}
