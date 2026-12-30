//! The logs of components, as a gateway has them: one copy of each for all its
//! players, whichever zone they are in and whichever is away. It writes
//! nothing, and does not know what is in them.

use std::collections::BTreeMap;
use std::sync::Arc;

use pulsar_class::replication::{Entries, Heads};

use crate::logs::rules::{Here, Rules, Says, Shelf};
use crate::logs::{Name, Piece, Said};
use crate::net::feed::GatewaySays;
use crate::zones::Zone;

/// How much there is of a log. The entries are with the thread that tells the
/// players (`net::delivery`).
struct Copy {
    base: u64,
    heads: Arc<Heads>,
}

#[derive(Default)]
struct Copies(BTreeMap<Name, Copy>);

impl Shelf for Copies {
    fn look(&mut self, here: &mut dyn FnMut(&Name, Here)) {
        for (name, copy) in &self.0 {
            let (base, heads) = (copy.base, Arc::clone(&copy.heads));
            here(name, Here { base, heads });
        }
    }

    // It cannot read them, and is not asked for any: what only it has, the
    // rules keep.
    fn digest(&self, _: &Name) -> u64 {
        0
    }

    fn since(&self, _: &Name, _: &Heads, _: &mut dyn FnMut(Entries)) {}
}

pub(super) struct Logs {
    rules: Rules<Zone>,
    copies: Copies,
    says: Vec<(Zone, Says)>,
}

impl Default for Logs {
    fn default() -> Self {
        Self {
            rules: Rules::listener(),
            copies: Copies::default(),
            says: Vec::new(),
        }
    }
}

impl Logs {
    pub fn hear(&mut self, zone: Zone, says: Says, now: u64) {
        if let Says::Heads { log, base, .. } = &says {
            self.copies.0.entry(log.clone()).or_insert_with(|| Copy {
                base: *base,
                heads: Arc::default(),
            });
        }
        let says_back = &mut self.says;
        self.rules
            .hear(zone, says, &self.copies, now, |zone, says| {
                says_back.push((zone, says));
            });
    }

    pub fn lost(&mut self, zone: Zone) {
        self.rules.lost(zone);
    }

    /// What is new for the players.
    pub fn take_in(&mut self, now: u64) -> Vec<Piece> {
        let mut pieces = Vec::new();
        for (name, came) in self.rules.came() {
            let Some(copy) = self.copies.0.get_mut(&name) else {
                continue;
            };
            let heads = Arc::make_mut(&mut copy.heads);
            self.rules.took(&name, Some(&came));
            for entries in came {
                heads.take(&entries);
                pieces.push(Piece {
                    log: name.clone(),
                    // The zones' do not begin again.
                    run: 0,
                    said: Said::Entries(entries),
                });
            }
        }
        let says = &mut self.says;
        self.rules.look(&mut self.copies, now, |zone, it| {
            says.push((zone, it));
        });
        pieces
    }

    pub fn take_says(&mut self) -> impl Iterator<Item = (Zone, GatewaySays)> {
        let says = std::mem::take(&mut self.says).into_iter();
        says.map(|(zone, says)| (zone, GatewaySays::Log(says)))
    }
}
