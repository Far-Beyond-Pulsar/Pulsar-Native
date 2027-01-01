//! What a client knows of the objects that others are relative to: which they
//! are, and how the rigid frames among them go ([`super::frames`]).
//!
//! What is shown is a little behind the server ([`super::shown`]), so a new
//! pose is mostly here before it holds. The way to it is then smooth: from
//! where the frame was at the send before, as fast as it went, to where it is
//! at the next, as fast as it goes there. Until something new is heard a frame
//! goes on as it went.

use std::collections::{HashMap, VecDeque};

use engine_backend::scene::SceneWorldExt;
use glam::DMat4;
use pulsar_scene_model::frames::{
    convert_pose, frame_key, frame_key_of, pose_at, set_led_pose, FrameKey, FramePose, FrameTime,
    ObjectPose, PoseOrder, LEVEL_FRAME,
};
use pulsar_scene_model::hierarchy_transform::{to_matrix, world_matrix_of};
use pulsar_scenedb::{Entity, World};

use super::frames::{read_time, Pose, NAME, POSE, TIME};
use super::on::{seen_from, On, ABOVE};
use super::remote::News;

/// Poses of a frame that do not hold yet, at most.
const MOST_COMING: usize = 32;

/// How a frame goes, by what was heard.
#[derive(Default)]
struct Way {
    /// What it goes by now.
    holds: Option<ObjectPose>,
    /// The frame here has that.
    is_given: bool,
    /// What it goes by later, with the ticks they were said in.
    coming: VecDeque<(u32, ObjectPose)>,
    /// It was logged that a pose cannot be given to it.
    complained: bool,
}

struct Known {
    /// When it was said.
    tick: u32,
    id: String,
}

#[derive(Default)]
pub(super) struct Bearings {
    names: HashMap<u32, Known>,
    numbers: HashMap<String, u32>,
    ways: HashMap<u32, Way>,
    /// Counts the poses that were given to frames here.
    given: u64,
}

impl Bearings {
    /// Take in what the server said. Returns what time it was in which tick.
    pub fn hear(&mut self, news: Vec<News>) -> Vec<(u32, FrameTime)> {
        let mut times = Vec::new();
        for News {
            net,
            field,
            tick,
            bytes,
        } in news
        {
            match field {
                NAME => {
                    let Ok(id) = std::str::from_utf8(&bytes) else {
                        continue;
                    };
                    let id = id.to_owned();
                    self.numbers.insert(id.clone(), net);
                    self.names.insert(net, Known { tick, id });
                }
                POSE => {
                    let Some(there) = Pose::read(&bytes) else {
                        tracing::warn!("Unreadable pose of a frame from the server");
                        continue;
                    };
                    let coming = &mut self.ways.entry(net).or_default().coming;
                    let after = coming.partition_point(|(said, _)| *said <= tick);
                    coming.insert(after, (tick, there));
                    if coming.len() > MOST_COMING {
                        coming.pop_front();
                    }
                }
                TIME => times.extend(read_time(&bytes).map(|time| (tick, time))),
                _ => {}
            }
        }
        times
    }

    /// What was said before `tick` was of another level.
    pub fn forget_before(&mut self, tick: u32) {
        let old = self.names.extract_if(|_, known| known.tick < tick);
        for (net, known) in old.collect::<Vec<_>>() {
            self.forget_name(net, &known.id);
        }
        self.ways.retain(|_, way| {
            (way.holds, way.is_given) = (None, false);
            way.coming.retain(|(said, _)| *said >= tick);
            !way.coming.is_empty()
        });
    }

    /// Number `net` means nothing any more.
    pub fn end(&mut self, net: u32) {
        self.ways.remove(&net);
        if let Some(known) = self.names.remove(&net) {
            self.forget_name(net, &known.id);
        }
    }

    fn forget_name(&mut self, net: u32, id: &str) {
        // Another object may have the id by now.
        if self.numbers.get(id) == Some(&net) {
            self.numbers.remove(id);
        }
    }

    pub fn name(&self, net: u32) -> Option<&str> {
        self.names.get(&net).map(|known| known.id.as_str())
    }

    pub fn number_of(&self, stable_id: &str) -> Option<u32> {
        self.numbers.get(stable_id).copied()
    }

    /// Whether some rigid frame is known.
    pub fn has_frames(&self) -> bool {
        !self.ways.is_empty()
    }

    /// The object with this number, if it is here.
    pub fn object(&self, world: &World, net: u32) -> Option<Entity> {
        world.entity_for(self.name(net)?)
    }

    /// Whether the server says where the object `stable_id` is by its pose.
    pub fn is_led(&self, stable_id: &str) -> bool {
        let way = self
            .number_of(stable_id)
            .and_then(|net| self.ways.get(&net));
        way.is_some_and(|way| way.is_given)
    }

    /// Give the frames of `world` their poses for `time`, which is shown next.
    /// `time_of` says what time it was in a tick of the server.
    pub fn lead(
        &mut self,
        world: &mut World,
        time: FrameTime,
        time_of: impl Fn(u32) -> Option<FrameTime>,
    ) {
        let Self {
            names, ways, given, ..
        } = self;
        for (net, way) in ways {
            let Some(known) = names.get(net) else {
                continue;
            };
            let Some(there) = way.at(time, &time_of) else {
                continue;
            };
            // It waits until the object is here.
            if world.entity_for(&known.id).is_none() {
                way.is_given = false;
                continue;
            }
            *given += 1;
            let order = PoseOrder {
                start: 1,
                number: *given,
            };
            match set_led_pose(world, frame_key(&known.id), &there, order) {
                Ok(_) => way.is_given = true,
                Err(error) => {
                    way.is_given = false;
                    if !std::mem::replace(&mut way.complained, true) {
                        tracing::warn!(
                            frame = known.id,
                            "A frame is not where the server has it: {error}"
                        );
                    }
                }
            }
        }
    }

    /// `object`, which is `now` on that here, comes to be `on` something else on
    /// the server: put it under that if it is there, and take it out of what it
    /// was under.
    pub fn relate(&self, world: &mut World, object: Entity, now: &mut On, on: On) {
        let parent = world.parent_of(object);
        let wanted = match (on, *now) {
            (On::Under(number), _) => {
                let Some(under) = self.object(world, number) else {
                    return;
                };
                Some(under)
            }
            (_, On::Under(before)) if parent == self.object(world, before) => None,
            _ => parent,
        };
        *now = on;
        if parent != wanted {
            if let Err(error) = world.reparent(object, wanted) {
                tracing::warn!("An object is not under what it is under on the server: {error}");
            }
        }
    }

    /// Where what `key` says is in the world: the matrix to there from what is
    /// relative to it. `None`: it is not here.
    pub fn base(&self, world: &World, key: FrameKey) -> Option<DMat4> {
        let Some(number) = On::of(key)?.number() else {
            return Some(DMat4::IDENTITY);
        };
        world_matrix_of(world, self.object(world, number)?)
    }

    /// [`base`](Self::base) at `time`; `None`: now. `on` says what an object that
    /// is under nothing is on.
    pub fn base_at(
        &self,
        world: &World,
        key: FrameKey,
        time: Option<FrameTime>,
        on: impl Fn(Entity) -> Option<On>,
    ) -> Option<DMat4> {
        let (Some(time), Some(number)) = (time, On::of(key)?.number()) else {
            return self.base(world, key);
        };
        // Up to the frame that carries it.
        let mut carried = DMat4::IDENTITY;
        let mut object = self.object(world, number)?;
        for _ in 0..ABOVE {
            let now = world_matrix_of(world, object)?;
            if let Some(frame) = frame_key_of(world, object) {
                let middle = FramePose::still_at(time);
                let Some(there) = convert_pose(world, frame, &middle, LEVEL_FRAME) else {
                    return Some(now * carried);
                };
                let (scale, ..) = now.to_scale_rotation_translation();
                let (turn, at) = (there.rotation, there.position);
                return Some(DMat4::from_scale_rotation_translation(scale, turn, at) * carried);
            }
            let above = world.parent_of(object);
            let above = above.or_else(|| self.object(world, on(object)?.number()?));
            let Some(above) = above else {
                return Some(now * carried);
            };
            // Only frames say where they were: on what carries it, it is where it
            // is now.
            let below = world_matrix_of(world, above)?;
            carried = to_matrix(&seen_from(&below, &now)) * carried;
            object = above;
        }
        None
    }
}

impl Way {
    /// The pose to give the frame for `time`; `None`: it goes on by what it has.
    fn at(
        &mut self,
        time: FrameTime,
        time_of: impl Fn(u32) -> Option<FrameTime>,
    ) -> Option<ObjectPose> {
        while let Some((_, next)) = self.coming.front() {
            let holds = self.holds.is_none() || next.pose.at <= time;
            if !holds {
                break;
            }
            self.holds = Some(*next);
            self.is_given = false;
            self.coming.pop_front();
        }
        let holds = self.holds?;
        let next = self.coming.front();
        let next = next.filter(|(_, it)| it.frame == holds.frame && it.scale == holds.scale);
        // In the send before it went as it had.
        let next = next.and_then(|(said, next)| Some((time_of(said.checked_sub(1)?)?, next)));
        if let Some((from, next)) = next {
            let from = from.max(holds.pose.at);
            if time > from {
                // What comes after is given anew.
                self.is_given = false;
                let pose = between(&pose_at(&holds.pose, from), &next.pose, time);
                return Some(ObjectPose { pose, ..holds });
            }
        }
        (!self.is_given).then_some(holds)
    }
}

/// Where what goes from one pose to the next is at `time`, and how it goes
/// there.
fn between(from: &FramePose, to: &FramePose, time: FrameTime) -> FramePose {
    let span = to.at.seconds_since(from.at);
    if span <= 0.0 {
        return pose_at(to, time);
    }
    let s = time.seconds_since(from.at) / span;
    // From the way at the speed it had, which is far longer than what differs.
    let straight = pose_at(from, time);
    let ahead = pose_at(from, to.at);
    let off = to.position - ahead.position;
    let bend = (to.velocity - from.velocity) * span;
    let (s2, s3) = (s * s, s * s * s);
    let position = straight.position + off * (3.0 * s2 - 2.0 * s3) + bend * (s3 - s2);
    let velocity =
        from.velocity + (off * (6.0 * s - 6.0 * s2) + bend * (3.0 * s2 - 2.0 * s)) / span;
    let turned = to.rotation * ahead.rotation.conjugate();
    let turned = if turned.w < 0.0 { -turned } else { turned };
    let part = 3.0 * s2 - 2.0 * s3;
    FramePose {
        position,
        rotation: (glam::DQuat::IDENTITY.slerp(turned, part) * straight.rotation).normalize(),
        velocity,
        spin: from.spin.lerp(to.spin, s),
        at: time,
    }
}

#[cfg(test)]
mod tests {
    use glam::{DQuat, DVec3};

    use super::*;

    const STEP: i64 = 33_333_333;

    fn pose(at: i64, position: DVec3, velocity: DVec3) -> ObjectPose {
        ObjectPose {
            frame: LEVEL_FRAME,
            pose: FramePose {
                position,
                velocity,
                ..FramePose::still_at(FrameTime(at))
            },
            scale: DVec3::ONE,
        }
    }

    /// The truth is a ship that brakes at 20 m/s², and says where it is in
    /// every send. It is shown 60 times a second.
    #[test]
    fn a_ship_that_brakes_is_shown_on_its_way() {
        let truth = |ns: i64| {
            let t = ns as f64 / 1e9;
            let (go, slow) = (200.0, 20.0);
            pose(
                ns,
                DVec3::X * (1.0e11 + go * t - slow / 2.0 * t * t),
                DVec3::X * (go - slow * t),
            )
        };
        let sent = |tick: u32| Some(FrameTime(i64::from(tick) * STEP));
        let mut way = Way::default();
        for send in 0..30 {
            way.coming.push_back((send, truth(i64::from(send) * STEP)));
        }
        let mut had = way.at(FrameTime(0), sent).expect("it is new").pose;
        for frame in 1..58 {
            let time = FrameTime(frame * STEP / 2);
            if let Some(there) = way.at(time, sent) {
                had = there.pose;
            }
            let shown = pose_at(&had, time);
            let off = shown.position.distance(truth(time.0).pose.position);
            assert!(off < 1e-3, "{off} m at {frame}");
        }
    }

    #[test]
    fn a_turn_ends_where_it_is_said_to() {
        let from = FramePose::default();
        let to = FramePose {
            rotation: DQuat::from_rotation_y(0.2),
            ..FramePose::still_at(FrameTime(STEP))
        };
        assert_eq!(between(&from, &to, FrameTime(0)).rotation, from.rotation);
        let end = between(&from, &to, FrameTime(STEP)).rotation;
        assert!(end.angle_between(to.rotation) < 1e-7);
        let half = between(&from, &to, FrameTime(STEP / 2)).rotation;
        assert!((half.angle_between(to.rotation) - 0.1).abs() < 1e-6);
    }

    #[test]
    fn what_was_said_of_another_level_is_forgotten() {
        let said = |net, field, tick, bytes: &[u8]| News {
            net,
            field,
            tick,
            bytes: bytes.into(),
        };
        let mut heard = Bearings::default();
        let times = heard.hear(vec![
            said(1, NAME, 4, b"earth"),
            said(2, NAME, 9, b"earth"),
            said(3, TIME, 9, &5i64.to_le_bytes()),
            said(4, NAME, 9, &[0xFF]),
        ]);
        assert_eq!(times, [(9, FrameTime(5))]);
        heard.forget_before(8);
        assert_eq!((heard.name(1), heard.name(2)), (None, Some("earth")));
        assert_eq!(heard.number_of("earth"), Some(2));
        heard.end(2);
        assert_eq!(heard.number_of("earth"), None);
    }
}
