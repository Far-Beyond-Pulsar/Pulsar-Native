//! What others are told of the frames of a world: other machines, and the game
//! when it is loaded again.

use pulsar_scenedb::{Entity, World};
use serde::{Deserialize, Serialize};

use super::keys::{frame_key_of, key_as_number, FrameKey};
use super::pose::{
    frame_time, given_pose, number_of, pose_in_frame, FramePose, FrameTime, ObjectPose,
};
use super::{waiting, RigidFrame};
use crate::components::StableId;

/// A frame as it is in this tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameRecord {
    pub owner: Entity,
    pub key: FrameKey,
    /// In the frame above it, which `there.frame` names. As
    /// [`set_led_pose`](super::set_led_pose) and
    /// [`set_pose_in_frame`](super::set_pose_in_frame) take it.
    pub there: ObjectPose,
    /// Goes up over all frames of the world with every new pose: one with a
    /// higher number than the highest seen has a new one. Going on with the
    /// velocity and spin it has is none; moving by its `Transform` is one in
    /// every tick. That, another parent and another size count from the next
    /// tick. That an ordinary object above it moved or got another parent is
    /// not seen.
    ///
    /// It begins again with each world: to others, it is the second half of a
    /// [`PoseOrder`](super::PoseOrder).
    pub number: u64,
}

/// The frames of `world`, by key. All but those that are nowhere, being under
/// something without a size or an object that has no id.
pub fn frame_records(world: &World) -> Vec<FrameRecord> {
    let owners = world.query::<&RigidFrame>();
    let mut records: Vec<_> = owners
        .filter_map(|(owner, _)| {
            Some(FrameRecord {
                owner,
                key: frame_key_of(world, owner)?,
                there: pose_in_frame(world, owner)?,
                number: number_of(world, owner),
            })
        })
        .collect();
    records.sort_unstable_by_key(|record| record.key);
    records
}

/// What a level or a save does not say of a world's frames: the time, and how
/// those go that go by themselves. Where the others are is in their
/// `Transform`s.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct KeptFrames {
    pub time: FrameTime,
    pub poses: Vec<KeptPose>,
}

impl KeptFrames {
    /// The same, for frames that stood still until `time` and go on from there.
    #[must_use]
    pub fn from(mut self, time: FrameTime) -> Self {
        let later = time.0.saturating_sub(self.time.0);
        for kept in &mut self.poses {
            kept.pose.at.0 = kept.pose.at.0.saturating_add(later);
        }
        self.time = time;
        self
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KeptPose {
    #[serde(with = "key_as_number")]
    pub key: FrameKey,
    /// What `key` is made of, to name the frame when it is not found.
    pub id: String,
    /// The frame above it.
    #[serde(with = "key_as_number")]
    pub above: FrameKey,
    /// In that frame.
    pub pose: FramePose,
}

/// What [`put_back_frames`](super::put_back_frames) takes. A pose that still
/// waits there for its frame is in it as well: what is not in the world just now
/// is not forgotten.
pub fn keep_frames(world: &World) -> KeptFrames {
    let mut poses = waiting::kept(world);
    for (owner, _) in world.query::<&RigidFrame>() {
        let id = world.get::<StableId>(owner);
        let (Some(id), Some(key)) = (id, frame_key_of(world, owner)) else {
            continue;
        };
        if given_pose(world, owner).is_none() || poses.contains_key(&key) {
            continue;
        }
        let Some(there) = pose_in_frame(world, owner) else {
            continue;
        };
        let id = id.as_str().to_owned();
        let (above, pose) = (there.frame, there.pose);
        poses.insert(
            key,
            KeptPose {
                key,
                id,
                above,
                pose,
            },
        );
    }
    KeptFrames {
        time: frame_time(world),
        poses: poses.into_values().collect(),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use glam::{DQuat, DVec3};

    use super::*;
    use crate::components::Transform;
    use crate::frames::{
        frame_key, make_frame, pass_time, pose_of, put_back_frames, set_pose, set_time, LEVEL_FRAME,
    };
    use crate::world_ext::{SceneWorldExt, SpawnObject};

    const SECOND: Duration = Duration::from_secs(1);

    /// An earth that goes by itself with a moon under a group, and a ship that
    /// stands.
    fn world() -> (World, [Entity; 4]) {
        let mut world = World::new();
        let mut add = |id: &str, parent| {
            let object = SpawnObject::new(id).with_id(id).with_parent(parent);
            world.spawn_object(object).unwrap()
        };
        let earth = add("earth", None);
        let group = add("group", Some(earth));
        let moon = add("moon", Some(group));
        let ship = add("ship", None);
        for owner in [earth, moon, ship] {
            make_frame(&mut world, owner).unwrap();
        }
        move_to(&mut world, group, 100.0);
        let pose = FramePose {
            position: DVec3::new(0.1, 7.0, 1.0e11),
            rotation: DQuat::from_rotation_y(0.7),
            velocity: DVec3::new(30.0, 0.0, 0.3),
            spin: DVec3::new(0.0, 0.1, 0.0),
            at: FrameTime(0),
        };
        for owner in [earth, moon] {
            set_pose(&mut world, owner, pose).unwrap();
        }
        (world, [earth, group, moon, ship])
    }

    fn move_to(world: &mut World, object: Entity, x: f64) {
        let mut transform = world.get::<Transform>(object).unwrap().load();
        transform.position[0] = x;
        world.get_mut::<Transform>(object).unwrap().set(transform);
    }

    #[test]
    fn a_record_says_where_a_frame_is_and_whether_that_is_new() {
        let (mut world, [earth, _, moon, ship]) = world();
        pass_time(&mut world, SECOND);
        let records = frame_records(&world);
        let mut keys = ["earth", "moon", "ship"].map(frame_key);
        keys.sort_unstable();
        assert!(records.iter().map(|record| record.key).eq(keys));
        let record = |owner| *records.iter().find(|it| it.owner == owner).unwrap();
        assert_eq!(record(earth).there.frame, LEVEL_FRAME);
        assert_eq!(record(moon).there.frame, frame_key("earth"));
        // The group is 100 m from the earth's middle.
        let off = record(moon).there.pose.position.x - 130.1;
        assert!(off.abs() < 1e-9, "{off}");

        let mut seen = 0;
        let mut new = |world: &World| {
            let records = frame_records(world);
            let last =
                std::mem::replace(&mut seen, records.iter().map(|it| it.number).max().unwrap());
            let new = records.iter().filter(|it| it.number > last);
            new.map(|it| it.owner).collect::<Vec<_>>()
        };
        assert_eq!(new(&world).len(), 3);
        for _ in 0..3 {
            pass_time(&mut world, SECOND);
            assert!(new(&world).is_empty(), "they go on as they did");
        }
        let pose = FramePose::still_at(frame_time(&world));
        set_pose(&mut world, moon, pose).unwrap();
        assert_eq!(new(&world), [moon]);
        move_to(&mut world, ship, 1.0);
        pass_time(&mut world, SECOND);
        assert_eq!(new(&world), [ship], "it moved");
        pass_time(&mut world, SECOND);
        assert_eq!(new(&world), [ship], "it stopped");
        pass_time(&mut world, SECOND);
        assert!(new(&world).is_empty());
    }

    #[test]
    fn a_kept_world_goes_on_where_it_was() {
        let (mut first, [earth, _, moon, ship]) = world();
        pass_time(&mut first, SECOND * 600);
        move_to(&mut first, ship, 5.0);
        let kept = keep_frames(&first);
        assert_eq!(kept.time, FrameTime(600_000_000_000));
        assert_eq!(kept.poses.len(), 2, "the ship goes by its transform");
        let text = serde_json::to_string(&kept).unwrap();
        let read: KeptFrames = serde_json::from_str(&text).unwrap();

        // The same level, loaded again.
        let (mut again, [earth_again, _, moon_again, _]) = world();
        set_time(&mut again, read.time);
        assert!(put_back_frames(&mut again, read.clone()).is_empty());
        for _ in 0..2 {
            assert_eq!(frame_time(&again), frame_time(&first));
            for (first_owner, owner) in [(earth, earth_again), (moon, moon_again)] {
                let was = pose_of(&first, first_owner).unwrap();
                let is = pose_of(&again, owner).unwrap();
                // A number in JSON may lose its last bit.
                assert!(is.position.distance(was.position) < 1e-4, "{is:?} {was:?}");
                assert!(is.rotation.dot(was.rotation).abs() > 1.0 - 1e-12);
                assert!(is.velocity.distance(was.velocity) < 1e-12);
            }
            pass_time(&mut first, SECOND);
            pass_time(&mut again, SECOND);
        }
    }
}
