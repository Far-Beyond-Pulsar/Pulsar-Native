//! Where the objects of a tree near the edge are, as two servers tell it each
//! other.
//!
//! The root's place is the one in the world, and its copy is under nothing: its
//! folder may stand elsewhere in the other zone, or go. On a frame that has zones
//! of its own, the place is the one in the frame, and the copy is under that: no
//! two servers have a planet at the same place at the same moment. The others'
//! places are those in what they are under, which is in the tree too.

use pulsar_scene_model::hierarchy_transform::world_transform_of;
use pulsar_scene_model::{Transform, TransformValue};
use pulsar_scenedb::{Entity, SharedCell, World};

use crate::net::{lanes_of, transform_of, Lanes};
use crate::zones::grounds::{Grounds, On};
use crate::zones::map::Ground;

/// Where the root of a tree is.
#[derive(Clone, Copy)]
pub(super) struct Spot {
    pub on: On,
    /// In the world, or in the frame it is on.
    pub place: TransformValue,
}

impl Spot {
    /// `None` for one without a place.
    pub fn of(grounds: &Grounds, world: &World, root: Entity) -> Option<Self> {
        let on = grounds.of(root)?;
        let place = match on.ground {
            Ground::Level => place_in_world(world, root)?,
            Ground::Frame(_) => grounds.transform_on(root, on.ground)?,
        };
        Some(Self { on, place })
    }
}

/// Where `object` is in the world; `None` for one without a place.
///
/// In a folder with a scale of 0 on an axis nothing has a rotation in the
/// world. It has the one in its folder then, so that it can still be followed.
fn place_in_world(world: &World, object: Entity) -> Option<TransformValue> {
    let mut place = world_transform_of(world, object)?;
    if place.rotation.iter().any(|angle| !angle.is_finite()) {
        place.rotation = SharedCell::load(world.get::<Transform>(object)?).rotation;
    }
    Some(place)
}

/// Where `object` of the tree whose root is at `spot` is; `None` for one without a
/// place. One that is not a number has none: it never equals what was said last, and
/// would be said every time.
pub(super) fn lanes_in(
    world: &World,
    (root, spot): (Entity, &Spot),
    object: Entity,
) -> Option<Lanes> {
    let place = if object == root {
        spot.place
    } else {
        SharedCell::load(world.get::<Transform>(object)?)
    };
    let lanes = lanes_of(&place);
    lanes.iter().all(|lane| lane.is_finite()).then_some(lanes)
}

/// Put the copy `object` where `lanes` say. Returns how far it went, in metres.
pub(super) fn put_at(world: &mut World, object: Entity, lanes: &Lanes) -> [f32; 3] {
    let Some(mut transform) = world.get_mut::<Transform>(object) else {
        return [0.0; 3];
    };
    let before = transform.load().position;
    *transform.get_mut() = transform_of(lanes);
    std::array::from_fn(|axis| (lanes[axis] - before[axis]) as f32)
}
