//! What a position is relative to.
//!
//! A planet goes 30 km in a second. What stands on it does not move there, so
//! players are told where it is on the planet, and with it which one that is:
//! nothing has to be said while the planet flies on, and nobody is shown
//! beside it because the word of the one came later than that of the other.

use glam::{DMat3, DMat4, DVec3};
use pulsar_gravity::Well;
use pulsar_scene_model::aboard::{self, Aboard, Rooms};
use pulsar_scene_model::frames::{FrameKey, RigidFrame, LEVEL_FRAME};
use pulsar_scene_model::hierarchy_transform::from_matrix;
use pulsar_scene_model::{Parent, TransformValue};
use pulsar_scenedb::{Entity, World};

/// How far past its reach something lets go of what it pulls, as a part of
/// that: what goes along the edge does not change back and forth.
const LETS_GO: f64 = 1.02;
/// Objects from one up to the frame it is in, at most.
pub(super) const ABOVE: usize = 64;

/// What a position is relative to. The number is that of the object, as players
/// were told it ([`super::frames`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(super) enum On {
    #[default]
    Level,
    /// It is right under this one in the hierarchy.
    Under(u32),
    /// It is in its room, as the crew of a ship is.
    Aboard(u32),
    /// It is loose on it, or in the air above, as on a planet.
    Ground(u32),
}

impl On {
    pub fn number(self) -> Option<u32> {
        match self {
            On::Level => None,
            On::Under(number) | On::Aboard(number) | On::Ground(number) => Some(number),
        }
    }

    /// What has less is put somewhere before what has more: that may be on it.
    pub fn depth(self) -> u8 {
        match self {
            On::Level => 0,
            On::Under(_) => 1,
            On::Ground(_) => 2,
            On::Aboard(_) => 3,
        }
    }

    /// What segments and messages call it: small numbers for small ones.
    pub fn key(self) -> FrameKey {
        let (number, kind) = match self {
            On::Level => return LEVEL_FRAME,
            On::Under(number) => (number, 1),
            On::Aboard(number) => (number, 2),
            On::Ground(number) => (number, 3),
        };
        FrameKey(u64::from(number) * 4 + kind)
    }

    /// `None`: it is the key of nothing.
    pub fn of(key: FrameKey) -> Option<Self> {
        if key == LEVEL_FRAME {
            return Some(On::Level);
        }
        let number = u32::try_from(key.0 / 4).ok()?;
        match key.0 % 4 {
            1 => Some(On::Under(number)),
            2 => Some(On::Aboard(number)),
            3 => Some(On::Ground(number)),
            _ => None,
        }
    }
}

/// Something a loose object can be on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Base {
    Aboard(Entity),
    Ground(Entity),
}

impl Base {
    pub fn object(self) -> Entity {
        match self {
            Base::Aboard(object) | Base::Ground(object) => object,
        }
    }

    /// `number` is that of its object.
    pub fn numbered(self, number: u32) -> On {
        match self {
            Base::Aboard(_) => On::Aboard(number),
            Base::Ground(_) => On::Ground(number),
        }
    }
}

/// What there is in a world for loose objects to be on.
#[derive(Default)]
pub(super) struct Bases {
    /// What pulls, and the frame it is or is in.
    wells: Vec<(Entity, Well)>,
    rooms: Vec<Box<dyn Rooms>>,
}

impl Bases {
    pub fn of(world: &World) -> Self {
        let wells = pulsar_gravity::wells(world).into_iter();
        let in_frames = wells.filter_map(|well| Some((frame_around(world, well.object)?, well)));
        Self {
            wells: in_frames.collect(),
            rooms: aboard::rooms(world),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.wells.is_empty() && self.rooms.is_empty()
    }

    /// What `object`, which is under nothing and at `place` in the world, is on.
    /// `last` is what it was on before.
    pub fn below(
        &self,
        world: &World,
        object: Entity,
        place: DVec3,
        last: Option<Base>,
    ) -> Option<Base> {
        let mut rooms = self.rooms.iter();
        if let Some(Aboard { of, leaving }) = rooms.find_map(|it| it.around(world, object)) {
            let aboard = Some(Base::Aboard(of));
            if !leaving || last == aboard {
                return aboard;
            }
        }
        self.pulls_at(place, last)
    }

    /// What pulls at `place` in the world.
    pub fn pulls_at(&self, place: DVec3, last: Option<Base>) -> Option<Base> {
        let near = |reach: f64, only: Option<Entity>| {
            let wells = self.wells.iter();
            let near = wells.filter_map(move |(frame, well)| {
                let far = well.centre.distance(place) / well.reach;
                (far < reach && only.is_none_or(|only| only == *frame)).then_some((*frame, far))
            });
            let nearest = near.min_by(|(_, one), (_, other)| one.total_cmp(other));
            nearest.map(|(frame, _)| Base::Ground(frame))
        };
        near(1.0, None).or_else(|| match last {
            Some(Base::Ground(before)) => near(LETS_GO, Some(before)),
            _ => None,
        })
    }
}

/// The rigid frame that `object` is, or the nearest it is under.
pub(super) fn frame_around(world: &World, object: Entity) -> Option<Entity> {
    let above = |object: &Entity| world.get::<Parent>(*object).map(|parent| parent.0);
    std::iter::successors(Some(object), above)
        .take(ABOVE)
        .find(|object| world.get::<RigidFrame>(*object).is_some())
}

/// The transform right under `base` of what is at `there`, both in the world.
/// The way between the two is taken first: far out in the level it is much
/// shorter than either.
pub(super) fn seen_from(base: &DMat4, there: &DMat4) -> TransformValue {
    let way = (there.w_axis - base.w_axis).truncate();
    let back = DMat3::from_mat4(*base).inverse();
    let turned = back * DMat3::from_mat4(*there);
    from_matrix(DMat4::from_mat3_translation(turned, back * way))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_says_what_it_is_of() {
        for on in [On::Level, On::Under(1), On::Aboard(7), On::Ground(u32::MAX)] {
            assert_eq!(On::of(on.key()), Some(on));
        }
        assert_eq!(On::Level.key(), LEVEL_FRAME);
        assert!(On::Ground(31).key().0 < 128, "one byte");
        for nothing in [4, u64::MAX] {
            assert_eq!(On::of(FrameKey(nothing)), None);
        }
    }

    #[test]
    fn a_place_on_a_far_planet_is_exact() {
        // One astronomical unit away, turned about all axes.
        let turn = glam::DQuat::from_euler(glam::EulerRot::YXZ, 1.0, 0.3, -2.0);
        let planet = DMat4::from_rotation_translation(turn, DVec3::new(1.496e11, -3.0e9, 5.0));
        let stands = DVec3::new(6.371e6, 12.5, -300.25);
        let there = planet * DMat4::from_translation(stands);
        let seen = seen_from(&planet, &there);
        let off = DVec3::from(seen.position).distance(stands);
        assert!(off < 1e-3, "{off}");
        assert!(seen.rotation.iter().all(|angle| angle.abs() < 1e-3));
    }
}
