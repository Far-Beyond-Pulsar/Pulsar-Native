//! What a server tells its players of the objects that others are relative to:
//! which they are, where the rigid frames among them are and how they go, and
//! what time that is by.
//!
//! All of it is said as values that every player gets
//! ([`Audience::Everyone`](pulsar_scenedb::cells::Audience)), under numbers of
//! their own. So the newest counts, one that got lost is said again as it is by
//! then, and who comes late hears it all.
//!
//! A frame that goes as it went costs nothing: its players know the way
//! ([`super::heard`]). It is said anew when they would have it more than
//! [`OFF`] from where it is.

use std::collections::HashMap;

use bincode::{Decode, Encode};
use glam::{DMat4, DQuat, DVec3};
use pulsar_scene_model::frames::{
    frame_records, frame_time, pose_at, FrameKey, FramePose, FrameRecord, FrameTime, ObjectPose,
    RigidFrame,
};
use pulsar_scene_model::hierarchy_transform::{from_matrix, local_matrix_of, world_matrix_of};
use pulsar_scene_model::{Parent, StableId, Transform, TransformValue};
use pulsar_scenedb::cells::Anchor;
use pulsar_scenedb::{Entity, World};

use super::fields::PLACE;
use super::on::{seen_from, Base, Bases, On};
use super::orders::{News, Said, To};
use super::protocol::{decode, encode};

/// The id of the object with this number.
pub(super) const NAME: u16 = PLACE - 1;
/// Where it is, if it is a rigid frame ([`Pose`]).
pub(super) const POSE: u16 = PLACE - 2;
/// The game time of the send this is in, under a number that is no object's.
pub(super) const TIME: u16 = PLACE - 3;

/// How far off players may have a frame, in metres and in radians. The second is
/// 6 mm at Earth's surface, as seen from beside it: on it nothing is off.
const OFF: (f64, f64) = (1e-3, 1e-9);

/// What is new for the side that talks to the players.
#[derive(Default)]
pub(super) struct Changed {
    /// Where things are now that objects are relative to; `None`: no object is
    /// any more.
    pub moved: Vec<(FrameKey, Option<Anchor>)>,
    /// These numbers mean nothing any more.
    pub ended: Vec<u32>,
}

/// [`Changed`], as it goes from one process to another: an anchor is its origin
/// and its axes.
#[derive(Clone, Debug, Default, PartialEq, Encode, Decode)]
pub(super) struct Moves {
    pub moved: Vec<(u64, Option<[[f64; 3]; 4]>)>,
    pub ended: Vec<u32>,
}

impl From<Changed> for Moves {
    fn from(Changed { moved, ended }: Changed) -> Self {
        let lanes = |Anchor {
                         origin,
                         axes: [x, y, z],
                     }| [origin, x, y, z];
        let moved = moved.into_iter();
        Self {
            moved: moved.map(|(key, at)| (key.0, at.map(lanes))).collect(),
            ended,
        }
    }
}

/// [`ObjectPose`], as it is sent.
#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
pub(super) struct Pose {
    above: u64,
    position: [f64; 3],
    rotation: [f64; 4],
    velocity: [f64; 3],
    spin: [f64; 3],
    at: i64,
    scale: [f64; 3],
}

impl Pose {
    fn of(there: &ObjectPose) -> Self {
        let ObjectPose { frame, pose, scale } = there;
        Self {
            above: frame.0,
            position: pose.position.to_array(),
            rotation: pose.rotation.to_array(),
            velocity: pose.velocity.to_array(),
            spin: pose.spin.to_array(),
            at: pose.at.0,
            scale: scale.to_array(),
        }
    }

    /// `None` when `bytes` are none.
    pub fn read(bytes: &[u8]) -> Option<ObjectPose> {
        let said: Self = decode(bytes).next()??;
        let there = ObjectPose {
            frame: FrameKey(said.above),
            pose: FramePose {
                position: said.position.into(),
                rotation: DQuat::from_array(said.rotation),
                velocity: said.velocity.into(),
                spin: said.spin.into(),
                at: FrameTime(said.at),
            },
            scale: said.scale.into(),
        };
        let numbers = [said.position, said.velocity, said.spin, said.scale];
        let finite = numbers.iter().flatten().all(|number| number.is_finite());
        (finite && there.pose.rotation.is_normalized()).then_some(there)
    }
}

pub(super) fn read_time(bytes: &[u8]) -> Option<FrameTime> {
    Some(FrameTime(i64::from_le_bytes(bytes.try_into().ok()?)))
}

struct Known {
    number: u32,
    /// Its pose as players know it.
    said: Option<ObjectPose>,
}

/// What the children of an object are said relative to.
#[derive(Clone, Copy)]
enum Above {
    /// It is where the level is, as a folder that was never moved: they share
    /// the level's segments.
    Level,
    /// This one, which they are right under.
    It(u32),
    /// The players do not have the parent. They have this one above it, and what
    /// is under the parent is there by the matrix; `None`: they have none above
    /// it, and the matrix is the one to the world.
    Beyond(Option<u32>, DMat4),
}

/// Where an object is, for those who are told.
pub(super) struct Placed {
    pub on: On,
    pub at: TransformValue,
    /// What it is on, if it is loose.
    pub base: Option<Base>,
}

impl Placed {
    pub fn in_level(at: TransformValue) -> Self {
        Self {
            on: On::Level,
            at,
            base: None,
        }
    }
}

#[derive(Default)]
pub(super) struct Frames {
    known: HashMap<Entity, Known>,
    /// The number the time goes by.
    clock: Option<u32>,
    /// What was found in this send of the parents of objects.
    above: HashMap<Entity, Above>,
    /// What objects are relative to in this send, with where that is.
    used: HashMap<On, Anchor>,
    /// Numbers of what is gone.
    ended: Vec<u32>,
    /// The same as [`Self::used`], as the segments were told it.
    told: HashMap<FrameKey, Anchor>,
}

/// What there is in the level and the players do not have cannot be named to
/// them.
pub(super) type Has<'a> = &'a dyn Fn(Entity) -> bool;

impl Frames {
    /// A send begins: say what is new of the rigid frames that players have.
    /// `next` is the next free number. Returns what loose objects can be on.
    pub fn begin(&mut self, world: &World, has: Has<'_>, next: &mut u32, news: &mut News) -> Bases {
        let gone = self.known.extract_if(|object, _| !world.is_alive(*object));
        self.ended.extend(gone.map(|(_, known)| known.number));
        self.above.clear();
        self.used.clear();
        let mut goes = false;
        for FrameRecord { owner, there, .. } in frame_records(world) {
            if !has(owner) {
                continue;
            }
            let Some(number) = self.number(world, owner, next, news) else {
                continue;
            };
            if let Some(anchor) = world_matrix_of(world, owner).map(|at| anchor(&at)) {
                self.used.insert(On::Ground(number), anchor);
            }
            goes |= there.pose.velocity != DVec3::ZERO || there.pose.spin != DVec3::ZERO;
            let Some(known) = self.known.get_mut(&owner) else {
                continue;
            };
            if known.said.is_some_and(|said| goes_as(&said, &there)) {
                continue;
            }
            known.said = Some(there);
            goes = true;
            news.values
                .push(said(number, POSE, encode(&Pose::of(&there))));
        }
        if goes {
            let clock = *self.clock.get_or_insert_with(|| take(next));
            let time = frame_time(world).0.to_le_bytes();
            news.values.push(said(clock, TIME, time.to_vec()));
        }
        Bases::of(world)
    }

    /// Where `object`, whose own transform is `own`, is for the players. `last`
    /// is what it was on, of `bases`.
    pub fn place(
        &mut self,
        world: &World,
        (object, own): (Entity, TransformValue),
        (bases, last): (&Bases, Option<Base>),
        has: Has<'_>,
        (next, news): (&mut u32, &mut News),
    ) -> Placed {
        let Some(parent) = world.get::<Parent>(object).map(|parent| parent.0) else {
            if bases.is_empty() || world.get::<RigidFrame>(object).is_some() {
                return Placed::in_level(own);
            }
            let base = bases.below(world, object, own.position.into(), last);
            let placed = base.filter(|base| has(base.object())).and_then(|base| {
                let below = world_matrix_of(world, base.object())?;
                let number = self.number(world, base.object(), next, news)?;
                let on = base.numbered(number);
                self.used.entry(on).or_insert_with(|| anchor(&below));
                let at = seen_from(&below, &world_matrix_of(world, object)?);
                let base = Some(base);
                Some(Placed { on, at, base })
            });
            return placed.unwrap_or_else(|| Placed::in_level(own));
        };
        let above = match self.above.get(&parent) {
            Some(above) => *above,
            None => {
                let above = self.above(world, parent, has, next, news);
                self.above.insert(parent, above);
                above
            }
        };
        match above {
            Above::Level => Placed::in_level(own),
            Above::It(number) => Placed {
                on: On::Under(number),
                at: own,
                base: None,
            },
            Above::Beyond(number, matrix) => {
                let local = local_matrix_of(world, object).unwrap_or(DMat4::IDENTITY);
                Placed {
                    on: number.map_or(On::Level, On::Aboard),
                    at: from_matrix(matrix * local),
                    base: None,
                }
            }
        }
    }

    fn above(
        &mut self,
        world: &World,
        parent: Entity,
        has: Has<'_>,
        next: &mut u32,
        news: &mut News,
    ) -> Above {
        let Some(there) = world_matrix_of(world, parent) else {
            return Above::Level;
        };
        if there == DMat4::IDENTITY {
            return Above::Level;
        }
        let mut matrix = DMat4::IDENTITY;
        let mut at = Some(parent);
        while let Some(object) = at {
            let number = has(object).then(|| self.number(world, object, next, news));
            if let Some(number) = number.flatten() {
                let is_it = object == parent;
                let on = if is_it {
                    On::Under(number)
                } else {
                    On::Aboard(number)
                };
                if let Some(there) = world_matrix_of(world, object) {
                    self.used.insert(on, anchor(&there));
                }
                return match is_it {
                    true => Above::It(number),
                    false => Above::Beyond(Some(number), matrix),
                };
            }
            let Some(local) = local_matrix_of(world, object) else {
                break;
            };
            matrix = local * matrix;
            at = world.get::<Parent>(object).map(|parent| parent.0);
        }
        Above::Beyond(None, matrix)
    }

    /// The number of `object`, which players know by its id.
    fn number(
        &mut self,
        world: &World,
        object: Entity,
        next: &mut u32,
        news: &mut News,
    ) -> Option<u32> {
        if let Some(known) = self.known.get(&object) {
            return Some(known.number);
        }
        world.get::<Transform>(object)?;
        let id = world.get::<StableId>(object)?;
        let number = take(next);
        news.values.push(said(number, NAME, id.as_str().into()));
        self.known.insert(object, Known { number, said: None });
        Some(number)
    }

    /// What changed of where things are that objects are relative to.
    pub fn take_news(&mut self) -> Changed {
        let used = std::mem::take(&mut self.used).into_iter();
        let now: HashMap<FrameKey, Anchor> = used.map(|(on, at)| (on.key(), at)).collect();
        let gone = self.told.keys().filter(|key| !now.contains_key(key));
        let mut moved: Vec<_> = gone.map(|key| (*key, None)).collect();
        let new = now
            .iter()
            .filter(|(key, at)| self.told.get(key) != Some(at));
        moved.extend(new.map(|(key, at)| (*key, Some(*at))));
        self.told = now;
        let ended = std::mem::take(&mut self.ended);
        Changed { moved, ended }
    }
}

fn take(next: &mut u32) -> u32 {
    let number = *next;
    *next += 1;
    number
}

fn said(net: u32, field: u16, bytes: Vec<u8>) -> Said {
    Said {
        net,
        field,
        to: To::Everyone,
        bytes,
    }
}

/// Whether who was told `said` has the frame where it is `now`.
fn goes_as(said: &ObjectPose, now: &ObjectPose) -> bool {
    let known = pose_at(&said.pose, now.pose.at);
    let turn = (known.rotation.conjugate() * now.pose.rotation).xyz();
    said.frame == now.frame
        && said.scale == now.scale
        && known.position.distance(now.pose.position) <= OFF.0
        // The sine of half of it.
        && turn.length() <= OFF.1 / 2.0
}

fn anchor(matrix: &DMat4) -> Anchor {
    let part = |column: usize| matrix.col(column).truncate().to_array();
    Anchor {
        origin: part(3),
        axes: [part(0), part(1), part(2)],
    }
}

/// Where the point `at` of what is at `anchor` is in the world.
pub(super) fn in_world(anchor: &Anchor, at: [f64; 3]) -> [f64; 3] {
    let [x, y, z] = anchor.axes.map(DVec3::from);
    (DVec3::from(anchor.origin) + x * at[0] + y * at[1] + z * at[2]).to_array()
}
