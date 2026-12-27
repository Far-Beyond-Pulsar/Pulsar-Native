//! What one server sets a layer of the level to, it is in every zone.
//!
//! Each server tells the others of what play set, and all of it to one it
//! meets. What was set last holds: a setting has a number above every one its
//! server knew of, and of two with the same number that of the zone further on
//! in the map. So all servers come to the same, whoever was away.
//!
//! A store keeps the settings without their numbers. After all servers began
//! anew they agree in the same way.

use std::collections::{BTreeMap, BTreeSet};

use engine_backend::scene::level_streaming::layers;
use pulsar_scenedb::World;

use crate::zones::moves::{LayerSet, Word};
use crate::zones::Zone;

#[derive(Default)]
pub(super) struct Layers {
    known: BTreeMap<String, LayerSet>,
    /// The zones whose servers are there and know who this one is.
    met: BTreeSet<Zone>,
    /// What the level began with was read.
    began: bool,
}

impl Layers {
    /// Another server said this; it is no parcel.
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
                for set in self.known.values() {
                    say(from, Word::Layer(set.clone()));
                }
            }
            Word::Layer(set) => {
                let older = |known: &LayerSet| (known.count, known.by) < (set.count, set.by);
                if self.known.get(&set.layer).is_none_or(older) {
                    layers::set(world, &set.layer, set.state);
                    self.known.insert(set.layer.clone(), set.clone());
                }
            }
            Word::Parcel { .. } | Word::Kept { .. } => {}
        }
    }

    pub fn lost(&mut self, zone: Zone) {
        self.met.remove(&zone);
    }

    /// Tell the others what was set here since the last call. Call it before
    /// [`hear`](Self::hear).
    pub fn tell(&mut self, me: Zone, world: &World, mut say: impl FnMut(Zone, Word)) {
        let newest = self.known.values().map(|set| set.count).max();
        // What a level begins with is older than what anyone set since.
        let count = if self.began {
            newest.unwrap_or(0) + 1
        } else {
            0
        };
        self.began = true;
        for (layer, state) in layers::set_by_play(world) {
            let known = self.known.get(&layer);
            if known.is_some_and(|set| set.state == state) {
                continue;
            }
            let set = LayerSet {
                layer: layer.clone(),
                state,
                count,
                by: me.0,
            };
            for zone in &self.met {
                say(*zone, Word::Layer(set.clone()));
            }
            self.known.insert(layer, set);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_backend::scene::level_streaming::layers::LayerState;

    struct Server {
        zone: Zone,
        world: World,
        layers: Layers,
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
            layers: Layers::default(),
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
                server.layers.tell(from, &server.world, &mut say);
                for (zone, word) in std::mem::take(&mut server.post) {
                    server.layers.hear(zone, &word, &server.world, &mut say);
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
        servers[0].layers.lost(Zone(1));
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
