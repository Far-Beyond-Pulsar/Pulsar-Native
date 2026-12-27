//! Where the objects of a tree near the edge are, as two servers tell it each
//! other.
//!
//! The root's place is the one in the world, for its folder may stand elsewhere
//! in the other zone, or be gone. The others' places are those in what they are
//! under, which goes with them.

use pulsar_scene_model::hierarchy_transform::{set_world_transform, world_transform_of};
use pulsar_scene_model::Transform;
use pulsar_scenedb::{Entity, SharedCell, World};

use crate::net::{lanes_of, transform_of, Lanes};

/// Where `object` of the tree of `root` is; `None` for one without a place.
pub(super) fn lanes_in(world: &World, root: Entity, object: Entity) -> Option<Lanes> {
    let place = if object == root {
        world_transform_of(world, object)?
    } else {
        SharedCell::load(world.get::<Transform>(object)?)
    };
    Some(lanes_of(&place))
}

/// Put `object`, the root of its tree or not, where `lanes` say. Returns how
/// far it went, in metres.
pub(super) fn put_at(world: &mut World, object: Entity, lanes: &Lanes, is_root: bool) -> [f32; 3] {
    let before = if is_root {
        let before = world_transform_of(world, object);
        set_world_transform(world, object, transform_of(lanes));
        before
    } else {
        world.get_mut::<Transform>(object).map(|mut transform| {
            let before = transform.load();
            *transform.get_mut() = transform_of(lanes);
            before
        })
    };
    before.map_or([0.0; 3], |before| {
        std::array::from_fn(|axis| (lanes[axis] - before.position[axis]) as f32)
    })
}
