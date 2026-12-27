//! Where the level has more than the world does.
//!
//! A level may be in the world in part: the editor leaves closed regions in
//! their files, and a level that streams has only what is near. What is solid
//! there is not known. Who derives something from solid things for good (a
//! navmesh that is saved) asks here, and keeps what it has of such a place in
//! place of deriving it from half of the level.
//!
//! Whoever leaves something out says so: the editor's level, or the game's.

use std::sync::{Arc, Mutex, PoisonError};

use pulsar_scenedb::World;

/// A rectangle of the ground plane, by its lowest and highest x and z.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub min: [f64; 2],
    pub max: [f64; 2],
}

impl Area {
    /// All there is.
    pub const EVERYWHERE: Self = Self {
        min: [f64::NEG_INFINITY; 2],
        max: [f64::INFINITY; 2],
    };

    pub fn touches(&self, min: [f64; 2], max: [f64; 2]) -> bool {
        (0..2).all(|axis| self.min[axis] < max[axis] && self.max[axis] > min[axis])
    }
}

#[derive(Default)]
struct Absent(Mutex<Arc<[Area]>>);

/// The places of the level that are not in `world` as a whole. It is the same
/// allocation until they change.
pub fn areas(world: &World) -> Arc<[Area]> {
    let absent = world.extension::<Absent>();
    let areas = absent.0.lock().unwrap_or_else(PoisonError::into_inner);
    Arc::clone(&areas)
}

/// The places are `areas` now, in place of those before.
pub fn set(world: &World, areas: &[Area]) {
    let absent = world.extension::<Absent>();
    let mut now = absent.0.lock().unwrap_or_else(PoisonError::into_inner);
    if **now != *areas {
        *now = areas.into();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_world_says_what_it_does_not_have() {
        let world = World::new();
        assert!(areas(&world).is_empty());
        let one = Area {
            min: [0.0, 512.0],
            max: [512.0, 1024.0],
        };
        set(&world, &[one]);
        let now = areas(&world);
        set(&world, &[one]);
        assert!(Arc::ptr_eq(&now, &areas(&world)), "nothing changed");
        assert!(now[0].touches([500.0, 0.0], [530.0, 513.0]));
        assert!(!now[0].touches([512.0, 512.0], [530.0, 530.0]), "beside it");
        assert!(Area::EVERYWHERE.touches([1.0e9, 1.0e9], [1.0e9, 1.0e9]));
        set(&world, &[]);
        assert!(areas(&world).is_empty());
    }
}
