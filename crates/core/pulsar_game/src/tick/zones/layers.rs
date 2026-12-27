//! A layer of the level that one server turns on or off is so in every zone.
//!
//! Each server tells the others of what play set, and all of it to one it
//! meets. What was set last holds: a setting has a number above every one its
//! server knew of, and of two with the same number that of the zone further on
//! in the map. So all servers come to the same, whoever was away.
//!
//! A store keeps the settings without their numbers. When all servers begin
//! anew and their stores differ, the setting of the zone furthest on in the map
//! holds, also when its store is the oldest.
//!
//! **Limit.** A server that has not heard the others since it began, or since
//! it was cut off, may set a layer with a lower number than theirs. When they
//! meet, the others' older setting holds.

use std::collections::{BTreeMap, BTreeSet};

use engine_backend::scene::level_streaming::layers;
use pulsar_scenedb::World;

use crate::zones::moves::{LayerSet, Word};
use crate::zones::Zone;

/// The settings one server knows of, and whom it tells of its own.
#[derive(Default)]
pub(super) struct Layers {
    /// What was set last of each layer, by its name.
    known: BTreeMap<String, LayerSet>,
    /// The zones whose servers are there and know who this one is.
    met: BTreeSet<Zone>,
    /// What the level began with was read.
    began: bool,
}

impl Layers {
    /// Another server said this. Words that are not about layers are skipped,
    /// but its greeting is answered with every setting known here.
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
                    layers::set_on(world, &set.layer, set.on);
                    self.known.insert(set.layer.clone(), set.clone());
                }
            }
            Word::Parcel { .. } | Word::Kept { .. } => {}
        }
    }

    /// The server of `zone` is gone. It is told everything when it greets again.
    pub fn lost(&mut self, zone: Zone) {
        self.met.remove(&zone);
    }

    /// Tell the others what was set here since the last call. Call it before
    /// [`hear`](Self::hear): what play set here gets its number before a
    /// setting from elsewhere takes its place.
    pub fn tell(&mut self, me: Zone, world: &World, mut say: impl FnMut(Zone, Word)) {
        let newest = self.known.values().map(|set| set.count).max();
        // What a level begins with is older than what anyone set since.
        let count = if self.began {
            newest.unwrap_or(0) + 1
        } else {
            0
        };
        self.began = true;
        for (layer, on) in layers::set_by_play(world) {
            if self.known.get(&layer).is_some_and(|set| set.on == on) {
                continue;
            }
            let set = LayerSet {
                layer: layer.clone(),
                on,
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
        let saved = saved.iter().map(|(layer, on)| (layer.to_string(), *on));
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
