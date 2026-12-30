//! What is one and the same in every zone
//! ([`replication::SharedStateRegistration`]): each server tells the others
//! what it has of it when that changed, and all of it to one it meets.
//!
//! The layers of the level are such a state, but only the first zone decides
//! about them. The others ask it, say what they have done, and hear what all have
//! done ([`Word::Layers`], [`Word::LayersDone`]). All pass on what is decided and
//! which asks were answered with it, so a server that begins while the first one is
//! away learns it too, and the first one, when it is back with an older store, hears
//! it from them.

use std::collections::{BTreeMap, BTreeSet};

use engine_backend::scene::level_streaming::layers;
use pulsar_class::replication::{shared_states, SharedStateRegistration};
use pulsar_scenedb::World;

use crate::zones::map::FIRST;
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
    /// What each was last told about layers.
    of_layers: BTreeMap<Zone, Word>,
    /// After how many [`layers::changes`]; `None`: someone else is to be told.
    layers_at: Option<u64>,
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
                self.of_layers.remove(&from);
                self.layers_at = None;
                layers::met(world, from.0);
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
            Word::Layers(here) => layers::hear_asks(world, from.0, here.clone()),
            Word::LayersDone(done) => layers::hear_done_by_all(world, done.clone()),
            Word::Parcel { .. } | Word::Kept { .. } | Word::Log(_) | Word::Search(_) => {}
            Word::Frames(_) => {}
        }
    }

    /// The server of `zone` is gone. It is told everything when it greets again.
    pub fn lost(&mut self, zone: Zone, world: &World) {
        self.met.remove(&zone);
        self.of_layers.remove(&zone);
        layers::lost(world, zone.0);
    }

    /// Tell the others what is not as it was at the last call.
    pub fn tell(&mut self, me: Zone, world: &World, mut say: impl FnMut(Zone, Word)) {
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
        self.tell_of_layers(me, world, say);
    }

    fn tell_of_layers(&mut self, me: Zone, world: &World, mut say: impl FnMut(Zone, Word)) {
        let changes = Some(layers::changes(world));
        if self.layers_at == changes {
            return;
        }
        self.layers_at = changes;
        let mut tell = |zone: Zone, word: Word| {
            if self.of_layers.get(&zone) != Some(&word) {
                say(zone, word.clone());
                self.of_layers.insert(zone, word);
            }
        };
        if me != FIRST {
            if self.met.contains(&FIRST) {
                tell(FIRST, Word::Layers(layers::here(world)));
            }
            return;
        }
        let done = layers::done_by_all(world);
        for zone in &self.met {
            tell(*zone, Word::LayersDone(done.clone()));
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
    use engine_backend::scene::level_streaming::layers::{LayerSetting, LayerState};

    struct Server {
        zone: Zone,
        world: World,
        shared: Shared,
        /// What waits for it.
        post: Vec<(Zone, Word)>,
        /// Its level takes in and out what the layers are set to.
        streams: bool,
    }

    fn server(zone: u16, saved: &[(&str, bool)]) -> Server {
        let world = World::new();
        let level = ["east".to_owned(), "west".to_owned()];
        let saved = saved.iter().map(|(layer, on)| {
            let state = (*on).into();
            (layer.to_string(), LayerSetting { state, unloads: 0 })
        });
        layers::begin(&world, &level, &serde_json::Value::Null, saved.collect());
        layers::begin_shared(&world, zone == 0, Default::default());
        Server {
            zone: Zone(zone),
            world,
            shared: Shared::default(),
            post: Vec::new(),
            streams: true,
        }
    }

    fn hello() -> Word {
        Word::Hello {
            ground: String::new(),
            life: 1,
            yours: 1,
            kept: 0,
            again: false,
        }
    }

    /// Everyone is told, and hears, until nothing is on its way.
    fn settle(servers: &mut [Server]) {
        loop {
            let mut sent = Vec::new();
            let mut heard = false;
            for server in servers.iter_mut() {
                let from = server.zone;
                let mut say = |to, word| sent.push((to, from, word));
                if server.streams {
                    layers::settled(&server.world);
                }
                server.shared.tell(from, &server.world, &mut say);
                for (zone, word) in std::mem::take(&mut server.post) {
                    heard = true;
                    server.shared.hear(zone, &word, &server.world, &mut say);
                }
            }
            if sent.is_empty() && !heard {
                return;
            }
            for (to, from, word) in sent {
                let to = servers.iter_mut().find(|server| server.zone == to);
                if let Some(to) = to {
                    to.post.push((from, word));
                }
            }
        }
    }

    fn meet(servers: &mut [Server], a: usize, b: usize) {
        let (from_a, from_b) = (servers[a].zone, servers[b].zone);
        servers[a].post.push((from_b, hello()));
        servers[b].post.push((from_a, hello()));
    }

    /// The server of `servers[gone]` ends, and all others hear of it.
    fn end(servers: &mut [Server], gone: usize) {
        let zone = servers[gone].zone;
        for server in servers.iter_mut().filter(|server| server.zone != zone) {
            server.post.retain(|(from, _)| *from != zone);
            server.shared.lost(zone, &server.world);
        }
    }

    /// Servers that have all met, the first one first.
    fn world_of(count: u16) -> Vec<Server> {
        let mut servers: Vec<Server> = (0..count).map(|zone| server(zone, &[])).collect();
        for a in 0..servers.len() {
            (0..a).for_each(|b| meet(&mut servers, a, b));
        }
        settle(&mut servers);
        servers
    }

    fn all(servers: &[Server], is: impl Fn(&World, &str) -> bool, layer: &str) -> Vec<bool> {
        let of = |server: &Server| is(&server.world, layer);
        servers.iter().map(of).collect()
    }

    fn on(servers: &[Server], layer: &str) -> Vec<bool> {
        let of = |server: &Server| layers::is_on(&server.world, layer);
        servers.iter().map(of).collect()
    }

    #[test]
    fn what_was_set_last_holds_everywhere() {
        let mut servers = world_of(3);
        layers::set_on(&servers[2].world, "east", false);
        assert_eq!(on(&servers, "east"), [true; 3], "the first one decides");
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

        // Two ask at the same time: all agree. On the first one it is so at once.
        layers::set_on(&servers[0].world, "west", false);
        assert_eq!(on(&servers, "west"), [false, true, true]);
        settle(&mut servers);
        layers::set_on(&servers[0].world, "west", true);
        layers::set_on(&servers[1].world, "east", false);
        layers::set_on(&servers[2].world, "east", true);
        settle(&mut servers);
        assert_eq!(on(&servers, "west"), [true; 3]);
        let east = on(&servers, "east");
        assert!(east.iter().all(|on| *on == east[0]), "{east:?}");
        assert_eq!(all(&servers, layers::is_waiting, "east"), [false; 3]);
        assert_eq!(all(&servers, layers::is_ready, "east"), [true; 3]);
    }

    fn unloads(servers: &[Server], layer: &str) -> Vec<u32> {
        let of = |server: &Server| {
            let set = layers::set_by_play(&server.world);
            set.get(layer).map_or(0, |set| set.unloads)
        };
        servers.iter().map(of).collect()
    }

    /// Whoever sets a layer last, one that was unloaded is forgotten by all: also
    /// when it was turned on again before anyone heard, and by one that was away.
    #[test]
    fn an_unloaded_layer_is_unloaded_everywhere() {
        let mut servers: Vec<Server> = (0..3).map(|zone| server(zone, &[])).collect();
        meet(&mut servers, 0, 1);
        settle(&mut servers);
        layers::unload(&servers[0].world, "east");
        layers::set_on(&servers[0].world, "east", true);
        // What it wants last, and it is heard after that.
        for on in [false, true, false] {
            layers::set_on(&servers[1].world, "east", on);
        }
        settle(&mut servers);
        assert_eq!(on(&servers[..2], "east"), [false; 2]);
        let times = unloads(&servers, "east")[0];
        assert!(times > 0);
        assert_eq!(unloads(&servers, "east"), [times, times, 0]);
        meet(&mut servers, 0, 2);
        settle(&mut servers);
        assert_eq!(on(&servers, "east"), [false; 3]);
        assert_eq!(unloads(&servers, "east"), [times; 3]);

        // Two ask for it at the same time: it is done once. Asked for after that,
        // it is done again.
        for server in &servers[1..] {
            layers::unload(&server.world, "east");
        }
        settle(&mut servers);
        let again = unloads(&servers, "east")[0];
        assert!(again > times);
        assert_eq!(unloads(&servers, "east"), [again; 3]);
        layers::unload(&servers[1].world, "east");
        settle(&mut servers);
        assert!(unloads(&servers, "east")[2] > again);
    }

    /// A server ended before anyone heard what it unloaded. Its store says so, and
    /// what another one asks for since holds.
    #[test]
    fn what_a_store_says_of_unloads_counts_for_all() {
        let mut servers = vec![server(0, &[]), server(1, &[])];
        let state = LayerState::Off;
        let kept = LayerSetting { state, unloads: 2 };
        let level = ["east".to_owned()];
        let saved = [("east".to_owned(), kept)].into();
        layers::begin(&servers[0].world, &level, &serde_json::Value::Null, saved);
        layers::begin_shared(&servers[0].world, true, Default::default());
        layers::set_on(&servers[1].world, "east", true);
        meet(&mut servers, 0, 1);
        settle(&mut servers);
        assert_eq!(on(&servers, "east"), [true; 2]);
        assert_eq!(unloads(&servers, "east"), [2; 2]);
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
        end(&mut servers, 1);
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

    /// While the first server is away nothing changes anywhere. When it is back,
    /// only the last thing that was asked is done.
    #[test]
    fn what_is_asked_while_the_first_server_is_away_waits() {
        let mut servers = world_of(3);
        layers::set_on(&servers[0].world, "west", false);
        settle(&mut servers);
        end(&mut servers, 0);
        let mut others = servers.split_off(1);
        let asker = &others[0].world;
        layers::set_on(asker, "east", false);
        layers::unload(asker, "east");
        layers::set_on(asker, "east", true);
        layers::set(asker, "west", LayerState::Ready);
        layers::set_on(asker, "west", false);
        settle(&mut others);
        assert_eq!(on(&others, "east"), [true; 2]);
        assert_eq!(all(&others, layers::is_waiting, "east"), [true, false]);
        assert_eq!(all(&others, layers::is_ready, "east"), [false, true]);
        assert_eq!(unloads(&others, "east"), [0; 2]);

        // Its store has an older setting of the other layer.
        servers = vec![server(0, &[("west", true)])];
        servers.append(&mut others);
        meet(&mut servers, 0, 1);
        meet(&mut servers, 0, 2);
        settle(&mut servers);
        assert_eq!(on(&servers, "east"), [true; 3]);
        assert_eq!(on(&servers, "west"), [false; 3]);
        let times = unloads(&servers, "east");
        assert!(times[0] > 0, "it is on, and what play changed is forgotten");
        assert_eq!(times, [times[0]; 3]);
        for layer in ["east", "west"] {
            assert_eq!(all(&servers, layers::is_waiting, layer), [false; 3]);
            assert_eq!(all(&servers, layers::is_ready, layer), [true; 3]);
        }
    }

    /// A server that asked begins again from its store, and still asks.
    #[test]
    fn what_waits_outlives_the_server_that_asked() {
        let mut servers = world_of(3);
        end(&mut servers, 0);
        layers::set_on(&servers[1].world, "east", false);
        let kept = layers::shared(&servers[1].world);
        end(&mut servers, 1);
        servers[1] = server(1, &[]);
        let asker = &servers[1].world;
        layers::begin_shared(asker, false, kept);
        assert!(layers::is_waiting(asker, "east") && layers::is_on(asker, "east"));
        servers[0] = server(0, &[]);
        for (a, b) in [(0, 1), (0, 2), (1, 2)] {
            meet(&mut servers, a, b);
        }
        settle(&mut servers);
        assert_eq!(on(&servers, "east"), [false; 3]);
        assert_eq!(all(&servers, layers::is_waiting, "east"), [false; 3]);
    }

    /// A server crashes after what it asked for was done, and its store still has it
    /// as waiting. What another one asked for since holds: also when the first
    /// server crashed too and only the others know what it answered.
    #[test]
    fn what_was_answered_is_not_done_again_for_an_older_store() {
        for first_crashes in [false, true] {
            let mut servers = world_of(3);
            layers::set_on(&servers[1].world, "east", false);
            let kept = layers::shared(&servers[1].world);
            settle(&mut servers);
            assert_eq!(on(&servers, "east"), [false; 3]);
            layers::set_on(&servers[2].world, "east", true);
            settle(&mut servers);
            assert_eq!(on(&servers, "east"), [true; 3]);

            end(&mut servers, 1);
            servers[1] = server(1, &[]);
            layers::begin_shared(&servers[1].world, false, kept);
            assert!(layers::is_waiting(&servers[1].world, "east"));
            if first_crashes {
                end(&mut servers, 0);
                servers[0] = server(0, &[]);
                meet(&mut servers, 0, 2);
                settle(&mut servers);
            }
            meet(&mut servers, 0, 1);
            settle(&mut servers);
            assert_eq!(on(&servers, "east"), [true; 3], "{first_crashes}");
            assert_eq!(all(&servers, layers::is_waiting, "east"), [false; 3]);
        }
    }

    /// The connection breaks after something was done and before who asked heard it.
    #[test]
    fn what_was_done_is_not_done_again_when_the_answer_was_lost() {
        let mut servers = world_of(2);
        layers::set_on(&servers[1].world, "east", false);
        let mut sent = Vec::new();
        let asker = &mut servers[1];
        let say = |_, word| sent.push(word);
        asker.shared.tell(asker.zone, &asker.world, say);
        let first = &mut servers[0];
        for word in &sent {
            first.shared.hear(Zone(1), word, &first.world, |_, _| {});
        }
        assert_eq!(on(&servers, "east"), [false, true]);
        end(&mut servers, 0);
        end(&mut servers, 1);

        layers::set_on(&servers[0].world, "east", true);
        settle(&mut servers);
        assert!(layers::is_waiting(&servers[1].world, "east"));
        meet(&mut servers, 0, 1);
        settle(&mut servers);
        assert_eq!(on(&servers, "east"), [true; 2]);
        assert_eq!(all(&servers, layers::is_waiting, "east"), [false; 2]);
    }

    /// The first server sets a layer to what its store says already, by itself or
    /// because another one asks. That is newer than what it hears later.
    #[test]
    fn what_a_store_says_is_decided_when_it_is_asked_for() {
        for asker in [0, 1] {
            let mut servers = vec![
                server(0, &[("east", false)]),
                server(1, &[]),
                server(2, &[]),
            ];
            meet(&mut servers, 0, 1);
            settle(&mut servers);
            layers::set_on(&servers[asker].world, "east", false);
            settle(&mut servers);
            let older = br#"{"set":{"east":{"count":5,"state":true}}}"#;
            layers::hear(&servers[2].world, older).unwrap();
            meet(&mut servers, 0, 2);
            settle(&mut servers);
            assert_eq!(on(&servers, "east"), [false; 3], "{asker}");
        }
    }

    /// One that joins has done nothing until it says so.
    #[test]
    fn a_layer_is_not_ready_for_a_server_that_was_only_met() {
        let mut servers = world_of(1);
        assert!(layers::is_ready(&servers[0].world, "east"));
        let first = &mut servers[0];
        first
            .shared
            .hear(Zone(1), &hello(), &first.world, |_, _| {});
        assert!(!layers::is_ready(&first.world, "east"));
        first.shared.lost(Zone(1), &first.world);
        assert!(layers::is_ready(&first.world, "east"));
    }

    /// All servers forget the same answers, so they stop telling each other.
    #[test]
    fn only_the_last_answers_are_remembered() {
        let mut servers = world_of(3);
        for n in 0..150 {
            layers::set_on(&servers[1 + n % 2].world, "east", n % 2 == 1);
            settle(&mut servers);
        }
        assert_eq!(on(&servers, "east"), [true; 3]);
        let told = layers::told(&servers[0].world);
        let kept: serde_json::Value = serde_json::from_slice(&told.clone().unwrap()).unwrap();
        assert_eq!(kept["answered"].as_array().unwrap().len(), 128);
        assert!(servers.iter().all(|it| layers::told(&it.world) == told));
    }

    /// Who waits hears the answer, also when it is older than all that are kept.
    #[test]
    fn an_answer_older_than_all_that_are_remembered_is_heard() {
        let asker = server(1, &[]);
        layers::set_on(&asker.world, "east", false);
        let shared = serde_json::to_value(layers::shared(&asker.world)).unwrap();
        let id = shared["waiting"]["east"]["id"].as_u64().unwrap();
        let hears = |answered: Vec<(u64, u64)>| {
            let told = serde_json::json!({ "answered": answered });
            layers::hear(&asker.world, told.to_string().as_bytes()).unwrap();
        };
        // As many as are kept, to others.
        hears((0..128).map(|n| (1000 + n, n)).collect());
        assert!(layers::is_waiting(&asker.world, "east"));
        hears(vec![(1, id)]);
        assert!(!layers::is_waiting(&asker.world, "east"));
    }

    #[test]
    fn a_layer_is_ready_when_it_is_on_every_server_that_is_there() {
        let mut servers = world_of(3);
        assert_eq!(all(&servers, layers::is_ready, "east"), [true; 3]);
        servers[2].streams = false;
        layers::set_on(&servers[1].world, "east", false);
        settle(&mut servers);
        assert_eq!(on(&servers, "east"), [false; 3]);
        assert_eq!(all(&servers, layers::is_ready, "east"), [false; 3]);
        assert_eq!(all(&servers, layers::is_ready, "west"), [true; 3]);
        servers[2].streams = true;
        settle(&mut servers);
        assert_eq!(all(&servers, layers::is_ready, "east"), [true; 3]);

        // Nobody waits for one that is gone.
        servers[2].streams = false;
        layers::set_on(&servers[0].world, "east", true);
        settle(&mut servers);
        assert_eq!(all(&servers, layers::is_ready, "east"), [false; 3]);
        end(&mut servers, 2);
        servers.pop();
        settle(&mut servers);
        assert_eq!(all(&servers, layers::is_ready, "east"), [true; 2]);
    }
}
