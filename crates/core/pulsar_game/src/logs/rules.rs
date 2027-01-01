//! How the copies of a log on the servers of one world become the same,
//! whoever wrote what, whichever server was away and in whatever order they
//! hear of each other.
//!
//! 1. A server tells all others what is new of its own at once
//!    ([`Says::Entries`]).
//! 2. It says how many entries of each author it has ([`Says::Heads`]): to
//!    one it meets, and to all at most every [`APART_US`] while that changes.
//! 3. One that has fewer asks one that has more ([`Says::Want`]), one at a
//!    time, and gets what it lacks. So two servers that only reach each other
//!    through a third hear of each other too, and one that was away gets
//!    everything once and not from every other.
//! 4. A copy takes entries of an author only if they go on from what it has. It
//!    drops others, and knows then that whoever sent them has more.
//! 5. What moves to a server that was away waits until that has what those it
//!    meets have ([`Rules::is_behind`]), and a server closes its store for good
//!    only when that of another has what it has ([`Rules::is_stored_by`]).
//!
//! A gateway follows the same rules, but writes nothing and is asked nothing
//! ([`Rules::listener`]). It can be the only one left that has what a server
//! wrote just before it crashed, and its players see that. So it keeps what no
//! store is known to have, and tells it to the servers if none of them has it.
//!
//! Nothing here knows of a network, a world or what is in a log: [`Rules`] says
//! what to say to whom, and is told what came.

use std::collections::BTreeMap;
use std::sync::Arc;

use bincode::{Decode, Encode};
use pulsar_class::replication::{Entries, Heads};

use super::Name;

/// So long at least is between two [`Says::Heads`] of a log to everyone.
pub(crate) const APART_US: u64 = 1_000_000;

/// How long who was asked may say nothing before another one is.
const PATIENCE_US: u64 = 5_000_000;

/// How long after a meeting a server may count as behind: one that cannot catch
/// up goes on without.
pub(crate) const CATCH_UP_US: u64 = 5_000_000;

/// What servers say to each other of logs. `base`: which log it is of that name
/// ([`Here::base`]).
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub(crate) enum Says {
    /// Say what you have, of every log.
    Hello,
    Heads {
        log: Name,
        base: u64,
        heads: Heads,
        /// What the store of the sender has of it for sure.
        stored: Heads,
        /// What the entries come to, by who can read them.
        digest: u64,
    },
    /// Say what a copy with `heads` lacks.
    Want { log: Name, base: u64, heads: Heads },
    Entries {
        log: Name,
        base: u64,
        entries: Entries,
    },
}

/// A copy of a log on this server.
pub(crate) struct Here {
    /// What the log was before anyone wrote to it, and of which level: copies
    /// that differ in it are of two logs.
    pub base: u64,
    pub heads: Arc<Heads>,
}

/// Where this server has its logs.
pub(crate) trait Shelf {
    /// Hand over every log there is.
    fn look(&mut self, here: &mut dyn FnMut(&Name, Here));
    fn digest(&self, log: &Name) -> u64;
    /// What a copy with `from` lacks of `log`.
    fn since(&self, log: &Name, from: &Heads, say: &mut dyn FnMut(Entries));
}

/// What another server said it has of a log.
#[derive(Default)]
struct Claim {
    base: u64,
    heads: Heads,
    /// What its store has for sure.
    stored: Heads,
}

/// Another server.
#[derive(Default)]
struct Other {
    claims: BTreeMap<Name, Claim>,
    /// When it was met last.
    met_at: Option<u64>,
}

impl Other {
    /// What it said of the log `name`, if that is the one of `base`.
    fn claim(&self, name: &Name, base: u64) -> Option<&Claim> {
        self.claims.get(name).filter(|claim| claim.base == base)
    }
}

struct Asked<P> {
    whom: P,
    /// What it had when it was asked.
    until: Heads,
    /// When it was, or said something of it last.
    at: u64,
}

struct Log<P> {
    base: u64,
    /// What is here. All of it that was written here was told.
    heads: Arc<Heads>,
    /// The others are to hear what is here, once it is time.
    is_news: bool,
    told_at: Option<u64>,
    asked: Option<Asked<P>>,
    /// The component did not take what came: it would not take it again.
    refused: bool,
    /// An error about it was logged.
    complained: bool,
    /// What the store has (for a listener: any store it heard of), and what the
    /// cut on its way there has.
    stored: Arc<Heads>,
    cut: Option<Arc<Heads>>,
    /// Heard, and not handed over yet.
    came: Vec<Entries>,
    /// What a listener has and no store is known to have, and when it last told
    /// some of it to the servers, which had lost it.
    kept: Vec<Entries>,
    gave_at: Option<u64>,
}

/// See the module doc. `P` is who the others are.
pub(crate) struct Rules<P> {
    others: BTreeMap<P, Other>,
    logs: BTreeMap<Name, Log<P>>,
    listens: bool,
}

impl<P> Default for Rules<P> {
    fn default() -> Self {
        Self {
            others: BTreeMap::new(),
            logs: BTreeMap::new(),
            listens: false,
        }
    }
}

impl<P: Copy + Ord + std::fmt::Debug> Rules<P> {
    /// For one who only wants to have the logs, and has them for others that do
    /// not say anything here.
    pub fn listener() -> Self {
        Self {
            listens: true,
            ..Self::default()
        }
    }

    /// `other` is there and knows nothing of this server.
    pub fn met(&mut self, other: P, shelf: &impl Shelf, now: u64, mut say: impl FnMut(P, Says)) {
        let anew = Other {
            met_at: Some(now),
            ..Other::default()
        };
        self.others.insert(other, anew);
        self.forget_question_to(other);
        if self.listens {
            return;
        }
        for (name, log) in &mut self.logs {
            // It may have what makes the difference.
            log.refused = false;
            say(other, log.says(name, shelf));
        }
    }

    /// `other` is not there any more.
    pub fn lost(&mut self, other: P) {
        self.others.remove(&other);
        self.forget_question_to(other);
    }

    fn forget_question_to(&mut self, other: P) {
        for log in self.logs.values_mut() {
            log.asked.take_if(|asked| asked.whom == other);
        }
    }

    /// See what is new here: tell the others of it, and ask for what is
    /// missing. `now` is in microseconds.
    pub fn look(&mut self, shelf: &mut impl Shelf, now: u64, mut say: impl FnMut(P, Says)) {
        let mut before = std::mem::take(&mut self.logs);
        let mut grown = Vec::new();
        shelf.look(&mut |name, here| {
            let known = before.remove(name).filter(|log| log.base == here.base);
            let log = match known {
                Some(mut log) => {
                    if !Arc::ptr_eq(&log.heads, &here.heads) && log.heads != here.heads {
                        let told = std::mem::replace(&mut log.heads, here.heads);
                        if !log.heads.covers(&told) {
                            log.complained = true;
                            let Name { object, class, .. } = name;
                            tracing::error!(
                                object,
                                class,
                                "Entries of a log are gone, which the other servers have"
                            );
                        }
                        grown.push((name.clone(), told));
                        (log.is_news, log.refused) = (true, false);
                    }
                    log
                }
                None => Log::new(here),
            };
            self.logs.insert(name.clone(), log);
        });
        if !self.listens {
            for (name, told) in grown {
                let base = self.logs[&name].base;
                shelf.since(&name, &told, &mut |entries| {
                    for other in self.others.keys() {
                        let (log, entries) = (name.clone(), entries.clone());
                        say(*other, Says::Entries { log, base, entries });
                    }
                });
            }
            for (name, log) in &mut self.logs {
                let is_time = log.told_at.is_none_or(|at| now >= at + APART_US);
                if !log.is_news || !is_time || self.others.is_empty() {
                    continue;
                }
                (log.is_news, log.told_at) = (false, Some(now));
                let says = log.says(name, shelf);
                for other in self.others.keys() {
                    say(*other, says.clone());
                }
            }
        } else {
            self.give_back(now, &mut say);
        }
        self.ask(now, say);
    }

    /// Tell the servers what only this listener still has.
    fn give_back(&mut self, now: u64, mut say: impl FnMut(P, Says)) {
        for (name, log) in &mut self.logs {
            let is_time = log.gave_at.is_none_or(|at| now >= at + PATIENCE_US);
            if log.kept.is_empty() || !is_time {
                continue;
            }
            let others = self.others.iter();
            let have: Vec<_> = others
                .filter_map(|(other, it)| Some((*other, &it.claim(name, log.base)?.heads)))
                .collect();
            for entries in &log.kept {
                let author = entries.author;
                if have.iter().any(|(_, has)| has.of(author) >= entries.last()) {
                    continue;
                }
                for (other, _) in &have {
                    let (log, base) = (name.clone(), log.base);
                    let entries = entries.clone();
                    say(*other, Says::Entries { log, base, entries });
                }
                log.gave_at = Some(now);
            }
        }
    }

    /// Ask for what others have and this one lacks.
    fn ask(&mut self, now: u64, mut say: impl FnMut(P, Says)) {
        for (name, log) in &mut self.logs {
            let mut silent = None;
            if let Some(asked) = &log.asked {
                if !log.heads.covers(&asked.until) {
                    if now < asked.at + PATIENCE_US {
                        continue;
                    }
                    silent = Some(asked.whom);
                }
                log.asked = None;
            }
            if log.refused {
                continue;
            }
            let others = self.others.iter();
            let have = others.filter_map(|(other, it)| {
                let claim = it.claim(name, log.base)?;
                let more = log.heads.lacks(&claim.heads);
                (more > 0).then_some((*other, more, claim))
            });
            // Who did not answer is asked again only if nobody else has it.
            let best = have.max_by_key(|(other, more, _)| (silent != Some(*other), *more));
            let Some((whom, _, claim)) = best else {
                continue;
            };
            log.asked = Some(Asked {
                whom,
                until: claim.heads.clone(),
                at: now,
            });
            let want = Says::Want {
                log: name.clone(),
                base: log.base,
                heads: Heads::clone(&log.heads),
            };
            say(whom, want);
        }
    }

    /// Take what `other` said. What is new of it waits in
    /// [`came`](Self::came).
    pub fn hear(
        &mut self,
        other: P,
        says: Says,
        shelf: &impl Shelf,
        now: u64,
        mut say: impl FnMut(P, Says),
    ) {
        match says {
            Says::Hello => self.met(other, shelf, now, say),
            Says::Heads {
                log: name,
                base,
                heads,
                stored,
                digest,
            } => {
                if let Some(log) = self.logs.get_mut(&name) {
                    let why = if log.base != base {
                        "is of another version of the level, or still in another one"
                    } else if !self.listens
                        && log.came.is_empty()
                        && *log.heads == heads
                        && shelf.digest(&name) != digest
                    {
                        "came to something else with the same entries"
                    } else {
                        ""
                    };
                    if !why.is_empty() && !std::mem::replace(&mut log.complained, true) {
                        let Name { object, class, .. } = &name;
                        tracing::error!(?other, object, class, "The other server's log {why}");
                    }
                    if self.listens && log.base == base {
                        Arc::make_mut(&mut log.stored).join(&stored);
                        let stored = &log.stored;
                        log.kept.retain(|it| it.last() > stored.of(it.author));
                    }
                }
                let claim = Claim {
                    base,
                    heads,
                    stored,
                };
                self.others
                    .entry(other)
                    .or_default()
                    .claims
                    .insert(name, claim);
            }
            Says::Want {
                log: name,
                base,
                heads,
            } => {
                if self.logs.get(&name).is_some_and(|log| log.base == base) {
                    shelf.since(&name, &heads, &mut |entries| {
                        let log = name.clone();
                        say(other, Says::Entries { log, base, entries });
                    });
                }
            }
            Says::Entries {
                log: name,
                base,
                entries,
            } => {
                let claims = &mut self.others.entry(other).or_default().claims;
                let claim = claims.entry(name.clone()).or_default();
                if claim.base != base {
                    *claim = Claim {
                        base,
                        ..Claim::default()
                    };
                }
                if claim.heads.of(entries.author) < entries.last() {
                    claim.heads.set(entries.author, entries.last());
                }
                let log = self.logs.get_mut(&name);
                if let Some(log) = log.filter(|log| log.base == base) {
                    if let Some(asked) = log.asked.as_mut().filter(|asked| asked.whom == other) {
                        asked.at = now;
                    }
                    log.came.push(entries);
                }
            }
        }
    }

    /// What was heard and goes on from what is here, for each log. Say with
    /// [`took`](Self::took) what became of it before the next look.
    pub fn came(&mut self) -> Vec<(Name, Vec<Entries>)> {
        let mut all = Vec::new();
        for (name, log) in &mut self.logs {
            let mut heads = Heads::clone(&log.heads);
            let mut came = std::mem::take(&mut log.came);
            came.retain(|entries| {
                let known = heads.take(entries);
                known.is_some_and(|known| known < entries.count)
            });
            if !came.is_empty() {
                all.push((name.clone(), came));
            }
        }
        all
    }

    /// The log `name` took `entries`, which came for it; `None`: it did not take
    /// them. What was written here meanwhile is not among them, so that the next
    /// look finds it new.
    pub fn took(&mut self, name: &Name, entries: Option<&[Entries]>) {
        let Some(log) = self.logs.get_mut(name) else {
            return;
        };
        let Some(entries) = entries else {
            log.refused = true;
            return;
        };
        let heads = Arc::make_mut(&mut log.heads);
        entries.iter().for_each(|entries| {
            heads.take(entries);
        });
        if self.listens {
            let stored = &log.stored;
            let new = entries.iter().filter(|it| it.last() > stored.of(it.author));
            log.kept.extend(new.cloned());
        }
        log.is_news = true;
    }

    /// Whether a server that was met just now has something that is not here yet.
    /// What such a server says of its logs comes before all that moves from it.
    pub fn is_behind(&self, now: u64) -> bool {
        let lately = |at: u64| now < at + CATCH_UP_US;
        let others = self.others.values();
        let mut others = others.filter(|other| other.met_at.is_some_and(lately));
        others.any(|other| {
            let mut logs = self.logs.iter();
            logs.any(|(name, log)| {
                let claim = other.claim(name, log.base);
                claim.is_some_and(|claim| !log.heads.covers(&claim.heads))
            })
        })
    }

    /// Whether the store of `other` is known to have `heads` of the log `name`.
    pub fn is_stored_by(&self, other: P, name: &Name, heads: &Heads) -> bool {
        let claim = || {
            let base = self.logs.get(name)?.base;
            self.others.get(&other)?.claim(name, base)
        };
        heads.is_empty() || claim().is_some_and(|claim| claim.stored.covers(heads))
    }

    /// The world as it is now goes to the store.
    pub fn cut(&mut self) {
        for log in self.logs.values_mut() {
            log.cut = Some(Arc::clone(&log.heads));
        }
    }

    /// The store has the last cut.
    pub fn kept(&mut self) {
        for log in self.logs.values_mut() {
            if let Some(cut) = log.cut.take().filter(|cut| *cut != log.stored) {
                (log.stored, log.is_news) = (cut, true);
            }
        }
    }
}

impl<P> Log<P> {
    fn new(here: Here) -> Self {
        Self {
            base: here.base,
            heads: here.heads,
            is_news: true,
            told_at: None,
            asked: None,
            refused: false,
            complained: false,
            stored: Arc::default(),
            cut: None,
            came: Vec::new(),
            kept: Vec::new(),
            gave_at: None,
        }
    }

    fn says(&self, name: &Name, shelf: &impl Shelf) -> Says {
        Says::Heads {
            log: name.clone(),
            base: self.base,
            heads: Heads::clone(&self.heads),
            stored: Heads::clone(&self.stored),
            digest: shelf.digest(name),
        }
    }
}

#[cfg(test)]
#[path = "rules_tests.rs"]
mod tests;
