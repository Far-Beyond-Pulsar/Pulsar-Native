//! Poses that come from elsewhere: from the machine that leads a frame, and
//! from a saved world. The frame may not be here yet when they do, or not under
//! its parent, so they wait for it.

use std::collections::BTreeMap;
use std::sync::Mutex;

use pulsar_scenedb::World;
use serde::{Deserialize, Serialize};

use super::keys::{frame_of, FrameKey};
use super::pose::{
    give_kept, give_led, given_pose, is_late, is_led, not_finite, undo_writes, ObjectPose,
};
use super::record::{KeptFrames, KeptPose};
use super::FrameError;

/// Which of two poses of a frame is the newer one, for whoever is told both.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct PoseOrder {
    /// Goes up whenever another machine begins to lead the frame, or the same
    /// one again after it ended: [`number`](Self::number) begins again then.
    pub start: u64,
    /// [`FrameRecord::number`](super::FrameRecord::number) of the leader.
    pub number: u64,
}

#[derive(Default)]
struct Waiting(Mutex<Poses>);

#[derive(Default)]
struct Poses {
    /// A level is partly in the world: its objects have no parents yet, or not
    /// the saved ones.
    is_loading: bool,
    kept: BTreeMap<FrameKey, KeptPose>,
    led: BTreeMap<FrameKey, (PoseOrder, ObjectPose)>,
    /// For [`put_back_again`].
    put_back: Vec<KeptPose>,
}

fn with<R>(world: &World, look: impl FnOnce(&mut Poses) -> R) -> R {
    let waiting = world.extension::<Waiting>();
    let mut poses = waiting
        .0
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    look(&mut poses)
}

/// The machine that leads the frame `key` says where it is: `there` and the
/// number in `order` are from its [`FrameRecord`](super::FrameRecord). From then
/// on the frame is led from there ([`follow`](super::follow)).
///
/// `false`, and nothing done, when it came late: a newer one is here, or this
/// machine leads the frame itself. A pose for a frame that is not in the world
/// yet waits for it.
pub fn set_led_pose(
    world: &mut World,
    key: FrameKey,
    there: &ObjectPose,
    order: PoseOrder,
) -> Result<bool, FrameError> {
    let owner = frame_of(world, key);
    if !there.pose.is_finite() || !there.scale.is_finite() {
        let frame = || format!("with the key {}", key.0);
        return Err(owner.map_or_else(
            || FrameError::NotFinite { frame: frame() },
            |owner| not_finite(world, owner),
        ));
    }
    if owner.is_some_and(|owner| is_late(world, owner, order)) {
        return Ok(false);
    }
    let owner = owner.filter(|_| !with(world, |poses| poses.is_loading));
    let Some(owner) = owner else {
        return Ok(with(world, |poses| {
            let is_newer = poses.led.get(&key).is_none_or(|(had, _)| order > *had);
            if is_newer {
                poses.led.insert(key, (order, *there));
            }
            is_newer
        }));
    };
    give_led(world, owner, there, order)
}

/// The frames of `world` go on as they went when `kept` was made. This does not
/// touch the clock ([`set_time`](super::set_time)). A frame that another machine
/// leads, or that has got a later pose, stays as it is. The pose of a frame that
/// is not in the world waits for it. It is still in what
/// [`keep_frames`](super::keep_frames) says then.
///
/// Returns the poses that cannot be right, because the frame is in another one
/// than it was.
pub fn put_back_frames(world: &mut World, kept: KeptFrames) -> Vec<FrameError> {
    let is_loading = with(world, |poses| {
        poses.kept = kept.poses.into_iter().map(|it| (it.key, it)).collect();
        poses.put_back.clear();
        poses.is_loading
    });
    if is_loading {
        return Vec::new();
    }
    arrive(world)
}

/// A level comes into `world`, a part at a time: until [`let_poses_in`], poses
/// wait also for the frames that are there already.
pub fn hold_poses(world: &World) {
    with(world, |poses| poses.is_loading = true);
}

/// The objects of the level are in `world` and under their parents: the poses
/// that waited for its frames are theirs now. Returns those that could not be,
/// and once the kept ones that wait on.
pub fn let_poses_in(world: &mut World) -> Vec<FrameError> {
    arrive(world)
}

/// Do again what was undone since [`put_back_frames`]: a saved game's values
/// are written a second time, after the scripts of its level began.
pub fn put_back_again(world: &mut World) -> Vec<FrameError> {
    undo_writes(world);
    let again = with(world, |poses| std::mem::take(&mut poses.put_back));
    let put = again.iter().map(|kept| put_back(world, kept, true));
    put.filter_map(Result::err).collect()
}

/// The level is over: nobody waits for its frames any more. What another
/// machine said may be for the next one.
pub fn forget_kept(world: &World) {
    with(world, |poses| {
        poses.is_loading = false;
        poses.kept.clear();
        poses.put_back.clear();
    });
}

pub(super) fn forget(world: &World) {
    with(world, |poses| *poses = Poses::default());
}

/// The kept poses that no frame has got yet.
pub(super) fn kept(world: &World) -> BTreeMap<FrameKey, KeptPose> {
    with(world, |poses| poses.kept.clone())
}

/// Whether [`arrive`] has anything to do.
pub(super) fn is_due(world: &World) -> bool {
    with(world, |poses| {
        let mut waiting = poses.kept.keys().chain(poses.led.keys());
        poses.is_loading || waiting.any(|key| frame_of(world, *key).is_some())
    })
}

/// Give the poses that waited to the frames that are here now.
pub(super) fn arrive(world: &mut World) -> Vec<FrameError> {
    let mut problems = Vec::new();
    let (kept, led) = with(world, |poses| {
        let is_here = |key: &FrameKey| frame_of(world, *key).is_some();
        let (kept, absent) = std::mem::take(&mut poses.kept)
            .into_iter()
            .partition::<BTreeMap<_, _>, _>(|(key, _)| is_here(key));
        poses.kept = absent;
        let (led, absent) = std::mem::take(&mut poses.led)
            .into_iter()
            .partition::<BTreeMap<_, _>, _>(|(key, _)| is_here(key));
        poses.led = absent;
        if std::mem::take(&mut poses.is_loading) {
            let absent = poses.kept.values();
            problems.extend(absent.map(|it| FrameError::NotHere { id: it.id.clone() }));
        }
        (kept, led)
    });
    for kept in kept.into_values() {
        match put_back(world, &kept, false) {
            Ok(true) => with(world, |poses| poses.put_back.push(kept)),
            Ok(false) => {}
            Err(problem) => problems.push(problem),
        }
    }
    // After the kept ones, which are older.
    for (key, (order, there)) in led {
        let Some(owner) = frame_of(world, key) else {
            continue;
        };
        problems.extend(give_led(world, owner, &there, order).err());
    }
    problems
}

/// `false` when the frame has something better. `again`: a later pose is none,
/// the scripts gave it as to a new game.
fn put_back(world: &mut World, kept: &KeptPose, again: bool) -> Result<bool, FrameError> {
    let Some(owner) = frame_of(world, kept.key) else {
        return Ok(false);
    };
    let is_later = |own: super::FramePose| own.at > kept.pose.at;
    if is_led(world, owner) || (!again && given_pose(world, owner).is_some_and(is_later)) {
        return Ok(false);
    }
    give_kept(world, owner, kept.above, kept.pose)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use glam::{DQuat, DVec3};
    use pulsar_scenedb::Entity;

    use super::*;
    use crate::components::{Transform, TransformValue};
    use crate::frames::{
        follow, frame_key, frame_records, frame_time, keep_frames, make_frame, pass_time_to,
        pose_of, set_pose, set_pose_in_frame, set_time, FramePose, FrameTime, LEVEL_FRAME,
    };
    use crate::world_ext::{SceneWorldExt, SpawnObject};

    fn seconds(seconds: i64) -> FrameTime {
        FrameTime(seconds * 1_000_000_000)
    }

    fn add(world: &mut World, id: &str, parent: Option<Entity>) -> Entity {
        let object = SpawnObject::new(id).with_id(id).with_parent(parent);
        world.spawn_object(object).unwrap()
    }

    fn frame(world: &mut World, id: &str, parent: Option<Entity>) -> Entity {
        let owner = add(world, id, parent);
        make_frame(world, owner).unwrap();
        owner
    }

    /// In the level, at 30 km/s from the middle at time 0.
    fn goes(at: FrameTime) -> ObjectPose {
        ObjectPose {
            frame: LEVEL_FRAME,
            pose: FramePose {
                position: DVec3::X * 30_000.0 * at.seconds_since(FrameTime(0)),
                velocity: DVec3::X * 30_000.0,
                ..FramePose::still_at(at)
            },
            scale: DVec3::ONE,
        }
    }

    fn order(start: u64, number: u64) -> PoseOrder {
        PoseOrder { start, number }
    }

    fn kept_at_600() -> KeptFrames {
        let mut world = World::new();
        let earth = frame(&mut world, "earth", None);
        set_pose(&mut world, earth, goes(FrameTime(0)).pose).unwrap();
        pass_time_to(&mut world, seconds(600));
        keep_frames(&world)
    }

    fn x(world: &World, id: &str) -> f64 {
        let owner = frame_of(world, frame_key(id)).unwrap();
        pose_of(world, owner).unwrap().position.x
    }

    fn is_at(world: &World, expected: f64, when: &str) {
        let x = x(world, "earth");
        assert!((x - expected).abs() < 1e-3, "{when}: {x}");
    }

    fn start_clock(world: &mut World) {
        set_time(world, seconds(600));
    }

    fn put_kept(world: &mut World) {
        assert!(put_back_frames(world, kept_at_600()).is_empty());
    }

    fn leader_speaks(world: &mut World) {
        let there = goes(seconds(610));
        assert!(set_led_pose(world, frame_key("earth"), &there, order(1, 5)).unwrap());
    }

    fn frame_comes(world: &mut World) {
        frame(world, "earth", None);
    }

    #[test]
    fn the_order_of_the_calls_makes_no_difference() {
        type Call = fn(&mut World);
        let orders: [&[Call]; 9] = [
            &[frame_comes, start_clock, put_kept],
            &[frame_comes, put_kept, start_clock],
            &[start_clock, put_kept, frame_comes],
            &[put_kept, frame_comes, start_clock],
            &[frame_comes, leader_speaks, start_clock],
            &[frame_comes, leader_speaks, start_clock, put_kept],
            &[frame_comes, put_kept, leader_speaks, start_clock],
            &[leader_speaks, put_kept, start_clock, frame_comes],
            &[put_kept, leader_speaks, frame_comes, start_clock],
        ];
        for (n, calls) in orders.into_iter().enumerate() {
            let mut world = World::new();
            for call in calls {
                call(&mut world);
            }
            let problems = pass_time_to(&mut world, seconds(610));
            assert!(problems.is_empty(), "{problems:?}");
            is_at(&world, 18_300_000.0, &format!("order {n}"));
            pass_time_to(&mut world, seconds(620));
            is_at(&world, 18_600_000.0, &format!("order {n}, later"));
        }
    }

    #[test]
    fn a_later_pose_wins_over_a_kept_one() {
        let stops = ObjectPose {
            pose: FramePose {
                velocity: DVec3::ZERO,
                ..goes(seconds(610)).pose
            },
            ..goes(seconds(610))
        };
        for is_led in [true, false] {
            let mut world = World::new();
            let earth = frame(&mut world, "earth", None);
            set_time(&mut world, seconds(610));
            if is_led {
                set_led_pose(&mut world, frame_key("earth"), &stops, order(1, 1)).unwrap();
            } else {
                set_pose(&mut world, earth, stops.pose).unwrap();
            }
            put_kept(&mut world);
            pass_time_to(&mut world, seconds(620));
            is_at(&world, 18_300_000.0, "it stopped");
        }
        // What the level itself began with is older.
        let mut world = World::new();
        let earth = frame(&mut world, "earth", None);
        set_pose(&mut world, earth, FramePose::default()).unwrap();
        set_time(&mut world, seconds(600));
        put_kept(&mut world);
        is_at(&world, 18_000_000.0, "as kept");
    }

    #[test]
    fn a_pose_that_comes_late_changes_nothing() {
        let mut world = World::new();
        let earth = frame(&mut world, "earth", None);
        let say = |world: &mut World, x: f64, start, number| {
            let there = ObjectPose {
                pose: FramePose {
                    position: DVec3::X * x,
                    ..FramePose::default()
                },
                ..goes(FrameTime(0))
            };
            let order = order(start, number);
            let is_new = set_led_pose(world, frame_key("earth"), &there, order).unwrap();
            let is_there = pose_of(world, earth).unwrap().position.x == x;
            assert_eq!(is_new, is_there, "{x}");
            is_new
        };
        assert!(say(&mut world, 1.0, 1, 7));
        assert!(!say(&mut world, 2.0, 1, 6), "older");
        assert!(!say(&mut world, 3.0, 1, 7), "the same again");
        assert!(say(&mut world, 4.0, 2, 1), "the leader began again");
        assert!(!say(&mut world, 5.0, 1, 99), "from before that");
        // This machine leads it now, and then another one.
        follow(&mut world, earth, false).unwrap();
        assert!(!say(&mut world, 6.0, 2, 2));
        follow(&mut world, earth, true).unwrap();
        assert!(say(&mut world, 7.0, 3, 1));

        // The same for poses that wait.
        let mut empty = World::new();
        let key = frame_key("mars");
        let mut say = |x: i64, order| set_led_pose(&mut empty, key, &goes(seconds(x)), order);
        assert_eq!(say(1, order(1, 2)), Ok(true));
        assert_eq!(say(2, order(1, 1)), Ok(false));
        frame(&mut empty, "mars", None);
        pass_time_to(&mut empty, seconds(1));
        assert_eq!(x(&empty, "mars"), 30_000.0);
    }

    #[test]
    fn a_pose_waits_until_a_level_is_whole() {
        let mut world = World::new();
        hold_poses(&world);
        let earth = frame(&mut world, "earth", None);
        // Its parent is not known yet.
        let moon = frame(&mut world, "moon", None);
        let there = ObjectPose {
            frame: frame_key("earth"),
            ..goes(seconds(1))
        };
        let key = frame_key("moon");
        assert_eq!(set_led_pose(&mut world, key, &there, order(1, 1)), Ok(true));
        assert_eq!(x(&world, "moon"), 0.0);
        world.reparent(moon, Some(earth)).unwrap();
        // A saved game's own values, which are older.
        let mut transform = world.get::<Transform>(moon).unwrap().load();
        transform.position[0] = 5.0;
        world.get_mut::<Transform>(moon).unwrap().set(transform);
        assert!(let_poses_in(&mut world).is_empty());
        set_time(&mut world, seconds(2));
        assert_eq!(x(&world, "moon"), 60_000.0);
        // From now on at once.
        let there = ObjectPose {
            pose: FramePose::still_at(seconds(2)),
            ..there
        };
        assert_eq!(set_led_pose(&mut world, key, &there, order(1, 2)), Ok(true));
        assert_eq!(x(&world, "moon"), 0.0);
    }

    /// Earth, a folder on it that is turned and large, and a moon in that.
    fn with_folder(place: f64, scale: f32) -> (World, [Entity; 3]) {
        let mut world = World::new();
        let earth = frame(&mut world, "earth", None);
        let folder = add(&mut world, "folder", Some(earth));
        let moon = frame(&mut world, "moon", Some(folder));
        let transform = TransformValue {
            position: [place, 20.0, 30.0],
            rotation: [10.0, 70.0, 200.0],
            scale: [scale; 3],
        };
        world.get_mut::<Transform>(folder).unwrap().set(transform);
        (world, [earth, folder, moon])
    }

    fn moon() -> FramePose {
        FramePose {
            position: DVec3::new(100.0, -7.0, 3.0e6),
            rotation: DQuat::from_rotation_y(0.7),
            velocity: DVec3::new(30.0, 0.0, 0.3),
            spin: DVec3::new(0.0, 0.01, 0.02),
            at: FrameTime(0),
        }
    }

    fn moon_record(world: &World) -> ObjectPose {
        let records = frame_records(world);
        let moon = records.iter().find(|it| it.key == frame_key("moon"));
        moon.unwrap().there
    }

    #[test]
    fn a_record_of_one_world_is_a_pose_in_another() {
        let (mut first, [_, _, moon_there]) = with_folder(10.0, 2.0);
        set_pose(&mut first, moon_there, moon()).unwrap();
        pass_time_to(&mut first, seconds(3));
        let record = moon_record(&first);
        // Somebody moved the folder here.
        for (place, scale) in [(10.0, 2.0), (-900.0, 0.5)] {
            let (mut second, [_, _, moon_here]) = with_folder(place, scale);
            set_time(&mut second, seconds(3));
            set_pose_in_frame(&mut second, moon_here, &record).unwrap();
            for time in [3, 60] {
                set_time(&mut first, seconds(time));
                set_time(&mut second, seconds(time));
                let (is, was) = (moon_record(&second), moon_record(&first));
                assert_eq!(is.frame, frame_key("earth"));
                let off = is.pose.position.distance(was.pose.position);
                assert!(off < 1e-6, "{off} m");
                assert!(is.pose.velocity.distance(was.pose.velocity) < 1e-9);
                assert!(is.pose.spin.distance(was.pose.spin) < 1e-9);
                assert!(is.pose.rotation.dot(was.pose.rotation).abs() > 1.0 - 1e-12);
                assert!(is.scale.distance(was.scale) < 1e-6, "{is:?}");
            }
        }
    }

    #[test]
    fn a_kept_pose_leaves_the_size_as_it_is() {
        let quarter = DQuat::from_rotation_z(std::f64::consts::FRAC_PI_2);
        // The size and turn of the folder, the size of the moon and its turn.
        // The moon is turned back in the level that is loaded.
        let cases = [
            ([1.0, 3.0, 1.0], [0.0; 3], [1.0; 3], quarter),
            (
                [2.0; 3],
                [10.0, 70.0, 200.0],
                [1.0, -2.0, 0.5],
                moon().rotation,
            ),
            ([2.0; 3], [10.0, 70.0, 200.0], [-1.0, 1.0, -2.0], quarter),
            ([2.0, -2.0, 2.0], [10.0, 0.0, 0.0], [1.0, 2.0, 1.0], quarter),
            ([1.0; 3], [0.0; 3], [0.0, -1.0, 1.0], quarter),
        ];
        for (folder_scale, folder_turn, size, rotation) in cases {
            let level = || {
                let (mut world, [_, folder, moon]) = with_folder(10.0, 1.0);
                for (object, scale, rotation) in
                    [(folder, folder_scale, folder_turn), (moon, size, [0.0; 3])]
                {
                    let mut stored = world.get_mut::<Transform>(object).unwrap();
                    stored.set(TransformValue {
                        rotation,
                        scale,
                        ..TransformValue::default()
                    });
                }
                (world, moon)
            };
            let (mut first, moon_there) = level();
            let pose = FramePose { rotation, ..moon() };
            set_pose(&mut first, moon_there, pose).unwrap();
            let kept = keep_frames(&first);
            let (mut again, moon_here) = level();
            assert!(put_back_frames(&mut again, kept).is_empty());
            let stored = again.get::<Transform>(moon_here).unwrap().load();
            assert_eq!(stored.scale, size);
            let is = pose_of(&again, moon_here).unwrap();
            let same = is.rotation.dot(rotation).abs();
            assert!(same > 1.0 - 1e-12, "{size:?}: {is:?}");
            assert!(is.position.distance(pose.position) < 1e-6, "{is:?}");
        }
    }

    #[test]
    fn a_pose_that_is_not_finite_is_refused_by_name() {
        let mut world = World::new();
        let key = frame_key("earth");
        let mut nowhere = goes(FrameTime(0));
        nowhere.pose.position.x = f64::NAN;
        let say = |world: &mut World| {
            let error = set_led_pose(world, key, &nowhere, order(1, 1)).unwrap_err();
            error.to_string()
        };
        let text = say(&mut world);
        assert!(text.contains(&key.0.to_string()), "{text}");
        frame(&mut world, "earth", None);
        let text = say(&mut world);
        assert!(text.contains("'earth'"), "{text}");
        let mut kept = kept_at_600();
        kept.poses[0].pose.position.x = f64::NAN;
        let problems = put_back_frames(&mut world, kept);
        let text = problems[0].to_string();
        assert!(text.contains("'earth'"), "{text}");
    }

    #[test]
    fn a_pose_for_another_frame_is_refused_by_name() {
        let (mut world, [_, folder, moon]) = with_folder(10.0, 2.0);
        let record = moon_record(&world);
        let kept = {
            set_pose(&mut world, moon, super::tests::moon()).unwrap();
            keep_frames(&world)
        };
        world.reparent(folder, None).unwrap();
        let before = pose_of(&world, moon);
        let refused = |problem: &FrameError| {
            assert!(matches!(problem, FrameError::UnderAnother { .. }));
            let text = problem.to_string();
            assert!(
                text.contains("'moon'") && text.contains("the level"),
                "{text}"
            );
        };
        refused(&set_pose_in_frame(&mut world, moon, &record).unwrap_err());
        let key = frame_key("moon");
        refused(&set_led_pose(&mut world, key, &record, order(1, 1)).unwrap_err());
        let problems = put_back_frames(&mut world, kept);
        assert_eq!(problems.len(), 1);
        refused(&problems[0]);
        assert_eq!(pose_of(&world, moon), before);
        // It is not taken for the newest one either.
        let there = goes(FrameTime(0));
        assert_eq!(set_led_pose(&mut world, key, &there, order(1, 1)), Ok(true));
    }

    #[test]
    fn a_kept_pose_of_a_frame_that_is_away_is_kept_again() {
        let kept = kept_at_600();
        let mut world = World::new();
        frame(&mut world, "mars", None);
        hold_poses(&world);
        assert!(put_back_frames(&mut world, kept.clone()).is_empty());
        set_time(&mut world, seconds(600));
        let id = "earth".to_owned();
        assert_eq!(let_poses_in(&mut world), [FrameError::NotHere { id }]);
        assert!(let_poses_in(&mut world).is_empty(), "once");
        pass_time_to(&mut world, seconds(700));
        let text = serde_json::to_string(&keep_frames(&world)).unwrap();
        let again: KeptFrames = serde_json::from_str(&text).unwrap();
        assert_eq!((again.time, &again.poses), (seconds(700), &kept.poses));

        frame(&mut world, "earth", None);
        pass_time_to(&mut world, seconds(710));
        is_at(&world, 21_300_000.0, "it came");
        assert_eq!(keep_frames(&world).poses.len(), 1);

        // With the level, its frames are over.
        let mut world = World::new();
        put_kept(&mut world);
        forget_kept(&world);
        assert!(keep_frames(&world).poses.is_empty());
    }

    #[test]
    fn kept_poses_come_back_after_the_scripts_began() {
        let mut world = World::new();
        let earth = frame(&mut world, "earth", None);
        let moon = frame(&mut world, "moon", None);
        set_time(&mut world, seconds(600));
        put_kept(&mut world);
        let key = frame_key("moon");
        set_led_pose(&mut world, key, &goes(seconds(600)), order(1, 1)).unwrap();
        pass_time_to(&mut world, seconds(601));
        // A script starts it as in a new game; then the save's values follow.
        let start = FramePose::still_at(frame_time(&world));
        set_pose(&mut world, earth, start).unwrap();
        for owner in [earth, moon] {
            let mut transform = world.get::<Transform>(owner).unwrap().load();
            transform.position[0] = 1.0;
            world.get_mut::<Transform>(owner).unwrap().set(transform);
        }
        assert!(put_back_again(&mut world).is_empty());
        is_at(&world, 18_030_000.0, "as kept");
        let stored = world.get::<Transform>(moon).unwrap().load().position[0];
        assert_eq!(stored, 18_030_000.0, "what moved a led one is undone");
        let next = seconds(601).after(Duration::from_millis(20));
        assert!(pass_time_to(&mut world, next).is_empty(), "nothing to say");
        // Only once: from now on the game may put it elsewhere.
        set_pose(&mut world, earth, FramePose::still_at(next)).unwrap();
        put_back_again(&mut world);
        is_at(&world, 0.0, "as the game put it");
        // Nor what a newer store does not have.
        let mut world = World::new();
        let earth = frame(&mut world, "earth", None);
        set_time(&mut world, seconds(600));
        put_kept(&mut world);
        is_at(&world, 18_000_000.0, "as kept");
        put_back_frames(&mut world, KeptFrames::default());
        set_pose(&mut world, earth, FramePose::still_at(seconds(600))).unwrap();
        put_back_again(&mut world);
        is_at(&world, 0.0, "the older store is over");
    }
}
