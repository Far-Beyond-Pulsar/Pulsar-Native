//! Camera cuts that game code asks for.
//!
//! Looking through another camera is a cut by itself, so the renderer starts
//! its history over there without being told. A camera that jumps (its object
//! is teleported, or gameplay moves the camera it pushes to another place)
//! keeps its identity, and only the code that moved it knows. It says so with
//! [`cut`]. The count is on the world, so every view of that world sees it,
//! and it travels with the camera to each renderer.

use pulsar_scenedb::World;

/// The number of cuts asked for, on an entity of its own.
#[derive(Clone, Copy, Default)]
struct CameraCuts(u64);

/// The next frame of `world`'s views starts a new shot: nothing drawn before
/// it is history.
pub fn cut(world: &mut World) {
    let place = world
        .query::<&CameraCuts>()
        .next()
        .map(|(entity, cuts)| (entity, cuts.0));
    let (entity, cuts) = place.unwrap_or_else(|| (world.spawn(), 0));
    world.insert(entity, CameraCuts(cuts.wrapping_add(1)));
}

/// How many cuts were asked for. A view cuts when this changes.
pub fn count(world: &World) -> u64 {
    world
        .query::<&CameraCuts>()
        .next()
        .map_or(0, |(_, cuts)| cuts.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_cut_changes_the_count() {
        let mut world = World::new();
        assert_eq!(count(&world), 0);
        cut(&mut world);
        cut(&mut world);
        assert_eq!(count(&world), 2);
        assert_eq!(world.query::<&CameraCuts>().count(), 1);
    }
}
