//! Components' logs ([`crate::logs`]) on their way from a server to the
//! players: what is new in them, in order, to everyone. They go by the bulk
//! channel, which waits for nothing that the game cannot go on without and
//! overtakes nothing of its own.
//!
//! A gateway tells its players of its own copy ([`super::merge`]).

use std::collections::HashMap;
use std::sync::Arc;

use pulsar_class::replication::{Entries, Heads};
use pulsar_scenedb::World;

use crate::logs::{hand, instance_of, kind_of, Finder, Name, Piece, Said};

/// What the players of a server were told of the logs.
#[derive(Default)]
pub(super) struct Told {
    finder: Finder,
    /// How often each began again, and what was told of it since.
    told: HashMap<Name, (u32, Arc<Heads>)>,
}

impl Told {
    /// What is new since the last call.
    pub fn news(&mut self, world: &World) -> Vec<Piece> {
        let mut pieces = Vec::new();
        let told = &mut self.told;
        self.finder.look(world, |name, log| {
            let (kind, instance) = (log.kind, log.instance);
            let heads = (kind.heads)(world, instance);
            let (run, before) = told.entry(name.clone()).or_default();
            if Arc::ptr_eq(before, &heads) || *before == heads {
                return;
            }
            let mut say = |run, said| {
                let log = name.clone();
                pieces.push(Piece { log, run, said });
            };
            // An older save was loaded, which does not have all that was told.
            if !heads.covers(before) {
                *run += 1;
                *before = Arc::default();
                say(*run, Said::Anew(Heads::clone(&heads)));
            }
            (kind.since)(world, instance, before, &mut |entries| {
                say(*run, Said::Entries(entries));
            });
            *before = heads;
        });
        pieces
    }
}

/// What came for one log.
struct Came {
    log: Name,
    run: u32,
    /// It began again, and has so much.
    anew: Option<Heads>,
    entries: Vec<Entries>,
}

impl Came {
    /// Whether what a log has that began again is all here.
    fn is_whole(&self) -> bool {
        self.anew.as_ref().is_none_or(|all| {
            let mut heads = Heads::default();
            self.entries.iter().for_each(|entries| {
                heads.take(entries);
            });
            heads.covers(all)
        })
    }
}

/// What a player heard of the logs and has not taken in.
#[derive(Default)]
pub(super) struct Waiting {
    pieces: Vec<(u32, Piece)>,
    /// Which run of each log the components have, in the level that began at
    /// `since`.
    runs: HashMap<Name, u32>,
    since: u32,
}

impl Waiting {
    /// `since`: when the level it is of began.
    pub fn add(&mut self, since: u32, piece: Piece) {
        self.pieces.push((since, piece));
    }

    /// Hand the components of the level that began at `since` what is theirs,
    /// all that came for one as one change. What is of a later level waits for
    /// it, what is of an object that is not here yet for that, and a log that
    /// began again for all it had then.
    pub fn take_in(&mut self, world: &mut World, since: u32) {
        if self.since != since {
            (self.since, self.runs) = (since, HashMap::new());
        }
        if self.pieces.is_empty() {
            return;
        }
        for came in self.came(since) {
            let Some(kind) = kind_of(&came.log.class) else {
                tracing::error!(
                    "The server tells of a {}'s log, which this game does not know",
                    came.log.class
                );
                continue;
            };
            let instance = instance_of(world, &came.log).filter(|_| came.is_whole());
            if let Some(instance) = instance {
                hand(world, kind, instance, came.anew.is_some(), &came.entries);
                self.runs.insert(came.log, came.run);
                continue;
            }
            let Came {
                log,
                run,
                anew,
                entries,
            } = came;
            let said = anew.into_iter().map(Said::Anew);
            for said in said.chain(entries.into_iter().map(Said::Entries)) {
                let log = log.clone();
                self.pieces.push((since, Piece { log, run, said }));
            }
        }
    }

    /// What came for each log of the level that began at `since`, taken: only
    /// of its latest run.
    fn came(&mut self, since: u32) -> Vec<Came> {
        let mut all: Vec<Came> = Vec::new();
        for (of, piece) in std::mem::take(&mut self.pieces) {
            if of > since {
                self.pieces.push((of, piece));
                continue;
            }
            if of != since {
                continue;
            }
            let Piece { log, run, said } = piece;
            let at = all.iter().position(|came| came.log == log);
            let at = at.unwrap_or_else(|| {
                all.push(Came {
                    run: self.runs.get(&log).copied().unwrap_or(0),
                    log,
                    anew: None,
                    entries: Vec::new(),
                });
                all.len() - 1
            });
            let came = &mut all[at];
            if run > came.run {
                (came.run, came.anew) = (run, None);
                came.entries.clear();
            }
            if run == came.run {
                match said {
                    Said::Anew(heads) => came.anew = Some(heads),
                    Said::Entries(entries) => came.entries.push(entries),
                }
            }
        }
        all
    }
}
