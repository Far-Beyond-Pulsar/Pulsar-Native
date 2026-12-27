//! What is drawn of the objects whose cells are out.
//!
//! The engine knows which objects are out; only a class's plugin knows what a
//! cheap far picture of one is. So a class may name a maker
//! ([`crate::scene::ClassSpec::stand_ins`]): while the level is split, on the
//! worker or for its package, it is shown every component of that class that
//! streams, and what it makes of them is put in the world once, on an entity of
//! its own. From then on only [`ObjectsOut`] changes, by the objects of a cell
//! that came or went.
//!
//! What is in a space that moves has none: its stand-ins would stay behind.

use std::any::Any;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use glam::DMat4;
use pulsar_scenedb::{Entity, World};
use serde_json::Value;

/// How a class makes its stand-ins.
#[derive(Clone, Copy)]
pub struct StandIns {
    /// The maker of one level's.
    pub maker: fn() -> Box<dyn StandInMaker>,
    /// What [`PlaceStandIns::write`] wrote; `None` when it cannot be read.
    pub read: fn(&Value) -> Option<Box<dyn PlaceStandIns>>,
}

/// An object of the level that may leave the world.
#[derive(Clone, Copy, Debug)]
pub struct StandInObject<'a> {
    /// Its place in the level's file.
    pub index: usize,
    /// Its `StableId`, under which it is found while it is in the world.
    pub id: &'a str,
    /// Where the level has it, in the world.
    pub transform: &'a DMat4,
}

/// Collects one class's stand-ins of a level, on the worker that prepares it.
pub trait StandInMaker {
    /// An enabled component of the class on a visible object that may stream.
    fn add(&mut self, object: StandInObject<'_>, component: &dyn Any);

    /// All were added. `number` says what [`ObjectsOut`] calls the object at an
    /// index; `None` for one that something else keeps in the world. `None`
    /// when nothing is left to show.
    fn finish(
        self: Box<Self>,
        number: &dyn Fn(usize) -> Option<u32>,
    ) -> Option<Box<dyn PlaceStandIns>>;
}

/// One class's stand-ins of a level, ready for its world.
pub trait PlaceStandIns: Send {
    /// Put them on `holder`, an entity that is gone when the level ends. Draw
    /// those of the objects `out` names, and go on following it.
    fn place(self: Box<Self>, world: &mut World, holder: Entity, out: ObjectsOut);

    /// For a level's package, which is not split again when it starts: what
    /// [`StandIns::read`] takes.
    fn write(&self) -> Value;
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

/// The stand-ins of the class with this name.
pub(super) type OfClass = (String, Box<dyn PlaceStandIns>);

/// Those a package has. A class that is not there any more has none.
pub(super) fn read(written: &[(String, Value)]) -> Vec<OfClass> {
    let classes: Vec<_> = pulsar_plugins::registered::<StandInClassRegistration>().collect();
    let of = |(name, written): &(String, Value)| {
        let class = classes.iter().find(|class| class.class_name == name)?;
        let made = (class.stand_ins.read)(written);
        if made.is_none() {
            tracing::warn!("The far stand-ins of the level's {name} could not be read");
        }
        Some((name.clone(), made?))
    };
    written.iter().filter_map(of).collect()
}

/// The makers of the classes that have one, while a level is split.
pub(super) struct Makers(HashMap<&'static str, Box<dyn StandInMaker>>);

impl Makers {
    pub(super) fn registered() -> Self {
        Self(
            pulsar_plugins::registered::<StandInClassRegistration>()
                .map(|class| (class.class_name, (class.stand_ins.maker)()))
                .collect(),
        )
    }

    pub(super) fn add(&mut self, class: &str, object: StandInObject<'_>, component: &dyn Any) {
        if let Some(maker) = self.0.get_mut(class) {
            maker.add(object, component);
        }
    }

    pub(super) fn finish(self, number: &dyn Fn(usize) -> Option<u32>) -> Vec<OfClass> {
        let made = |(class, maker): (&str, Box<dyn StandInMaker>)| {
            Some((class.to_owned(), maker.finish(number)?))
        };
        let mut all: Vec<_> = self.0.into_iter().filter_map(made).collect();
        // The same level gives the same package.
        all.sort_by(|a, b| a.0.cmp(&b.0));
        all
    }
}

/// Which streaming objects are out of the world and as the level has them.
/// Clones share it. Read from any thread with [`Self::read`].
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
