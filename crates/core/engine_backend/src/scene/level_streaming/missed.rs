//! What scripts looked for in vain only because its cell is out.
//!
//! A lookup that finds nothing notes it here ([`by_id`], [`by_name`]); one that
//! finds its object does not come here at all. Once a tick the level's
//! streaming, which knows what is out, says what there is to say of them
//! ([`LevelStreaming::missed`]).

use std::collections::{BTreeSet, HashSet};
use std::sync::{Mutex, PoisonError};

use pulsar_scenedb::stream::ChunkId;
use pulsar_scenedb::World;

use super::run::Presence;
use super::LevelStreaming;

/// How many lookups are noted between two ticks.
const MOST_NOTED: usize = 256;
/// How many objects are told of while a level plays: a script that looks for
/// all of them must not fill the log.
const MOST_TOLD: usize = 64;

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Missed {
    Id(String),
    Name(String),
}

#[derive(Default)]
struct State {
    streams: bool,
    missed: BTreeSet<Missed>,
}

/// The world's lookups, beside it, as the sources are.
#[derive(Default)]
struct Shared(Mutex<State>);

fn with_state<R>(world: &World, run: impl FnOnce(&mut State) -> R) -> R {
    let shared = world.extension::<Shared>();
    let mut state = shared.0.lock().unwrap_or_else(PoisonError::into_inner);
    run(&mut state)
}

fn note(world: &World, missed: impl FnOnce() -> Missed) {
    with_state(world, |state| {
        if state.streams && state.missed.len() < MOST_NOTED {
            state.missed.insert(missed());
        }
    });
}

/// A script found no object with the id `stable_id`.
pub fn by_id(world: &World, stable_id: &str) {
    note(world, || Missed::Id(stable_id.to_owned()));
}

/// A script found no object called `name`.
pub fn by_name(world: &World, name: &str) {
    note(world, || Missed::Name(name.to_owned()));
}

/// For the game, when a level begins, whether it `streams`, and when it ends:
/// where nothing is ever out, nothing is noted.
pub fn listen(world: &World, streams: bool) {
    with_state(world, |state| {
        *state = State {
            streams,
            missed: BTreeSet::new(),
        };
    });
}

/// FNV-1a: a package has the names' hashes, so they do not change with the
/// toolchain.
pub(super) fn hash_of(text: &str) -> u64 {
    hash_on(HASH_OF_NOTHING, text.as_bytes())
}

/// Where [`hash_on`] starts.
pub(super) const HASH_OF_NOTHING: u64 = 0xcbf2_9ce4_8422_2325;

/// `hash`, of what came before `bytes`, with `bytes` in it too.
pub(super) fn hash_on(hash: u64, bytes: &[u8]) -> u64 {
    bytes.iter().fold(hash, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// A streaming object by its name. Hashes: the texts of a large level would
/// take more memory than what is in the world of it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Named {
    /// [`hash_of`] its name.
    pub(super) name: u64,
    /// [`hash_of`] its id.
    pub(super) id: u64,
    pub(super) unit: usize,
}

/// What was said already.
#[derive(Default)]
pub(super) struct Told {
    /// [`hash_of`] the ids of the objects, and the names they were looked for by.
    texts: HashSet<u64>,
    objects: usize,
}

impl LevelStreaming {
    /// What to warn of, since the last call: objects that scripts looked for
    /// and that are in the level, but out of the world because nothing is near
    /// them. Each is told of once. Nothing is said of an object that play
    /// destroyed or that is in a layer that is off: that is play's doing. While
    /// cells still come and go, the lookups wait: their object may be on its way.
    /// Call it before [`Self::step`], while the world is as the scripts saw it.
    pub fn missed(&mut self, world: &World) -> Vec<String> {
        if !self.is_done() {
            return Vec::new();
        }
        let missed = with_state(world, |state| std::mem::take(&mut state.missed));
        let mut warnings = Vec::new();
        for missed in missed {
            if self.told_missed.objects == MOST_TOLD {
                break;
            }
            let (what, text) = match &missed {
                Missed::Id(id) => ("with the id", id),
                Missed::Name(name) => ("named", name),
            };
            if self.told_missed.texts.contains(&hash_of(text)) {
                continue;
            }
            let Some(id) = self.object_out(&missed) else {
                continue;
            };
            let is_new = !self.told_missed.texts.contains(&id);
            self.told_missed.texts.extend([id, hash_of(text)]);
            if !is_new {
                continue;
            }
            self.told_missed.objects += 1;
            let mut warning = format!(
                "A script looked for the object {what} {text:?} and found nothing: it is in the \
                 level, but its part of the level is not loaded because nothing is near it. Turn \
                 on Always Loaded for the object in the Properties panel, or ask for the place \
                 with Add Streaming Source and look again when Is Area Ready says so."
            );
            if self.told_missed.objects == MOST_TOLD {
                warning.push_str(" There may be more such objects; this level tells of no others.");
            }
            warnings.push(warning);
        }
        warnings
    }

    /// The object that `missed` would have found if its cell were in, by
    /// [`hash_of`] its id.
    fn object_out(&self, missed: &Missed) -> Option<u64> {
        match missed {
            Missed::Id(id) => {
                let unit = *self.plan.unit_of.get(id)?;
                let is_out = self.is_far(unit) && !self.destroyed.contains(id);
                is_out.then(|| hash_of(id))
            }
            Missed::Name(name) => {
                let name = hash_of(name);
                let names = &self.plan.names;
                let first = names.partition_point(|named| named.name < name);
                let same = names[first..].iter().take_while(|named| named.name == name);
                let mut out = same.filter(|named| self.is_far(named.unit)).peekable();
                out.peek()?;
                let gone: HashSet<u64> = self.destroyed.iter().map(|id| hash_of(id)).collect();
                out.find(|named| !gone.contains(&named.id))
                    .map(|named| named.id)
            }
        }
    }

    /// Whether `unit` is out because nothing is near it, once all that is wanted
    /// is in. A cell that only its layer holds back is wanted from everywhere: if
    /// it is still out, it could not be loaded, and the log has that already.
    fn is_far(&self, unit: usize) -> bool {
        let is_far = |cell: usize| {
            self.is_on(cell) && self.plan.cells[cell].place.0 != i32::from(ChunkId::FIXED)
        };
        self.units[unit] == Presence::Out && self.cell_with(unit).is_some_and(is_far)
    }
}
