//! Components' logs ([`crate::logs`]) on their way from a server to the
//! players: what is new in them, in order, to everyone. They go by the bulk
//! channel, which waits for nothing that the game cannot go on without and
//! overtakes nothing of its own.
//!
//! A gateway tells its players of its own copy ([`super::merge`]).

use std::collections::HashMap;
use std::sync::Arc;

use pulsar_class::replication::{Entries, Heads};
use pulsar_scenedb::{Entity, World};

use crate::logs::{hand, instance_of, kind_of, Finder, Name, Piece};

/// What the players of a server were told of the logs.
#[derive(Default)]
pub(super) struct Told {
    finder: Finder,
    told: HashMap<Entity, Arc<Heads>>,
}

impl Told {
    /// What is new since the last call.
    pub fn news(&mut self, world: &World) -> Vec<Piece> {
        let mut pieces = Vec::new();
        let told = &mut self.told;
        told.retain(|instance, _| world.is_alive(*instance));
        self.finder.look(world, |name, log| {
            let (kind, instance) = (log.kind, log.instance);
            let heads = (kind.heads)(world, instance);
            let before = told.entry(instance).or_default();
            if Arc::ptr_eq(before, &heads) || *before == heads {
                return;
            }
            (kind.since)(world, instance, before, &mut |entries| {
                let log = name.clone();
                pieces.push(Piece { log, entries });
            });
            *before = heads;
        });
        pieces
    }
}

/// What a player heard of the logs and has not taken in.
#[derive(Default)]
pub(super) struct Waiting(Vec<(u32, Piece)>);

impl Waiting {
    /// `since`: when the level it is of began.
    pub fn add(&mut self, since: u32, piece: Piece) {
        self.0.push((since, piece));
    }

    /// Hand the components of the level that began at `since` what is theirs,
    /// all that came for one as one change. What is of a later level waits for
    /// it, and what is of an object that is not here yet for that.
    pub fn take_in(&mut self, world: &mut World, since: u32) {
        if self.0.is_empty() {
            return;
        }
        let mut logs: Vec<(Name, Vec<Entries>)> = Vec::new();
        for (of, piece) in std::mem::take(&mut self.0) {
            if of > since {
                self.0.push((of, piece));
            } else if of == since {
                let Piece { log, entries } = piece;
                match logs.iter_mut().find(|(name, _)| *name == log) {
                    Some((_, all)) => all.push(entries),
                    None => logs.push((log, vec![entries])),
                }
            }
        }
        for (log, entries) in logs {
            let Some(kind) = kind_of(&log.class) else {
                tracing::error!(
                    "The server tells of a {}'s log, which this game does not know",
                    log.class
                );
                continue;
            };
            if let Some(instance) = instance_of(world, &log) {
                hand(world, kind, instance, &entries);
                continue;
            }
            let again = entries.into_iter().map(|entries| {
                let log = log.clone();
                (since, Piece { log, entries })
            });
            self.0.extend(again);
        }
    }
}
