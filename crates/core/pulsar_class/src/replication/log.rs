//! What a component keeps that grows without end, like the edits of a
//! terrain: too much to say again whenever it does, so what is new is told,
//! to every server of the world and every player, wherever they are.
//!
//! A log has **entries**, and each has an author: one run of one server. An
//! author's entries are numbered 1, 2, 3 and so on, and a copy of the log has
//! the first so many of each ([`Heads`]). Comparing two copies' counts says
//! what each lacks, however long they did not hear of each other. Entries are
//! not taken back, but for one case: a server alone may load an older save. Its
//! players then start the log again. In which order the entries of several
//! authors take effect is the component's business: the same for every copy,
//! whatever came first.
//!
//! The component's crate reads and writes the entries; how they travel is
//! `pulsar_game::logs`'.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::sync::Arc;

use bincode::{Decode, Encode};
use pulsar_scenedb::{Entity, World};

/// Most bytes one piece of a log has.
pub const MAX_PIECE: usize = 48 * 1024;

/// How many entries of each author a copy of a log has: always the first so
/// many.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub struct Heads(BTreeMap<u32, u32>);

impl Heads {
    /// How many entries of `author`.
    pub fn of(&self, author: u32) -> u32 {
        self.0.get(&author).copied().unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Every author, with how many entries.
    pub fn iter(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.0.iter().map(|(author, count)| (*author, *count))
    }

    /// There are `count` entries of `author`.
    pub fn set(&mut self, author: u32, count: u32) {
        if count == 0 {
            self.0.remove(&author);
        } else {
            self.0.insert(author, count);
        }
    }

    /// Have what either has.
    pub fn join(&mut self, other: &Self) {
        for (author, count) in other.iter() {
            self.set(author, count.max(self.of(author)));
        }
    }

    /// How many entries `other` has that this lacks.
    pub fn lacks(&self, other: &Self) -> u64 {
        let more = |(author, count): (u32, u32)| count.saturating_sub(self.of(author));
        other.iter().map(more).map(u64::from).sum()
    }

    pub fn covers(&self, other: &Self) -> bool {
        self.lacks(other) == 0
    }

    /// Have `entries` too, if they go on from what is here. Returns how many of
    /// them were here already; `None`: some before them are missing, so they
    /// are of no use yet.
    pub fn take(&mut self, entries: &Entries) -> Option<u32> {
        let known = entries.known_to(self)?;
        if known < entries.count {
            self.set(entries.author, entries.last());
        }
        Some(known)
    }
}

impl FromIterator<(u32, u32)> for Heads {
    fn from_iter<I: IntoIterator<Item = (u32, u32)>>(counts: I) -> Self {
        let mut heads = Self::default();
        (counts.into_iter()).for_each(|(author, count)| heads.set(author, count));
        heads
    }
}

/// Entries of one author, one after the other.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Entries {
    pub author: u32,
    /// The number of the first of them, from 1.
    pub first: u32,
    pub count: u32,
    /// As the component's crate wrote them, at most [`MAX_PIECE`].
    pub bytes: Vec<u8>,
}

impl Entries {
    /// The number of the last of them.
    pub fn last(&self) -> u32 {
        self.first.saturating_add(self.count).saturating_sub(1)
    }

    /// How many of them a copy with `heads` has; `None`: it lacks some before
    /// them.
    pub fn known_to(&self, heads: &Heads) -> Option<u32> {
        let next = heads.of(self.author).saturating_add(1);
        match self.first.cmp(&next) {
            Ordering::Greater => None,
            _ => Some((next - self.first).min(self.count)),
        }
    }
}

/// The logs of one kind of component.
pub struct ReplicatedLogRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// The class of the component.
    pub class: &'static str,
    /// Every component in the world that has a log that can be told now.
    pub each: fn(&World, &mut dyn FnMut(Entity)),
    /// Which log it was before anyone wrote an entry: what the level brought,
    /// which every server and player has. Copies that differ in it do not
    /// exchange.
    pub base: fn(&World, Entity) -> u64,
    /// What this copy has besides. Asked at every tick, so it costs nothing
    /// while nothing is new.
    pub heads: fn(&World, Entity) -> Arc<Heads>,
    /// Hand `say` what a copy with `from` lacks, each author's entries in
    /// order, in pieces of at most [`MAX_PIECE`] bytes.
    pub since: fn(&World, Entity, from: &Heads, say: &mut dyn FnMut(Entries)),
    /// Take in entries that others wrote: all of one call are one change. Of
    /// each author they go on from what is here. Some at the beginning may be
    /// here already ([`Entries::known_to`]), and are passed over. `anew`: the
    /// log began again, so everything that [`heads`](Self::heads) counts here
    /// goes first, in the same change.
    pub hear: fn(&mut World, Entity, anew: bool, &[Entries]) -> Result<(), String>,
    /// What the log has come to: copies with the same base and heads have the
    /// same. It is an error if they do not.
    pub digest: fn(&World, Entity) -> u64,
}

impl pulsar_plugins::Contribution for ReplicatedLogRegistration {
    const CATEGORY: &'static str = "class.replicated_logs";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.class.to_string()
    }
}

pulsar_plugins::registration!(ReplicatedLogRegistration);

/// Every kind of log there is.
pub fn logs() -> impl Iterator<Item = &'static ReplicatedLogRegistration> {
    pulsar_plugins::registered::<ReplicatedLogRegistration>()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(author: u32, first: u32, count: u32) -> Entries {
        Entries {
            author,
            first,
            count,
            bytes: Vec::new(),
        }
    }

    #[test]
    fn a_copy_takes_only_what_goes_on_from_it() {
        let mut heads = Heads::from_iter([(7, 3)]);
        assert_eq!(heads.take(&entries(7, 5, 2)), None, "the fourth is missing");
        assert_eq!(heads.take(&entries(7, 1, 2)), Some(2));
        assert_eq!(heads.of(7), 3, "it had them");
        assert_eq!(heads.take(&entries(7, 2, 4)), Some(2));
        assert_eq!(heads.take(&entries(9, 1, 1)), Some(0));
        assert_eq!(heads, Heads::from_iter([(7, 5), (9, 1)]));
        assert_eq!(heads.take(&entries(8, 2, 1)), None);

        let other = Heads::from_iter([(7, 6), (8, 2)]);
        assert_eq!((heads.lacks(&other), other.lacks(&heads)), (3, 1));
        heads.join(&other);
        assert!(heads.covers(&other) && !other.covers(&heads));
    }
}
