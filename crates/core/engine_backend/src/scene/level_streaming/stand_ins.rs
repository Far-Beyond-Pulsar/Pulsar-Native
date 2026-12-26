//! What is drawn of the objects whose cells are out.
//!
//! The engine knows which objects are out; only a class's plugin knows what a
//! cheap far picture of one is. So a class may name a maker
//! ([`crate::scene::ClassSpec::stand_ins`]): while the level is split, on the
//! worker, it is shown every component of that class that streams, and what it
//! makes of them is put in the world once, on an entity of its own. From then
//! on only [`ObjectsOut`] changes, by the objects of a cell that came or went.

use std::any::Any;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use glam::DMat4;
use pulsar_scenedb::{Entity, World};

/// Makes the maker of one level's stand-ins ([`StandInMaker`]).
pub type StandIns = fn() -> Box<dyn StandInMaker>;

/// An object of the level that may leave the world.
#[derive(Clone, Copy, Debug)]
pub struct StandInObject<'a> {
    /// What [`ObjectsOut`] calls it.
    pub number: u32,
    /// Its `StableId`, under which it is found while it is in the world.
    pub id: &'a str,
    /// Where the level has it, in the world.
    pub transform: &'a DMat4,
}

/// Collects one class's stand-ins of a level, on the worker that prepares it.
pub trait StandInMaker {
    /// An enabled component of the class on a visible object that may stream.
    fn add(&mut self, object: StandInObject<'_>, component: &dyn Any);

    /// All were added. `streams` says which of the objects do stream: one that
    /// was added may still be kept in the world by something else. `None` when
    /// nothing is left to show.
    fn finish(self: Box<Self>, streams: &dyn Fn(u32) -> bool) -> Option<Box<dyn PlaceStandIns>>;
}

/// One class's stand-ins of a level, ready for its world.
pub trait PlaceStandIns: Send {
    /// Put them on `holder`, an entity that is gone when the level ends. Draw
    /// those of the objects `out` names, and go on following it.
    fn place(self: Box<Self>, world: &mut World, holder: Entity, out: ObjectsOut);
}

/// A class whose far objects are drawn while they are out
/// ([`crate::scene::ClassSpec::stand_ins`]).
pub struct StandInClassRegistration {
    pub origin: &'static str,
    pub class_name: &'static str,
    pub stand_ins: StandIns,
}

impl pulsar_plugins::Contribution for StandInClassRegistration {
    const CATEGORY: &'static str = "level.stand_in_class";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.class_name.to_string()
    }
}

pulsar_plugins::registration!(StandInClassRegistration);

/// The makers of the classes that have one, while a level is split.
pub(super) struct Makers(HashMap<&'static str, Box<dyn StandInMaker>>);

impl Makers {
    pub(super) fn registered() -> Self {
        Self(
            pulsar_plugins::registered::<StandInClassRegistration>()
                .map(|class| (class.class_name, (class.stand_ins)()))
                .collect(),
        )
    }

    pub(super) fn add(&mut self, class: &str, object: StandInObject<'_>, component: &dyn Any) {
        if let Some(maker) = self.0.get_mut(class) {
            maker.add(object, component);
        }
    }

    pub(super) fn finish(self, streams: &dyn Fn(u32) -> bool) -> Vec<Box<dyn PlaceStandIns>> {
        self.0
            .into_values()
            .filter_map(|maker| maker.finish(streams))
            .collect()
    }
}

/// Which streaming objects are out of the world and not destroyed. Clones
/// share it. Read from any thread with [`Self::read`].
#[derive(Clone, Default)]
pub struct ObjectsOut(Arc<Mutex<Out>>);

#[derive(Default)]
struct Out {
    /// By object number.
    out: Vec<bool>,
    /// The numbers that changed, oldest first, from `dropped` on.
    changed: Vec<u32>,
    /// Changes no longer in `changed`.
    dropped: u64,
}

/// How far a reader of [`ObjectsOut`] has read.
#[derive(Clone, Copy, Debug, Default)]
pub struct OutCursor(Option<u64>);

impl ObjectsOut {
    fn state(&self) -> MutexGuard<'_, Out> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn set(&self, objects: impl IntoIterator<Item = u32>, out: bool) {
        let mut state = self.state();
        for number in objects {
            let at = number as usize;
            if at >= state.out.len() {
                state.out.resize(at + 1, false);
            }
            if std::mem::replace(&mut state.out[at], out) != out {
                state.changed.push(number);
            }
        }
        // As long as the list of all objects: a reader that far behind reads
        // them all instead.
        if state.changed.len() > state.out.len().max(1024) {
            state.dropped += state.changed.len() as u64;
            state.changed.clear();
        }
    }

    /// Call `each` with every object that came or went since `cursor` and
    /// whether it is out now; at first, with every one that is out. One that
    /// changed twice may be named twice.
    pub fn read(&self, cursor: &mut OutCursor, mut each: impl FnMut(u32, bool)) {
        let state = self.state();
        let end = state.dropped + state.changed.len() as u64;
        match cursor.0.replace(end) {
            Some(read) if read >= state.dropped => {
                for number in &state.changed[(read - state.dropped) as usize..] {
                    each(*number, state.out[*number as usize]);
                }
            }
            missed => {
                for (number, out) in state.out.iter().enumerate() {
                    if *out || missed.is_some() {
                        each(number as u32, *out);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(out: &ObjectsOut, cursor: &mut OutCursor) -> Vec<(u32, bool)> {
        let mut read = Vec::new();
        out.read(cursor, |number, out| read.push((number, out)));
        read
    }

    #[test]
    fn a_reader_hears_what_changed_and_all_of_it_when_it_fell_behind() {
        let out = ObjectsOut::default();
        out.set([1, 3], true);
        let mut cursor = OutCursor::default();
        assert_eq!(read(&out, &mut cursor), [(1, true), (3, true)]);
        assert!(read(&out, &mut cursor).is_empty());
        out.set([3], true);
        assert!(read(&out, &mut cursor).is_empty(), "it was out already");
        out.set([3], false);
        assert_eq!(read(&out, &mut cursor), [(3, false)]);

        for _ in 0..600 {
            out.set([0], true);
            out.set([0], false);
        }
        out.set([2], true);
        assert_eq!(
            read(&out, &mut cursor),
            [(0, false), (1, true), (2, true), (3, false)]
        );
        assert!(read(&out, &mut cursor).is_empty());
    }
}
