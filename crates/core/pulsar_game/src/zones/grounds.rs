//! On which ground of a [`ZoneMap`] a thing is: the level's, or that of a frame
//! with zones of its own.
//!
//! A thing is on a frame when it is under it in the hierarchy. One that is under
//! none is on the frame whose room it is in (`pulsar_scene_model::aboard`), and
//! else where something in the frame pulls ([`pulsar_gravity`]). So a player who
//! walks on a planet is on it, and so is what flies above, as far as the planet
//! reaches.

use engine_backend::scene::frames::{
    self, frame_key_of, frame_of, frame_time, FrameKey, Place, LEVEL_FRAME,
};
use engine_backend::scene::hierarchy_transform::{
    euler_degrees, from_matrix, local_for_entity, parent_matrix, to_matrix, world_transform_of,
};
use engine_backend::scene::{SceneWorldExt, TransformValue};
use glam::DVec3;
use pulsar_gravity::Well;
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_scene_model::aboard::{rooms, Aboard, Rooms};

use super::map::{Ground, Round};
use super::{Zone, ZoneMap};

/// How far past its reach something lets go of what it pulls, as a part of that:
/// who goes along the edge does not change servers back and forth.
const LETS_GO: f64 = 1.02;

/// A place on a ground.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct On {
    pub ground: Ground,
    pub at: [f64; 3],
}

/// The grounds of `map` as they are in `world` now.
pub(crate) struct Grounds<'w> {
    world: &'w World,
    map: &'w ZoneMap,
    /// The object of each frame of the map.
    frames: Vec<Option<Entity>>,
    /// What pulls in one of them, and in which.
    wells: Vec<(usize, Well)>,
    /// What things may be in without being under it. Empty without frames.
    rooms: Vec<Box<dyn Rooms>>,
}

impl<'w> Grounds<'w> {
    pub fn new(world: &'w World, map: &'w ZoneMap) -> Self {
        let frames = map.frames().iter().map(|it| frame_of(world, it.key()));
        let mut grounds = Self {
            world,
            map,
            frames: frames.collect(),
            wells: Vec::new(),
            rooms: Vec::new(),
        };
        if grounds.frames.iter().any(Option::is_some) {
            let wells = pulsar_gravity::wells(world).into_iter();
            let on_frames =
                wells.filter_map(|well| Some((grounds.frame_at_or_above(well.object)?, well)));
            grounds.wells = on_frames.collect();
            grounds.rooms = rooms(world);
        }
        grounds
    }

    /// Which frame of the map `object` is.
    fn frame_that_is(&self, object: Entity) -> Option<usize> {
        self.frames.iter().position(|it| *it == Some(object))
    }

    /// The nearest frame of the map that `object` is under.
    fn frame_above(&self, object: Entity) -> Option<usize> {
        if self.frames.is_empty() {
            return None;
        }
        let parent = |object: &Entity| self.world.parent_of(*object);
        let mut above = std::iter::successors(parent(&object), parent);
        above.find_map(|above| self.frame_that_is(above))
    }

    fn frame_at_or_above(&self, object: Entity) -> Option<usize> {
        self.frame_that_is(object)
            .or_else(|| self.frame_above(object))
    }

    /// The frame that has the room `object` is in, and whether it is on its way
    /// out.
    fn frame_with_room(&self, object: Entity) -> Option<(usize, bool)> {
        let mut rooms = self.rooms.iter();
        let Aboard { of, leaving } = rooms.find_map(|it| it.around(self.world, object))?;
        Some((self.frame_at_or_above(of)?, leaving))
    }

    /// The frame with what pulls at `place` in the level, `reach` times as far
    /// as it does. Of several, the one that is nearest for its size.
    fn frame_around(&self, place: DVec3, reach: f64) -> Option<usize> {
        let near = self.wells.iter().filter_map(|(frame, well)| {
            let far = well.centre.distance(place) / well.reach;
            (far < reach).then_some((*frame, far))
        });
        let nearest = near.min_by(|(_, one), (_, other)| one.total_cmp(other));
        nearest.map(|(frame, _)| frame)
    }

    /// The object of `ground`; `None` for the level, and for a frame that is
    /// not in the world.
    pub fn object_of(&self, ground: Ground) -> Option<Entity> {
        match ground {
            Ground::Level => None,
            Ground::Frame(at) => self.frames.get(at).copied().flatten(),
        }
    }

    fn key_of(&self, ground: Ground) -> FrameKey {
        match ground {
            Ground::Level => LEVEL_FRAME,
            Ground::Frame(at) => self.map.frames()[at].key(),
        }
    }

    /// Where `object` is; `None` for one without a place.
    pub fn of(&self, object: Entity) -> Option<On> {
        Some(self.both(object)?.0)
    }

    /// Where `object` is, and where it is as long as it was there already.
    fn both(&self, object: Entity) -> Option<(On, On)> {
        let level = || {
            let at = world_transform_of(self.world, object)?.position;
            Some(On {
                ground: Ground::Level,
                at,
            })
        };
        if self.frames.is_empty() {
            return level().map(|on| (on, on));
        }
        if let Some(frame) = self.frame_above(object) {
            let on = self.on(object, Ground::Frame(frame))?;
            return Some((on, on));
        }
        let level = level()?;
        let on = |frame: usize| self.on(object, Ground::Frame(frame));
        let around = |reach: f64| self.frame_around(level.at.into(), reach).and_then(on);
        let (now, still) = match self.frame_with_room(object) {
            Some((frame, false)) => (on(frame), on(frame)),
            Some((frame, true)) => (around(1.0), on(frame)),
            None => {
                let now = around(1.0);
                (now, now.or_else(|| around(LETS_GO)))
            }
        };
        Some((now.unwrap_or(level), still.unwrap_or(level)))
    }

    /// Where `object` is on `ground`, whichever it belongs to.
    pub fn on(&self, object: Entity, ground: Ground) -> Option<On> {
        let from = frames::place_of(self.world, object)?;
        let to = self.key_of(ground);
        let at = if from.frame == to {
            from.at
        } else {
            self.taken(from, to)?
        };
        let at = at.to_array();
        Some(On { ground, at })
    }

    /// What is at `place` on one ground, on another one.
    pub fn convert(&self, place: [f64; 3], from: Ground, to: Ground) -> Option<[f64; 3]> {
        let from = Place {
            frame: self.key_of(from),
            at: place.into(),
        };
        Some(self.taken(from, self.key_of(to))?.to_array())
    }

    fn taken(&self, from: Place, to: FrameKey) -> Option<DVec3> {
        let time = frame_time(self.world);
        Some(frames::convert(self.world, from, to, time)?.at)
    }

    /// The zone `object` is in, if that is another one than `me` and it is more
    /// than `edge` metres inside.
    pub fn elsewhere(&self, object: Entity, me: Zone, edge: f64) -> Option<Zone> {
        let (now, still) = self.both(object)?;
        let is_here = |on: On| self.map.area_on(on.ground, me).distance(on.at) <= edge;
        if is_here(now) || is_here(still) {
            return None;
        }
        self.map.on(now.ground, now.at).filter(|zone| *zone != me)
    }

    /// The transform that `object` has, or would have, right under the object of
    /// `ground`.
    pub fn transform_on(&self, object: Entity, ground: Ground) -> Option<TransformValue> {
        let world = self.world;
        let Some(owner) = self.object_of(ground) else {
            return world_transform_of(world, object).filter(|_| ground == Ground::Level);
        };
        let key = self.key_of(ground);
        let there = frames::pose_in_frame(world, object)?;
        let (pose, scale) = if there.frame == key {
            (there.pose, there.scale)
        } else {
            let pose = frames::convert_pose(world, there.frame, &there.pose, key)?;
            let of = frames::world_pose_of(world, object)?.scale;
            (pose, of / frames::world_pose_of(world, owner)?.scale)
        };
        Some(TransformValue {
            position: pose.position.to_array(),
            rotation: euler_degrees(pose.rotation),
            scale: scale.as_vec3().to_array(),
        })
    }

    /// What is round in `frame`, for [`ZoneMap::settle`]: the largest of what
    /// pulls there.
    pub fn round(&self, id: &str) -> Option<Round> {
        let frame = self.map.frames().iter().position(|it| it.id() == id)?;
        let wells = self.wells.iter().filter(|(on, _)| *on == frame);
        let (_, well) = wells.max_by(|(_, one), (_, other)| one.radius.total_cmp(&other.radius))?;
        let inside = |at: DVec3| {
            let at = self.convert(at.to_array(), Ground::Level, Ground::Frame(frame));
            at.map(DVec3::from)
        };
        let middle = inside(well.centre)?;
        let edge = inside(well.centre + DVec3::X * well.radius)?;
        Some(Round {
            middle: middle.to_array(),
            radius: middle.distance(edge),
        })
    }
}

/// Where in the world `place` under `on` is.
pub(crate) fn world_place(world: &World, on: Option<Entity>, place: &TransformValue) -> DVec3 {
    parent_matrix(world, on).transform_point3(place.position.into())
}

/// The transform under its own parent that puts `object` where `place` says
/// under `on`. `None`: there is no such one, as in a folder without a size.
pub(crate) fn put_on(
    world: &World,
    object: Entity,
    on: Option<Entity>,
    place: &TransformValue,
) -> Option<TransformValue> {
    let local = if world.parent_of(object) == on {
        *place
    } else {
        let there = parent_matrix(world, on) * to_matrix(place);
        local_for_entity(world, object, from_matrix(there))
    };
    let finite = local.position.iter().all(|at| at.is_finite())
        && local
            .rotation
            .iter()
            .chain(&local.scale)
            .all(|it| it.is_finite());
    finite.then_some(local)
}

/// Whether `object` is the object of one of the frames of `map`.
pub(crate) fn is_frame_of(map: &ZoneMap, world: &World, object: Entity) -> bool {
    !map.frames().is_empty()
        && frame_key_of(world, object)
            .is_some_and(|key| map.frames().iter().any(|frame| frame.key() == key))
}
