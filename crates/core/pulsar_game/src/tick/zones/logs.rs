//! The logs of this server's world ([`crate::logs`]), told to and heard from
//! the servers of the other zones, and told to the gateways, which have them
//! for the players.

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::SharedScene;
use pulsar_scenedb::World;

use crate::clock::Instant;
use crate::logs::rules::{Rules, Says};
use crate::logs::{hand, Finder, InWorld};
use crate::zones::links::End;
use crate::zones::map::FIRST;
use crate::zones::moves::Word;
use crate::zones::{GatewayHeard, Wire, Zone};

pub(super) struct Logs {
    rules: Rules<End>,
    finder: Finder,
    started: Instant,
}

impl Default for Logs {
    fn default() -> Self {
        Self {
            rules: Rules::default(),
            finder: Finder::default(),
            started: Instant::now(),
        }
    }
}

/// While nothing changes the world: what others say is heard with it.
pub(super) struct Hearing<'a> {
    rules: &'a mut Rules<End>,
    world: InWorld<'a>,
    now: u64,
}

fn say(wire: &mut dyn Wire) -> impl FnMut(End, Says) + '_ {
    move |to, says| match to {
        End::Zone(zone) => wire.say(Zone(zone), Word::Log(says)),
        End::Gateway(gateway) => wire.say_to_gateway(gateway, says),
        // They have no part in the world.
        End::Director | End::Host(_) => {}
    }
}

impl Logs {
    pub fn now(&self) -> u64 {
        self.started.elapsed().as_micros() as u64
    }

    /// Whether what moves here has to wait: it would come into a world that is
    /// not yet as it is where it comes from.
    pub fn is_behind(&self) -> bool {
        self.rules.is_behind(self.now())
    }

    /// Whether the store of the first zone, which never rests, has all that is in
    /// the logs of `world`.
    pub fn are_stored_by_first(&self, world: &World) -> bool {
        let first = End::Zone(FIRST.0);
        let mut all = true;
        // Also what was written since the last look.
        Finder::default().look(world, |name, log| {
            let heads = (log.kind.heads)(world, log.instance);
            all &= self.rules.is_stored_by(first, name, &heads);
        });
        all
    }

    /// Tell the others what is new in `world`, which plays `level`.
    pub fn look<'a>(
        &'a mut self,
        world: &'a World,
        level: &'a str,
        wire: &mut dyn Wire,
    ) -> Hearing<'a> {
        let now = self.now();
        let finder = &mut self.finder;
        let mut world = InWorld {
            world,
            level,
            finder,
        };
        self.rules.look(&mut world, now, say(wire));
        Hearing {
            rules: &mut self.rules,
            world,
            now,
        }
    }

    /// Put what was heard into the world. What is new of one log is one change.
    pub fn take_in(&mut self, scene: &SharedScene) {
        let came = self.rules.came();
        if came.is_empty() {
            return;
        }
        let mut store = scene.write_traced();
        for (name, entries) in came {
            let log = self.finder.get(&name);
            let took = log
                .is_some_and(|log| hand(&mut store.world, log.kind, log.instance, false, &entries));
            self.rules.took(&name, took.then_some(&entries[..]));
        }
    }

    /// The world as it is now goes to the store.
    pub fn cut(&mut self) {
        self.rules.cut();
    }

    /// The store has the last cut.
    pub fn kept(&mut self) {
        self.rules.kept();
    }
}

impl Hearing<'_> {
    /// The server of `zone` is there, and knows who this one is.
    pub fn met(&mut self, zone: Zone, wire: &mut dyn Wire) {
        let zone = End::Zone(zone.0);
        self.rules.met(zone, &self.world, self.now, say(wire));
    }

    pub fn lost(&mut self, zone: Zone) {
        self.rules.lost(End::Zone(zone.0));
    }

    pub fn hear(&mut self, zone: Zone, says: Says, wire: &mut dyn Wire) {
        let zone = End::Zone(zone.0);
        self.rules
            .hear(zone, says, &self.world, self.now, say(wire));
    }

    pub fn hear_gateways(&mut self, wire: &mut dyn Wire) {
        for (gateway, heard) in wire.listen_to_gateways() {
            let gateway = End::Gateway(gateway);
            match heard {
                GatewayHeard::Lost => self.rules.lost(gateway),
                GatewayHeard::Says(says) => {
                    self.rules
                        .hear(gateway, says, &self.world, self.now, say(wire));
                }
            }
        }
    }
}
