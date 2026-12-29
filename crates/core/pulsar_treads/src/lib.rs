//! Where things press on the ground.
//!
//! A footprint, a rut, the sound of a step and grass that is trodden down all
//! ask the same: what came down where, how hard, and did it slide. Whoever
//! has something on the ground (a character's feet, a vehicle's wheels, a
//! crate) says so with a [`Tread`]. Whoever has a use for that reads them,
//! and names no kind.
//!
//! They are kept in [`Treads`], a component on an entity of its own. A reader
//! makes sure of it once ([`listen`]) and reads with a cursor of its own, so
//! any number of readers see each tread once, in whatever order the systems
//! run:
//!
//! ```ignore
//! // Once:
//! pulsar_treads::listen(world);
//! // Each frame:
//! if let Some(treads) = pulsar_treads::of(world) {
//!     treads.read(&mut self.cursor, |tread| { /* .. */ });
//! }
//! ```
//!
//! While nobody listens there is no log, and who treads writes nothing
//! ([`press`]).
//!
//! Most of what walks has no feet that anybody knows the place of. Where they
//! come down follows from how it goes: [`strides`].
//!
//! How deep something sinks where it treads is asked the other way round:
//! [`soft`].

use std::collections::VecDeque;

use glam::{DVec3, Vec3};
use pulsar_scenedb::{Entity, World};

pub mod soft;
pub mod strides;

/// Treads that are kept. A reader that comes later than this many misses the
/// oldest.
const KEPT: usize = 8192;

/// What presses on the ground.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// It comes down once and is then taken up: one tread for each step.
    Foot,
    /// It rolls: one tread for each frame in which it moves over the ground or
    /// slides on it.
    Wheel,
    /// It lies there or slides, as [`Kind::Wheel`].
    Body,
}

/// Something that pressed on the ground.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tread {
    /// The object it belongs to.
    pub who: Entity,
    /// Which foot or wheel of it.
    pub part: u16,
    pub kind: Kind,
    /// The middle of what touches the ground, in the world.
    pub at: DVec3,
    /// How far it came over the ground since its last tread, metres: it pressed
    /// all the way from `at - went`. Nothing for a foot. What the ground itself
    /// does (a planet that turns, a ship) is not in it.
    pub went: Vec3,
    /// Away from the ground there, of unit length.
    pub up: Vec3,
    /// Along its length, of unit length and level with the ground.
    pub forward: Vec3,
    /// Its length and width, metres.
    pub size: [f32; 2],
    /// Newtons.
    pub load: f32,
    /// How fast it slides over the ground, m/s: a wheel that spins on the
    /// spot slides backward.
    pub slides: Vec3,
    /// How fast what it belongs to goes over the ground, or came down on it,
    /// m/s.
    pub speed: f32,
    /// It came down from the air: a jump that ends, a wheel after a hill.
    pub lands: bool,
}

/// The treads of a world, oldest first.
#[derive(Debug, Default)]
pub struct Treads {
    kept: VecDeque<Tread>,
    /// How many there were before the first one that is kept.
    gone: u64,
}

impl Treads {
    pub fn press(&mut self, tread: Tread) {
        if self.kept.len() == KEPT {
            self.kept.pop_front();
            self.gone += 1;
        }
        self.kept.push_back(tread);
    }

    /// Those since `cursor`, which a reader keeps, from 0 on.
    pub fn read(&self, cursor: &mut u64, visit: impl FnMut(&Tread)) {
        let next = self.gone + self.kept.len() as u64;
        // A cursor from another world's log starts over.
        let seen = if *cursor > next { 0 } else { *cursor };
        let first = seen.saturating_sub(self.gone) as usize;
        self.kept.range(first..).for_each(visit);
        *cursor = next;
    }

    /// Where a reader that wants only what comes next starts.
    pub fn end(&self) -> u64 {
        self.gone + self.kept.len() as u64
    }
}

fn home(world: &World) -> Option<Entity> {
    world.query::<&Treads>().next().map(|(home, _)| home)
}

/// From now on treads are kept in `world`.
pub fn listen(world: &mut World) {
    if home(world).is_none() {
        let home = world.spawn();
        world.insert(home, Treads::default());
    }
}

/// The treads of `world`, while somebody listens.
pub fn of(world: &World) -> Option<&Treads> {
    world.query::<&Treads>().next().map(|(_, treads)| treads)
}

/// `treads` were made, if anybody listens.
pub fn press(world: &mut World, treads: impl IntoIterator<Item = Tread>) {
    let mut treads = treads.into_iter().peekable();
    if treads.peek().is_none() {
        return;
    }
    let Some(home) = home(world) else { return };
    if let Some(mut log) = world.get_mut::<Treads>(home) {
        treads.for_each(|tread| log.press(tread));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tread(who: Entity, part: u16) -> Tread {
        Tread {
            who,
            part,
            kind: Kind::Foot,
            at: DVec3::ZERO,
            went: Vec3::ZERO,
            up: Vec3::Y,
            forward: Vec3::Z,
            size: [0.28, 0.1],
            load: 800.0,
            slides: Vec3::ZERO,
            speed: 1.4,
            lands: false,
        }
    }

    fn read(world: &World, cursor: &mut u64) -> Vec<u16> {
        let mut parts = Vec::new();
        of(world)
            .unwrap()
            .read(cursor, |tread| parts.push(tread.part));
        parts
    }

    #[test]
    fn nothing_is_kept_until_somebody_listens() {
        let mut world = World::new();
        let who = world.spawn();
        press(&mut world, [tread(who, 0)]);
        assert!(of(&world).is_none());
        listen(&mut world);
        listen(&mut world);
        assert_eq!(world.query::<&Treads>().count(), 1);
        press(&mut world, [tread(who, 1)]);
        assert_eq!(read(&world, &mut 0), [1]);
    }

    #[test]
    fn every_reader_sees_each_tread_once() {
        let mut world = World::new();
        let who = world.spawn();
        listen(&mut world);
        let (mut early, mut late) = (0, 0);
        press(&mut world, [tread(who, 0), tread(who, 1)]);
        assert_eq!(read(&world, &mut early), [0, 1]);
        press(&mut world, [tread(who, 2)]);
        assert_eq!(read(&world, &mut early), [2]);
        assert!(read(&world, &mut early).is_empty());
        assert_eq!(read(&world, &mut late), [0, 1, 2]);
    }

    #[test]
    fn a_reader_that_is_too_late_misses_the_oldest() {
        let mut treads = Treads::default();
        let who = World::new().spawn();
        for part in 0..KEPT as u16 + 3 {
            treads.press(tread(who, part));
        }
        let mut parts = Vec::new();
        treads.read(&mut 0, |tread| parts.push(tread.part));
        assert_eq!((parts.len(), parts[0]), (KEPT, 3));
        // Another level's log is shorter than what this reader had seen.
        let mut cursor = treads.end();
        let mut fresh = Treads::default();
        fresh.press(tread(who, 7));
        let mut parts = Vec::new();
        fresh.read(&mut cursor, |tread| parts.push(tread.part));
        assert_eq!((parts, cursor), (vec![7], 1));
    }
}
