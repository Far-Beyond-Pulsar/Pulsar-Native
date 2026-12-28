//! How far a component matters whose class reads that from files
//! ([`super::StreamingClassRegistration::reach_assets`]), for a tick, which must
//! not wait for the disk.
//!
//! The plan reads them on a worker. What play changed is measured again when it
//! is to leave: its components are decoded and their files read in the
//! background, and it stays in the world until that is done.
//!
//! An answer holds for as long as it is kept, also when the file changes while
//! the level plays: the level's cells were made of the old sizes too, and are
//! not made again.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash as _, Hasher as _};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde_json::Value;

use super::plan::{decodes, measured, own_reaches};
use super::run::LOOK_AGAIN_EVERY;
use super::StreamingClassRegistration;
use crate::scene::runtime_level::ComponentRecord;

/// From this many answers on, those that no one waits for are forgotten, and
/// nothing is looked up until there are fewer. A guess: far more than the
/// different components that wait at once, in some 300 KB.
const MOST: usize = 4096;

/// What waits looks at its answers at every turn, so what was not looked at for
/// two is not waited for.
const WAITED_FOR: Duration = Duration::from_secs(2 * LOOK_AGAIN_EVERY);

/// A class and the values of a component of it, by their hash. Not what tells
/// one instance from another: many objects show the same.
type Key = u64;

fn key_of(record: &ComponentRecord) -> Key {
    let mut hasher = DefaultHasher::new();
    record.class_name.hash(&mut hasher);
    match &record.data {
        Value::Object(fields) => {
            // Those that start with `__` are the instance's
            // (`pulsar_world_registry::instances`).
            for (name, value) in fields.iter().filter(|(name, _)| !name.starts_with("__")) {
                (name, value.to_string()).hash(&mut hasher);
            }
        }
        other => other.to_string().hash(&mut hasher),
    }
    hasher.finish()
}

#[derive(Clone, Copy)]
struct Answer {
    /// `None` until it is there, then what the class says.
    reach: Option<Option<f32>>,
    /// The game time when it was last looked at.
    looked_at: Duration,
}

#[derive(Default)]
struct Answers(HashMap<Key, Answer>);

impl Answers {
    /// The answer to `key`, if someone asked, which is waited for at `now`.
    fn look_at(&mut self, key: Key, now: Duration) -> Option<Answer> {
        let answer = self.0.get_mut(&key)?;
        answer.looked_at = now;
        Some(*answer)
    }

    /// Make room for the answers to `asked`, all of one unit, and say which of
    /// them to look up. None when there is no room: all of a unit or nothing, so
    /// that one with many components gets them too.
    fn expect<T>(&mut self, mut asked: Vec<(Key, T)>, now: Duration) -> Vec<(Key, T)> {
        if self.0.len() >= MOST {
            self.0
                .retain(|_, answer| answer.looked_at + WAITED_FOR >= now);
        }
        if self.0.len() >= MOST {
            return Vec::new();
        }
        asked.retain(|(key, _)| {
            let is_new = !self.0.contains_key(key);
            if is_new {
                let answer = Answer {
                    reach: None,
                    looked_at: now,
                };
                self.0.insert(*key, answer);
            }
            is_new
        });
        asked
    }
}

/// What was looked up while a level plays.
#[derive(Default)]
pub(super) struct LookedUp {
    answers: Arc<Mutex<Answers>>,
    /// The units that wait for an answer.
    waiting: HashMap<usize, Asked>,
}

/// What a unit that waits asked last.
struct Asked {
    /// Each component of it whose reach is read from files, with its class.
    of: Vec<(&'static str, Key)>,
    /// It is not what it asked first.
    has_changed: bool,
    /// By the answers of a look before it had to stay, so it asked again.
    was_refused: bool,
}

/// What a unit does by the reaches it asked for.
pub(super) enum Found {
    Leaves,
    /// By how far it went at the look before: it changes all the time.
    LeavesUnchecked,
    Stays,
    /// They are not known yet: look again later.
    NotYet,
}

impl LookedUp {
    /// For `unit`, at the game time `now`.
    pub(super) fn look(&mut self, unit: usize, now: Duration) -> Look<'_> {
        let classes = pulsar_plugins::registered::<StreamingClassRegistration>();
        let classes = classes.filter(|class| class.reach_assets.is_some());
        let before = self.waiting.remove(&unit);
        Look {
            unit,
            now,
            classes: classes.map(|class| class.class_name).collect(),
            fits_before: before.as_ref().is_some_and(|before| before.has_changed),
            before,
            asked: Vec::new(),
            missing: Vec::new(),
            is_complete: true,
            is_of_before: false,
            before_refuses: false,
            looked_up: self,
        }
    }

    /// Whether `unit` waits for an answer. Then play changed it.
    pub(super) fn is_awaited_by(&self, unit: usize) -> bool {
        self.waiting.contains_key(&unit)
    }

    /// `unit` is not to leave now: next time it asks anew.
    pub(super) fn forget(&mut self, unit: usize) {
        self.waiting.remove(&unit);
    }
}

/// A look at the answers that one unit needs.
pub(super) struct Look<'a> {
    looked_up: &'a mut LookedUp,
    unit: usize,
    now: Duration,
    /// Those whose reach is read from files.
    classes: HashSet<&'static str>,
    /// What the unit asked at the last look, if it waits.
    before: Option<Asked>,
    /// The answers to that count for what is not known: it changed again while
    /// it waited, and they were asked for.
    fits_before: bool,
    asked: Vec<(&'static str, Key)>,
    /// What no one asked for yet.
    missing: Vec<(Key, ComponentRecord)>,
    is_complete: bool,
    is_of_before: bool,
    /// One of those before had no known reach.
    before_refuses: bool,
}

impl Look<'_> {
    /// Whether the reach of `record` is read from files.
    pub(super) fn is_from_files(&self, record: &ComponentRecord) -> bool {
        self.classes.contains(record.class_name.as_str())
    }

    /// The reach of `record`, for a [`Tree`](super::plan::Tree); `None` when no
    /// file is read for it. One that is not known yet is given as 0, and
    /// [`Self::finish`] says that there was one.
    pub(super) fn reach_of(&mut self, record: &ComponentRecord) -> Option<Option<f32>> {
        let class = *self.classes.get(record.class_name.as_str())?;
        let key = key_of(record);
        let at = self.asked.len();
        self.asked.push((class, key));
        let mut answers = locked(&self.looked_up.answers);
        let answer = answers.look_at(key, self.now);
        if let Some(reach) = answer.and_then(|answer| answer.reach) {
            return Some(reach);
        }
        if answer.is_none() {
            self.missing.push((key, record.clone()));
        }
        if self.fits_before {
            let before = self.before.as_ref().and_then(|before| before.of.get(at));
            let before = before.filter(|(was, _)| *was == class);
            let before = before.and_then(|(_, key)| answers.look_at(*key, self.now));
            drop(answers);
            self.fits_before = before.is_some();
            if let Some(reach) = before.and_then(|before| before.reach) {
                // It says nothing of whether what it is now can come back.
                if !decodes(record) {
                    return Some(None);
                }
                self.is_of_before = true;
                self.before_refuses |= reach.is_none();
                return Some(reach.or(Some(0.0)));
            }
        }
        self.is_complete = false;
        Some(Some(0.0))
    }

    /// What the unit does, if by the reaches that were given it `may_leave`. What
    /// was not known is looked up in the background.
    ///
    /// What changes between any two looks would never find its answer. So the
    /// second time it has changed, those of the look before count. If they say
    /// that it stays, what it is now is asked first, but only once.
    pub(super) fn finish(self, may_leave: bool) -> Found {
        if self.is_complete && !self.is_of_before {
            return if may_leave {
                Found::Leaves
            } else {
                Found::Stays
            };
        }
        let waiting = &mut self.looked_up.waiting;
        let mut has_changed = false;
        let mut was_refused = false;
        if let Some(before) = self.before {
            let counts = self.fits_before && before.of.len() == self.asked.len();
            if counts && !self.is_complete {
                waiting.insert(self.unit, before);
                return Found::NotYet;
            }
            if counts && may_leave && !self.before_refuses {
                return Found::LeavesUnchecked;
            }
            if counts && before.was_refused {
                return Found::Stays;
            }
            has_changed = before.has_changed || before.of != self.asked;
            was_refused = before.was_refused || counts;
        }
        let asked = Asked {
            of: self.asked,
            has_changed,
            was_refused,
        };
        waiting.insert(self.unit, asked);
        let answers = &self.looked_up.answers;
        let missing = locked(answers).expect(self.missing, self.now);
        if !missing.is_empty() {
            let answers = Arc::clone(answers);
            editor_task_queue::pools::spawn_background(move || look_up(&answers, &missing));
        }
        Found::NotYet
    }
}

fn locked(answers: &Mutex<Answers>) -> MutexGuard<'_, Answers> {
    answers.lock().unwrap_or_else(PoisonError::into_inner)
}

fn look_up(answers: &Mutex<Answers>, records: &[(Key, ComponentRecord)]) {
    profiling::profile_scope!("level_streaming::look_up");
    let reaches = own_reaches();
    for (key, record) in records {
        // Not while the answers are locked: a tick may look at them.
        // A class that panics does not know its reach. Uncaught, the panic would
        // end the program.
        let measure = AssertUnwindSafe(|| measured(record, &reaches));
        let reach = catch_unwind(measure).unwrap_or_default();
        if let Some(answer) = locked(answers).0.get_mut(key) {
            answer.reach = Some(reach);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Full, it takes no more until some are not waited for, and then forgets
    /// only those. A unit never gets a part of what it needs.
    #[test]
    fn what_is_kept_has_a_limit() {
        let of = |keys: std::ops::Range<usize>| -> Vec<(Key, ())> {
            keys.map(|key| (key as Key, ())).collect()
        };
        let mut answers = Answers::default();
        let start = Duration::ZERO;
        assert_eq!(answers.expect(of(0..MOST - 1), start).len(), MOST - 1);
        assert!(answers.expect(of(0..10), start).is_empty(), "asked already");
        let more = answers.expect(of(MOST..MOST + 10), start);
        assert_eq!(more.len(), 10, "all of one unit");
        assert!(answers.expect(of(9000..9001), start).is_empty(), "full");

        let later = WAITED_FOR + Duration::from_secs(1);
        answers.0.get_mut(&7).unwrap().looked_at = later;
        assert_eq!(answers.expect(of(9000..9001), later).len(), 1);
        let mut left: Vec<Key> = answers.0.into_keys().collect();
        left.sort_unstable();
        assert_eq!(left, [7, 9000]);
    }
}
