//! Where frames are, and how they go.
//!
//! A [`Transform`] turns by `f32` angles, whose rounding is up to 0.85 m at
//! Earth's radius. So a frame has a [`FramePose`] in `f64`, and its
//! `Transform` follows from that. Two may say where a frame is, and the last
//! of them in a tick is right:
//!
//! * [`set_pose`] and [`set_pose_in_frame`]: the frame goes on by itself from
//!   there, with the velocity and spin it was given.
//! * Whoever writes the owner's `Transform` (a script, a body, the editor).
//!   The velocity is then how far it went since the last tick, and a frame
//!   that nobody writes any more stands still. Not so for a frame that is led
//!   from elsewhere ([`follow`], [`set_led_pose`](super::set_led_pose)).
//!
//! Whether the `Transform` was written is seen by comparing it with what it
//! was last given here, so a write counts at once, for every reader.
//!
//! Poses are relative to the owner's [`Parent`], as transforms are. Going from
//! one frame to another ([`convert`], [`convert_pose`]) goes through the
//! nearest object above both, never through the world's middle, which may be
//! too far away for `f64`. [`world_pose_of`] is where any object is in the
//! level, as exact for a frame as for what stands on it.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use glam::{DMat3, DMat4, DQuat, DVec3};
use pulsar_scenedb::{Entity, World};
use serde::{Deserialize, Serialize};

use super::keys::{called, frame_key_of, frame_of, key_as_number, FrameKey, LEVEL_FRAME};
use super::waiting::{self, PoseOrder};
use super::{FrameError, RigidFrame};
use crate::components::{Parent, Transform, TransformValue};
use crate::hierarchy_transform::{euler_degrees, rotation_of, MAX_DEPTH};

/// Game time in nanoseconds: 0 when a game begins, and it stands still while
/// the game is paused. At a planet's speed a microsecond is 30 mm.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct FrameTime(pub i64);

impl FrameTime {
    #[must_use]
    pub fn after(self, step: Duration) -> Self {
        let step = i64::try_from(step.as_nanos()).unwrap_or(i64::MAX);
        Self(self.0.saturating_add(step))
    }

    /// Negative when `self` is before `earlier`.
    pub fn seconds_since(self, earlier: Self) -> f64 {
        self.0.saturating_sub(earlier.0) as f64 / 1e9
    }
}

/// Where a frame is in its parent, or anything else in a frame, and how it
/// goes from there. The default is at rest in the middle at time 0; for any
/// other time, [`FramePose::still_at`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FramePose {
    /// Metres.
    pub position: DVec3,
    pub rotation: DQuat,
    /// Metres per second, in the parent's axes.
    pub velocity: DVec3,
    /// Radians per second around this axis, in the parent's axes.
    pub spin: DVec3,
    /// When it is there.
    pub at: FrameTime,
}

impl FramePose {
    /// At rest in the middle at `time`. For a frame that goes from where it is
    /// put now, `time` is [`frame_time`].
    #[must_use]
    pub fn still_at(time: FrameTime) -> Self {
        Self {
            at: time,
            ..Self::default()
        }
    }

    pub(super) fn is_finite(&self) -> bool {
        self.position.is_finite()
            && self.rotation.is_finite()
            && self.velocity.is_finite()
            && self.spin.is_finite()
    }
}

/// A point in a frame. `frame` is [`LEVEL_FRAME`] for the level itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Place {
    #[serde(with = "key_as_number")]
    pub frame: FrameKey,
    /// Metres from the frame's middle, in its axes. A child of the frame's
    /// object has it as the position of its transform.
    pub at: DVec3,
}

/// Where `pose` is at `time`, before or after its own, when its velocity and
/// spin stay as they are.
///
/// Take each step from the same `pose`. Adding step to step rounds every time:
/// up to 0.15 m in 10,000 ticks at the distance of the Sun.
pub fn pose_at(pose: &FramePose, time: FrameTime) -> FramePose {
    let seconds = time.seconds_since(pose.at);
    let mut then = FramePose { at: time, ..*pose };
    if seconds != 0.0 {
        then.position += pose.velocity * seconds;
        if pose.spin != DVec3::ZERO {
            let turn = DQuat::from_scaled_axis(pose.spin * seconds);
            then.rotation = (turn * pose.rotation).normalize();
        }
    }
    then
}

/// The game time of a world ([`World::extension`]).
#[derive(Default)]
struct FrameClock {
    time: Mutex<Clock>,
    /// The newest [`Posed::number`].
    poses: AtomicU64,
    /// [`FrameError::ClockBehind`] was said, and no time has passed since.
    is_behind: AtomicBool,
}

/// A clock that several machines share is corrected by less than this. One that
/// is further behind is wrong, or its machine began again.
const FAR_BEHIND: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Default)]
struct Clock {
    /// The time of the last tick.
    before: FrameTime,
    now: FrameTime,
}

fn clock(world: &World) -> Clock {
    let clock = world.extension::<FrameClock>();
    let now = clock
        .time
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    *now
}

fn set_clock(world: &World, now: Clock) {
    let clock = world.extension::<FrameClock>();
    clock.is_behind.store(false, Ordering::Relaxed);
    *clock
        .time
        .lock()
        .unwrap_or_else(|poison| poison.into_inner()) = now;
}

fn next_number(world: &World) -> u64 {
    let clock = world.extension::<FrameClock>();
    clock.poses.fetch_add(1, Ordering::Relaxed) + 1
}

/// How far `to` is behind the clock, when that is far and has not been said.
fn unsaid_behind(world: &World, to: FrameTime) -> Option<Duration> {
    let behind = clock(world).now.0.saturating_sub(to.0);
    let behind = Duration::from_nanos(u64::try_from(behind).unwrap_or(0));
    let is_said = &world.extension::<FrameClock>().is_behind;
    (behind > FAR_BEHIND && !is_said.load(Ordering::Relaxed)).then_some(behind)
}

/// The time of the tick that runs, or ran last.
pub fn frame_time(world: &World) -> FrameTime {
    clock(world).now
}

/// Who says where a frame is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Lead {
    /// This machine, until a pose comes from another.
    #[default]
    Unsaid,
    /// Another machine: a written `Transform` counts for nothing.
    Elsewhere,
    /// This machine: a pose that still comes from another is late.
    Here,
}

/// On a frame's owner, from the first tick or [`set_pose`] on. Private,
/// because it is only right together with the owner's `Transform`:
/// [`pose_of`] reads both.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Posed {
    /// What the frame goes on from.
    given: FramePose,
    /// Where that is in this tick.
    now: FramePose,
    /// Where it was in the last one.
    before: (DVec3, DQuat),
    /// The owner's `Transform` as it was when this was written.
    told: TransformValue,
    /// The owner's parent, likewise.
    parent: Option<Entity>,
    /// Someone else moves it, by writing the `Transform`.
    by_transform: bool,
    lead: Lead,
    /// Of the last pose that came from another machine.
    led: Option<PoseOrder>,
    /// One was written and undone, and that has been said.
    is_undone: bool,
    /// Of its newest pose ([`super::FrameRecord::number`]).
    number: u64,
}

impl Posed {
    fn at_rest(world: &World, owner: Entity, transform: &TransformValue, at: FrameTime) -> Self {
        let now = resting(transform, at);
        Self {
            given: now,
            now,
            before: (now.position, now.rotation),
            told: *transform,
            parent: parent_of(world, owner),
            by_transform: true,
            lead: Lead::Unsaid,
            led: None,
            is_undone: false,
            number: next_number(world),
        }
    }

    fn follows(&self) -> bool {
        self.lead == Lead::Elsewhere
    }

    /// Go on from `pose`, as if it always had.
    fn give(&mut self, pose: FramePose, clock: Clock, number: u64) {
        self.number = number;
        self.given = FramePose {
            rotation: pose.rotation.normalize(),
            ..pose
        };
        self.now = pose_at(&self.given, clock.now);
        let before = pose_at(&self.given, clock.before);
        self.before = (before.position, before.rotation);
    }

    fn is_written(&self, transform: &TransformValue) -> bool {
        transform.position != self.told.position || transform.rotation != self.told.rotation
    }

    /// A write says that it is elsewhere.
    fn is_moved(&self, transform: &TransformValue) -> bool {
        !self.follows() && self.is_written(transform)
    }

    /// Where it is, with the owner's `Transform` as it is now. What was not
    /// written keeps its precision: moving a planet does not round its turn.
    fn place(&self, transform: &TransformValue) -> (DVec3, DQuat) {
        if self.follows() {
            return (self.now.position, self.now.rotation);
        }
        let position = if transform.position == self.told.position {
            self.now.position
        } else {
            DVec3::from_array(transform.position)
        };
        let rotation = if transform.rotation == self.told.rotation {
            self.now.rotation
        } else {
            rotation_of(transform)
        };
        (position, rotation)
    }

    /// Its pose by where the `Transform` has it now and in the last tick.
    fn measured(&self, transform: &TransformValue, clock: Clock) -> FramePose {
        let (position, rotation) = self.place(transform);
        let mut pose = FramePose {
            position,
            rotation,
            at: clock.now,
            ..self.now
        };
        let seconds = clock.now.seconds_since(clock.before);
        if seconds > 0.0 {
            pose.velocity = (position - self.before.0) / seconds;
            pose.spin = turn_between(self.before.1, rotation) / seconds;
        }
        pose
    }

    /// Its parent and its size are part of what others are told of it.
    fn is_same_there(&self, parent: Option<Entity>, transform: &TransformValue) -> bool {
        self.parent == parent && self.told.scale == transform.scale
    }

    /// With what was written in the tick that `clock` has.
    fn settled(
        mut self,
        world: &World,
        owner: Entity,
        transform: &TransformValue,
        clock: Clock,
    ) -> Self {
        let parent = parent_of(world, owner);
        let mut is_new = !self.is_same_there(parent, transform);
        self.by_transform |= self.is_moved(transform);
        if self.by_transform {
            let had = self.now;
            self.now = self.measured(transform, clock);
            self.given = self.now;
            is_new |= self.now != had;
        }
        if is_new {
            self.number = next_number(world);
        }
        self.told = *transform;
        self.parent = parent;
        self
    }

    /// In the next tick, which is at `now`.
    fn begun(mut self, now: FrameTime) -> Self {
        self.before = (self.now.position, self.now.rotation);
        if self.by_transform {
            self.now.at = now;
            self.given = self.now;
        } else {
            self.now = pose_at(&self.given, now);
        }
        self
    }

    /// In a tick in which no time passed: how far it is moved from here on is
    /// the way of one tick, however many of these there are.
    fn held_up(mut self) -> Self {
        if self.by_transform {
            self.before = (self.now.position, self.now.rotation);
        }
        self
    }

    /// The next tick finds nothing to do here.
    fn is_still(&self, parent: Option<Entity>, transform: &TransformValue) -> bool {
        !self.is_written(transform)
            && self.is_same_there(parent, transform)
            && self.now.velocity == DVec3::ZERO
            && self.now.spin == DVec3::ZERO
            && self.before == (self.now.position, self.now.rotation)
    }
}

fn parent_of(world: &World, object: Entity) -> Option<Entity> {
    world.get::<Parent>(object).map(|parent| parent.0)
}

fn resting(transform: &TransformValue, at: FrameTime) -> FramePose {
    FramePose {
        position: DVec3::from_array(transform.position),
        rotation: rotation_of(transform),
        ..FramePose::still_at(at)
    }
}

/// The shortest turn that takes `from` to `to`: its axis times its angle.
fn turn_between(from: DQuat, to: DQuat) -> DVec3 {
    let turn = to * from.conjugate();
    let turn = if turn.w < 0.0 { -turn } else { turn };
    let half_sine = turn.xyz().length();
    if half_sine == 0.0 {
        return DVec3::ZERO;
    }
    // `DQuat::to_scaled_axis` takes turns under 2e-8 for none, and a moon
    // turns about that much in a tick.
    turn.xyz() * (2.0 * half_sine.atan2(turn.w) / half_sine)
}

/// The matrix of `entity`, whose transform is `transform`, in its parent. The
/// one place that decides between a pose and a transform.
pub(crate) fn local_matrix(world: &World, entity: Entity, transform: &TransformValue) -> DMat4 {
    let (position, rotation) = match world.get::<Posed>(entity) {
        Some(posed) => posed.place(transform),
        None => (
            DVec3::from_array(transform.position),
            rotation_of(transform),
        ),
    };
    let scale = DVec3::from_array(transform.scale.map(f64::from));
    DMat4::from_scale_rotation_translation(scale, rotation, position)
}

/// The pose of the frame `owner` in this tick; `None` when it is no frame.
pub fn pose_of(world: &World, owner: Entity) -> Option<FramePose> {
    world.get::<RigidFrame>(owner)?;
    let transform = world.get::<Transform>(owner)?.load();
    let clock = clock(world);
    Some(match world.get::<Posed>(owner) {
        Some(posed) if posed.is_moved(&transform) => posed.measured(&transform, clock),
        Some(posed) => FramePose {
            at: clock.now,
            ..posed.now
        },
        None => resting(&transform, clock.now),
    })
}

/// Put the frame `owner` where `pose` says in its direct parent. It goes on
/// from there by itself, until this is called again or its `Transform` is
/// written.
///
/// `pose.at` is when it is there, and it has gone on since: a pose for now has
/// the time [`frame_time`]. The way to its new place is no speed.
pub fn set_pose(world: &mut World, owner: Entity, pose: FramePose) -> Result<(), FrameError> {
    let (transform, posed) = frame_at(world, owner, clock(world))?;
    give(world, owner, posed, pose, transform.scale)
}

/// [`set_pose`] with the pose and size `owner` has in the frame above it, which
/// is what [`super::FrameRecord::there`] and [`pose_in_frame`] say: whatever
/// ordinary objects are between the two, here or where that was read. Refused
/// when the frame above is not `there.frame`.
///
/// To leave the size as it is, change the pose in what [`pose_in_frame`] says.
/// Under an object that is turned and not equally large in all directions, the
/// turn is as near as a turn can be.
pub fn set_pose_in_frame(
    world: &mut World,
    owner: Entity,
    there: &ObjectPose,
) -> Result<(), FrameError> {
    let (_, posed) = frame_at(world, owner, clock(world))?;
    give_in_frame(world, owner, posed, there)
}

/// Put the frame `owner` where it was kept: at `pose` in the frame `above`. Its
/// size stays the one in its `Transform`, which is saved.
pub(super) fn give_kept(
    world: &mut World,
    owner: Entity,
    above: FrameKey,
    pose: FramePose,
) -> Result<(), FrameError> {
    let (transform, posed) = frame_at(world, owner, clock(world))?;
    let now = pose_in_frame(world, owner).ok_or_else(|| not_finite(world, owner))?;
    let there = ObjectPose {
        frame: above,
        pose,
        scale: now.scale,
    };
    let mut there = in_parent(world, owner, &there)?.pose;
    let parent = parent_of(world, owner);
    let is_flat = transform.scale.contains(&0.0);
    if parent != frame_over(world, owner).0 && !is_flat {
        // This turn is for a size that is mirrored on x or not at all. The
        // owner's own may be mirrored on other axes, which is a half turn away.
        // The turn of a flat one was carried over as it is.
        let mut axes = DVec3::from_array(transform.scale.map(f64::from)).signum();
        axes.x *= axes.element_product();
        there.rotation *= DQuat::from_mat3(&DMat3::from_diagonal(axes));
    }
    give(world, owner, posed, there, transform.scale)
}

fn give_in_frame(
    world: &mut World,
    owner: Entity,
    posed: Posed,
    there: &ObjectPose,
) -> Result<(), FrameError> {
    let there = in_parent(world, owner, there)?;
    let scale = there.scale.as_vec3().to_array();
    give(world, owner, posed, there.pose, scale)
}

/// `there`, which is in the frame above `owner`, in its direct parent.
fn in_parent(world: &World, owner: Entity, there: &ObjectPose) -> Result<Space, FrameError> {
    let (above, key) = frame_over(world, owner);
    if key != there.frame {
        return Err(FrameError::UnderAnother {
            frame: called(world, owner),
            above: above.map_or_else(|| "the level".into(), |above| called(world, above)),
        });
    }
    let there = Space {
        pose: there.pose,
        scale: there.scale,
    };
    let there = there.carried(world, above, parent_of(world, owner));
    there.ok_or_else(|| not_finite(world, owner))
}

pub(super) fn not_finite(world: &World, owner: Entity) -> FrameError {
    FrameError::NotFinite {
        frame: called(world, owner),
    }
}

fn give(
    world: &mut World,
    owner: Entity,
    mut posed: Posed,
    pose: FramePose,
    scale: [f32; 3],
) -> Result<(), FrameError> {
    posed.give(pose, clock(world), next_number(world));
    // Also when it was given finite, but for a time too long ago.
    if !posed.now.is_finite() || !scale.iter().all(|it| it.is_finite()) {
        return Err(not_finite(world, owner));
    }
    posed.by_transform = false;
    write(world, owner, posed, scale);
    Ok(())
}

/// Another machine leads the frame `owner`, or not any more (`false`): this one
/// does then, and what still comes from the other is late. While another does,
/// the frame goes by [`set_led_pose`](super::set_led_pose) and [`set_pose`]
/// alone. A `Transform` that is written here all the same is put back in the
/// next tick; until then
/// [`world_transform_of`](crate::hierarchy_transform::world_transform_of) and
/// the renderer have what was written.
///
/// The frame goes on as it went, both when this begins and when it ends. It is
/// not kept ([`super::keep_frames`]), and gone when the frame is made an
/// ordinary object or a new game begins ([`restart_time`]).
pub fn follow(world: &mut World, owner: Entity, follows: bool) -> Result<(), FrameError> {
    let clock = clock(world);
    let (transform, posed) = frame_at(world, owner, clock)?;
    let lead = if follows { Lead::Elsewhere } else { Lead::Here };
    if posed.lead == lead {
        return Ok(());
    }
    let mut posed = posed.settled(world, owner, &transform, clock);
    // One that nobody spoke of goes where it is put, as before.
    if follows || posed.follows() {
        posed.by_transform = false;
    }
    (posed.lead, posed.is_undone) = (lead, false);
    if posed.by_transform {
        world.insert(owner, posed);
    } else {
        write(world, owner, posed, transform.scale);
    }
    Ok(())
}

/// Put the frame `owner` where the machine that leads it says, which has said
/// so in this `order`. `false`, and nothing done, when that is late.
pub(super) fn give_led(
    world: &mut World,
    owner: Entity,
    there: &ObjectPose,
    order: PoseOrder,
) -> Result<bool, FrameError> {
    if is_late(world, owner, order) {
        return Ok(false);
    }
    let (_, mut posed) = frame_at(world, owner, clock(world))?;
    (posed.lead, posed.led) = (Lead::Elsewhere, Some(order));
    give_in_frame(world, owner, posed, there)?;
    Ok(true)
}

/// Whether a pose of another machine is older than what `owner` has.
pub(super) fn is_late(world: &World, owner: Entity, order: PoseOrder) -> bool {
    let posed = world.get::<Posed>(owner);
    posed.is_some_and(|it| it.lead == Lead::Here || it.led.is_some_and(|led| order <= led))
}

/// Whether another machine leads the frame `owner`.
pub(super) fn is_led(world: &World, owner: Entity) -> bool {
    world
        .get::<Posed>(owner)
        .is_some_and(|posed| posed.follows())
}

/// Undo now what was written to the `Transform`s of the frames that another
/// machine leads.
pub(super) fn undo_writes(world: &mut World) {
    for owner in owners(world) {
        let transform = world.get::<Transform>(owner).map(|it| it.load());
        let posed = world.get::<Posed>(owner).copied();
        let (Some(transform), Some(posed)) = (transform, posed) else {
            continue;
        };
        if posed.follows() && transform != posed.told {
            write(world, owner, posed, posed.told.scale);
        }
    }
}

fn frame_at(
    world: &World,
    owner: Entity,
    clock: Clock,
) -> Result<(TransformValue, Posed), FrameError> {
    if !world.is_alive(owner) {
        return Err(FrameError::NoSuchObject);
    }
    let transform = world.get::<Transform>(owner).map(|it| it.load());
    let (Some(transform), Some(_)) = (transform, world.get::<RigidFrame>(owner)) else {
        return Err(FrameError::NotAFrame);
    };
    let posed = match world.get::<Posed>(owner) {
        Some(posed) => *posed,
        None => Posed::at_rest(world, owner, &transform, clock.now),
    };
    Ok((transform, posed))
}

/// The number of the newest pose of the frame `owner`
/// ([`super::FrameRecord::number`]); 0 before its first tick.
pub(super) fn number_of(world: &World, owner: Entity) -> u64 {
    world.get::<Posed>(owner).map_or(0, |posed| posed.number)
}

/// What the frame `owner` goes on from by itself; `None` when it goes where its
/// `Transform` is put.
pub(super) fn given_pose(world: &World, owner: Entity) -> Option<FramePose> {
    let transform = world.get::<Transform>(owner)?.load();
    let posed = world.get::<Posed>(owner)?;
    let is_own = !posed.by_transform && !posed.is_moved(&transform);
    is_own.then_some(posed.given)
}

/// Store `posed`, and its place and `scale` in the `Transform`.
fn write(world: &mut World, owner: Entity, mut posed: Posed, scale: [f32; 3]) {
    posed.told = TransformValue {
        position: posed.now.position.to_array(),
        rotation: euler_degrees(posed.now.rotation),
        scale,
    };
    posed.parent = parent_of(world, owner);
    let is_new = |stored: &Transform| stored.load() != posed.told;
    if world.get::<Transform>(owner).is_some_and(is_new) {
        if let Some(mut stored) = world.get_mut::<Transform>(owner) {
            stored.set(posed.told);
        }
    }
    world.insert(owner, posed);
}

/// Begin a tick, `step` after the last one: what was written since is the pose
/// now, and the frames that go by themselves go on. Once a tick, before
/// anything reads where frames are. While the game is paused, not at all.
///
/// [`pass_time_at_rest`] first: it needs no exclusive access. Returns what
/// [`pass_time_to`] does.
pub fn pass_time(world: &mut World, step: Duration) -> Vec<FrameError> {
    let to = frame_time(world).after(step);
    pass_time_to(world, to)
}

/// [`pass_time`] for a tick that is at `to`, by a clock that several machines
/// share. Time never goes back: when it is `to` already or later, the frames
/// stay where they are until the clock has caught up.
///
/// Returns what whoever runs the game should know, each once:
///
/// * [`FrameError::LedElsewhere`]: something here writes the `Transform` of a
///   frame that another machine leads ([`follow`]).
/// * [`FrameError::ClockBehind`]: `to` is more than a second behind.
/// * Why a pose that waited for its frame could not be given to it
///   ([`super::set_led_pose`], [`super::put_back_frames`]).
pub fn pass_time_to(world: &mut World, to: FrameTime) -> Vec<FrameError> {
    let mut problems = waiting::arrive(world);
    if let Some(behind) = unsaid_behind(world, to) {
        let clock = world.extension::<FrameClock>();
        clock.is_behind.store(true, Ordering::Relaxed);
        problems.push(FrameError::ClockBehind { behind });
    }
    let ended = clock(world);
    let goes_on = to > ended.now;
    for owner in owners(world) {
        let Some(transform) = world.get::<Transform>(owner).map(|it| it.load()) else {
            continue;
        };
        let is_undone = world
            .get::<Posed>(owner)
            .is_some_and(|posed| posed.follows() && posed.is_written(&transform));
        let posed = match world.get::<Posed>(owner) {
            Some(posed) if posed.is_still(parent_of(world, owner), &transform) => continue,
            Some(posed) => posed.settled(world, owner, &transform, ended),
            None => Posed::at_rest(world, owner, &transform, ended.now),
        };
        let mut posed = if goes_on {
            posed.begun(to)
        } else {
            posed.held_up()
        };
        if is_undone && !posed.is_undone {
            posed.is_undone = true;
            problems.push(FrameError::LedElsewhere {
                frame: called(world, owner),
            });
        }
        if posed.by_transform {
            world.insert(owner, posed);
        } else {
            write(world, owner, posed, transform.scale);
        }
    }
    if goes_on {
        let before = ended.now;
        set_clock(world, Clock { before, now: to });
    }
    problems
}

/// [`pass_time`] when every frame stands still, or there is none: only the
/// time goes on. `false`, and nothing done, when it takes more, or when there
/// is something to say.
pub fn pass_time_at_rest(world: &World, step: Duration) -> bool {
    pass_time_to_at_rest(world, frame_time(world).after(step))
}

/// [`pass_time_at_rest`] for [`pass_time_to`].
pub fn pass_time_to_at_rest(world: &World, to: FrameTime) -> bool {
    if waiting::is_due(world) || unsaid_behind(world, to).is_some() {
        return false;
    }
    let at_rest = world.query::<&RigidFrame>().all(|(owner, _)| {
        let Some(transform) = world.get::<Transform>(owner) else {
            return true;
        };
        let posed = world.get::<Posed>(owner);
        let parent = parent_of(world, owner);
        posed.is_some_and(|posed| posed.is_still(parent, &transform.load()))
    });
    let before = clock(world).now;
    if at_rest && to > before {
        set_clock(world, Clock { before, now: to });
    }
    at_rest
}

/// A new game begins at time 0 in `world`, which an editor may have played
/// before. Frames stay where they are, and those that were given a velocity
/// keep it. No other machine leads any of them yet, and no pose waits for one.
///
/// Not for a game that goes on, or one that joins others: [`set_time`].
pub fn restart_time(world: &mut World) {
    waiting::forget(world);
    move_clock(world, FrameTime(0), |_, _, posed| {
        posed.now.at = FrameTime(0);
        posed.given = posed.now;
        (posed.lead, posed.led, posed.is_undone) = (Lead::Unsaid, None, false);
    });
}

/// The clock is at `time`, before or after what it was. The frames that go by
/// themselves are where they are at that time, by the poses they were given:
/// it makes no difference whether those came before or after this. The others
/// stay where they are.
pub fn set_time(world: &mut World, time: FrameTime) {
    set_time_for(world, time, |_, _| true);
}

/// The same, but only the frames whose object `goes` are where they are at that
/// time. The others stay where they are and go on from there as they went: a
/// ship that a script gave a velocity is where it flew, by whatever clock.
pub fn set_time_for(world: &mut World, time: FrameTime, goes: impl Fn(&World, Entity) -> bool) {
    move_clock(world, time, |world, owner, posed| {
        if posed.by_transform || !goes(world, owner) {
            posed.now.at = time;
            posed.given = posed.now;
        } else {
            posed.now = pose_at(&posed.given, time);
        }
    });
}

/// `to` is now, without a way that led there: `change` says where each frame is.
fn move_clock(world: &mut World, to: FrameTime, change: impl Fn(&World, Entity, &mut Posed)) {
    let ended = clock(world);
    for owner in owners(world) {
        let transform = world.get::<Transform>(owner).map(|it| it.load());
        let posed = world.get::<Posed>(owner).copied();
        let (Some(transform), Some(posed)) = (transform, posed) else {
            continue;
        };
        let mut posed = posed.settled(world, owner, &transform, ended);
        if posed.by_transform {
            (posed.now.velocity, posed.now.spin) = (DVec3::ZERO, DVec3::ZERO);
        }
        change(world, owner, &mut posed);
        posed.number = next_number(world);
        posed.before = (posed.now.position, posed.now.rotation);
        if posed.by_transform {
            world.insert(owner, posed);
        } else {
            write(world, owner, posed, transform.scale);
        }
    }
    set_clock(
        world,
        Clock {
            before: to,
            now: to,
        },
    );
}

fn owners(world: &World) -> Vec<Entity> {
    let owners = world.query::<&RigidFrame>();
    owners.map(|(owner, _)| owner).collect()
}

/// Whether the frame `owner` went somewhere in the last tick or goes on from
/// this one.
pub(super) fn is_moving(world: &World, owner: Entity) -> bool {
    world.get::<Posed>(owner).is_some_and(|posed| {
        posed.now.velocity != DVec3::ZERO
            || posed.now.spin != DVec3::ZERO
            || (posed.now.position, posed.now.rotation) != posed.before
    })
}

/// `owner` is no frame any more: its `Transform` alone says where it is.
pub(super) fn forget(world: &mut World, owner: Entity) {
    if world.get::<Posed>(owner).is_some() {
        world.remove::<Posed>(owner);
    }
}

/// `from` as a point in the frame `to`, at `time`; `None` when one of the
/// frames is not in this world. Frames are taken to go on as they do now.
pub fn convert(world: &World, from: Place, to: FrameKey, time: FrameTime) -> Option<Place> {
    let thing = FramePose {
        position: from.at,
        ..FramePose::still_at(time)
    };
    let there = convert_pose(world, from.frame, &thing, to)?;
    Some(Place {
        frame: to,
        at: there.position,
    })
}

/// How a thing goes in the frame `to` that goes as `thing` says in the frame
/// `from`, at the time `thing.at`. What stands `r` from the middle of a frame
/// that spins by `w` goes `w × r` faster outside of it.
pub fn convert_pose(
    world: &World,
    from: FrameKey,
    thing: &FramePose,
    to: FrameKey,
) -> Option<FramePose> {
    let object = |key: FrameKey| match key {
        LEVEL_FRAME => Some(None),
        key => frame_of(world, key).map(Some),
    };
    let thing = Thing::new(*thing, DVec3::ONE);
    Some(carry(world, object(from)?, thing, object(to)?)?.pose)
}

/// Where an object is, how it goes and how large it is, in the frame `frame`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ObjectPose {
    #[serde(with = "key_as_number")]
    pub frame: FrameKey,
    pub pose: FramePose,
    /// Of a mirrored object, x is negative.
    pub scale: DVec3,
}

/// Where `object` is in the level in this tick, in `f64`; `None` when it has no
/// `Transform`. The same for a frame and for what stands on it, which
/// [`world_transform_of`](crate::hierarchy_transform::world_transform_of) with
/// its `f32` angles is not: at Earth's radius they are up to 0.85 m apart.
///
/// The velocity is that of the frames it is in, and of `object` itself when it
/// is one. Nobody here knows how anything else goes.
pub fn world_pose_of(world: &World, object: Entity) -> Option<ObjectPose> {
    let from = parent_of(world, object);
    let own = Space::of(world, object, clock(world).now)?;
    let there = own.carried(world, from, None)?;
    Some(ObjectPose {
        frame: LEVEL_FRAME,
        pose: there.pose,
        scale: there.scale,
    })
}

/// Where `object` is in the nearest frame above it in this tick, through the
/// ordinary objects between them; in the level when there is none. As
/// [`world_pose_of`] in everything else.
pub fn pose_in_frame(world: &World, object: Entity) -> Option<ObjectPose> {
    let (above, frame) = frame_over(world, object);
    let own = Space::of(world, object, clock(world).now)?;
    let there = own.carried(world, parent_of(world, object), above)?;
    Some(ObjectPose {
        frame,
        pose: there.pose,
        scale: there.scale,
    })
}

/// The nearest frame above `object`; `None` and [`LEVEL_FRAME`] when there is
/// none.
fn frame_over(world: &World, object: Entity) -> (Option<Entity>, FrameKey) {
    let mut above = parent_of(world, object);
    for _ in 0..MAX_DEPTH {
        let Some(object) = above else {
            break;
        };
        if let Some(key) = frame_key_of(world, object) {
            return (above, key);
        }
        above = parent_of(world, object);
    }
    (above, LEVEL_FRAME)
}

/// The place of [`pose_in_frame`], for [`convert`].
pub fn place_of(world: &World, object: Entity) -> Option<Place> {
    let there = pose_in_frame(world, object)?;
    Some(Place {
        frame: there.frame,
        at: there.pose.position,
    })
}

/// What [`carry`] takes from one space to another.
#[derive(Clone, Copy)]
struct Thing {
    /// Its rotation is without what a mirrored or uneven scale does to it.
    pose: FramePose,
    /// Its rotation and scale as a matrix, with all of it.
    axes: DMat3,
}

impl Thing {
    fn new(pose: FramePose, scale: DVec3) -> Self {
        Self {
            pose,
            axes: DMat3::from_quat(pose.rotation) * DMat3::from_diagonal(scale),
        }
    }
}

/// `thing` in the space of the object `to` instead of that of `from`; `None` is
/// the level.
fn carry(
    world: &World,
    from: Option<Entity>,
    mut thing: Thing,
    to: Option<Entity>,
) -> Option<Thing> {
    let (from, to) = (Above::of(world, from)?, Above::of(world, to)?);
    let (mut out, mut into) = (from.objects(), to.objects());
    // What is above both moves both.
    while let (Some((a, below_a)), Some((b, below_b))) = (out.split_last(), into.split_last()) {
        if a != b {
            break;
        }
        (out, into) = (below_a, below_b);
    }
    for &object in out {
        thing = Space::of(world, object, thing.pose.at)?.outward(thing);
    }
    for &object in into.iter().rev() {
        thing = Space::of(world, object, thing.pose.at)?.inward(thing);
    }
    thing.pose.is_finite().then_some(thing)
}

/// An object and all above it, itself first.
struct Above {
    objects: [Entity; MAX_DEPTH],
    count: usize,
}

impl Above {
    fn of(world: &World, object: Option<Entity>) -> Option<Self> {
        let mut above = Self {
            objects: [Entity::DANGLING; MAX_DEPTH],
            count: 0,
        };
        let mut next = object;
        while let Some(object) = next.filter(|it| world.get::<Transform>(*it).is_some()) {
            *above.objects.get_mut(above.count)? = object;
            above.count += 1;
            next = parent_of(world, object);
        }
        Some(above)
    }

    fn objects(&self) -> &[Entity] {
        &self.objects[..self.count]
    }
}

/// How an object, and with it what is inside, is in its parent.
#[derive(Clone, Copy)]
pub(crate) struct Space {
    pose: FramePose,
    scale: DVec3,
}

impl Space {
    fn of(world: &World, object: Entity, time: FrameTime) -> Option<Self> {
        let transform = world.get::<Transform>(object)?.load();
        let pose = match world.get::<Posed>(object) {
            Some(posed) if posed.is_moved(&transform) => {
                pose_at(&posed.measured(&transform, clock(world)), time)
            }
            Some(posed) => pose_at(&posed.given, time),
            // Nobody knows how an ordinary group goes.
            None => resting(&transform, time),
        };
        Some(Self {
            pose,
            scale: DVec3::from_array(transform.scale.map(f64::from)),
        })
    }

    /// This object under `to`, when its parent is `from`.
    fn carried(self, world: &World, from: Option<Entity>, to: Option<Entity>) -> Option<Self> {
        if from == to {
            return Some(self);
        }
        let thing = carry(world, from, Thing::new(self.pose, self.scale), to)?;
        // As `from_matrix` does it, which puts a mirror on x.
        let (scale, rotation, _) = DMat4::from_mat3(thing.axes).to_scale_rotation_translation();
        let mut there = Self {
            pose: thing.pose,
            scale: self.scale,
        };
        // What is flat has no axes to tell its turn by.
        if rotation.is_finite() {
            there.pose.rotation = rotation;
            there.scale = scale;
        }
        Some(there)
    }

    /// What turns clockwise turns the other way in a mirror.
    fn mirrored_turn(&self) -> DVec3 {
        let signs = self.scale.signum();
        signs * signs.element_product()
    }

    fn outward(&self, thing: Thing) -> Thing {
        let Self { pose, scale } = self;
        let Thing { pose: thing, axes } = thing;
        let from_middle = pose.rotation * (*scale * thing.position);
        Thing {
            pose: FramePose {
                position: pose.position + from_middle,
                rotation: pose.rotation * thing.rotation,
                velocity: pose.velocity
                    + pose.spin.cross(from_middle)
                    + pose.rotation * (*scale * thing.velocity),
                spin: pose.spin + pose.rotation * (self.mirrored_turn() * thing.spin),
                at: thing.at,
            },
            axes: DMat3::from_quat(pose.rotation) * DMat3::from_diagonal(*scale) * axes,
        }
    }

    fn inward(&self, thing: Thing) -> Thing {
        let Self { pose, scale } = self;
        let Thing { pose: thing, axes } = thing;
        let back = pose.rotation.conjugate();
        let from_middle = thing.position - pose.position;
        let velocity = thing.velocity - pose.velocity - pose.spin.cross(from_middle);
        Thing {
            pose: FramePose {
                position: back * from_middle / *scale,
                rotation: back * thing.rotation,
                velocity: back * velocity / *scale,
                spin: self.mirrored_turn() * (back * (thing.spin - pose.spin)),
                at: thing.at,
            },
            axes: DMat3::from_diagonal(scale.recip()) * DMat3::from_quat(back) * axes,
        }
    }
}

/// The pose the frame `owner` has under `parent` when it goes on as it does;
/// `None` when it has none of its own.
pub(crate) fn pose_under(world: &World, owner: Entity, parent: Option<Entity>) -> Option<Space> {
    world.get::<Posed>(owner)?;
    let from = parent_of(world, owner);
    Space::of(world, owner, clock(world).now)?.carried(world, from, parent)
}

/// `owner` has got another parent, and is there as [`pose_under`] said.
pub(crate) fn put_under(world: &mut World, owner: Entity, there: Space) {
    let Some(mut posed) = world.get::<Posed>(owner).copied() else {
        return;
    };
    posed.give(there.pose, clock(world), next_number(world));
    write(world, owner, posed, there.scale.as_vec3().to_array());
}

#[cfg(test)]
mod tests {
    use std::f64::consts::FRAC_PI_2;

    use super::*;
    use crate::frames::{frame_key, make_frame, table_matrix};
    use crate::hierarchy_transform::{
        reparent_keeping_world, to_matrix, world_matrix_of, world_transform_of, write_transforms,
    };
    use crate::world_ext::{SceneWorldExt, SpawnObject};

    const TICK: Duration = Duration::from_nanos(16_666_667);
    const AU: f64 = 1.496e11;

    fn object(world: &mut World, id: &str, parent: Option<Entity>) -> Entity {
        let object = SpawnObject::new(id).with_id(id).with_parent(parent);
        world.spawn_object(object).unwrap()
    }

    fn frame(world: &mut World, id: &str, parent: Option<Entity>, pose: FramePose) -> Entity {
        let owner = object(world, id, parent);
        make_frame(world, owner).unwrap();
        set_pose(world, owner, pose).unwrap();
        owner
    }

    fn turned(x: f64, y: f64, z: f64) -> DQuat {
        DQuat::from_scaled_axis(DVec3::new(x, y, z))
    }

    /// Around the Sun, and once a day around itself.
    fn earth() -> FramePose {
        FramePose {
            position: DVec3::new(AU, 0.0, 3.0e8),
            rotation: turned(0.4, 2.6, 0.3),
            velocity: DVec3::new(17_000.0, 0.0, 24_450.0),
            spin: DVec3::new(0.0, 7.292e-5, 0.0),
            at: FrameTime(0),
        }
    }

    fn hours(hours: i64) -> FrameTime {
        FrameTime(hours * 3_600_000_000_000)
    }

    /// Write the `Transform` as a script does, through a shared borrow.
    fn move_to(world: &World, owner: Entity, change: impl FnOnce(&mut TransformValue)) {
        let mut transform = world.get::<Transform>(owner).unwrap().load();
        change(&mut transform);
        write_transforms(world, &[(owner, transform)]);
    }

    #[test]
    fn ten_thousand_ticks_are_one_long_step() {
        let mut world = World::new();
        let owner = frame(&mut world, "earth", None, earth());
        for _ in 0..10_000 {
            pass_time(&mut world, TICK);
        }
        let time = FrameTime(0).after(TICK * 10_000);
        assert_eq!(frame_time(&world), time);
        let once = pose_at(&earth(), time);
        let ticked = pose_of(&world, owner).unwrap();
        assert!(ticked.position.distance(once.position) < 1e-4);
        assert!(turn_between(ticked.rotation, once.rotation).length() < 1e-12);
        // And the formula by itself, there and back.
        let back = pose_at(&once, FrameTime(0));
        assert!(back.position.distance(earth().position) < 1e-4);
        assert!(turn_between(back.rotation, earth().rotation).length() < 1e-12);
        // 166.7 s at 24.45 km/s.
        let went = once.position.z - earth().position.z;
        assert!((went - 24_450.0 * 166.666_67).abs() < 1e-3, "{went}");
    }

    #[test]
    fn nested_spinning_frames_give_back_what_they_get() {
        let mut world = World::new();
        let star = FramePose {
            position: DVec3::new(5.0e9, -2.0e9, 1.0e9),
            rotation: turned(0.3, 0.7, -0.2),
            spin: DVec3::new(0.0, 2.9e-6, 0.0),
            ..FramePose::default()
        };
        let moon = FramePose {
            position: DVec3::new(3.844e8, 1.0e7, 0.0),
            rotation: turned(1.0, -0.5, 2.0),
            velocity: DVec3::new(0.0, 30.0, 1022.0),
            spin: DVec3::new(0.0, 2.66e-6, 0.0),
            ..FramePose::default()
        };
        let mars = FramePose {
            position: DVec3::new(1.0e11, 1.0e9, -1.1e11),
            rotation: turned(2.0, 0.1, 0.4),
            velocity: DVec3::new(17_000.0, 0.0, -17_000.0),
            spin: DVec3::new(0.0, 7.1e-5, 1.0e-5),
            ..FramePose::default()
        };
        let star = frame(&mut world, "star", None, star);
        let earth = frame(&mut world, "earth", Some(star), earth());
        // An ordinary group between two frames counts as well.
        let group = object(&mut world, "group", Some(earth));
        move_to(&world, group, |it| it.position = [10.0, 20.0, 30.0]);
        frame(&mut world, "moon", Some(group), moon);
        frame(&mut world, "mars", Some(star), mars);

        for time in [hours(0), FrameTime(1_000_000_000), hours(1), hours(24)] {
            let thing = FramePose {
                position: DVec3::new(1.2e6, -8.0e5, 9.9e5),
                rotation: turned(0.1, 0.2, 0.3),
                velocity: DVec3::new(1.0, -2.0, 0.5),
                spin: DVec3::new(0.0, 0.1, 0.0),
                at: time,
            };
            let moon = frame_key("moon");
            for to in [frame_key("mars"), frame_key("star"), LEVEL_FRAME] {
                let there = convert_pose(&world, moon, &thing, to).unwrap();
                assert!(there.position.length() > 1.0e10, "far away");
                let back = convert_pose(&world, to, &there, moon).unwrap();
                let off = back.position.distance(thing.position);
                assert!(off < 2e-4, "{off} m off");
                let off = back.velocity.distance(thing.velocity);
                assert!(off < 1e-6, "{off} m/s off");
                assert!(turn_between(back.rotation, thing.rotation).length() < 1e-12);
                assert!(back.spin.distance(thing.spin) < 1e-12);

                let place = Place {
                    frame: moon,
                    at: thing.position,
                };
                let place = convert(&world, place, to, time).unwrap();
                assert_eq!((place.frame, place.at), (to, there.position));
            }
        }
        let nowhere = Place::default();
        let unknown = frame_key("pluto");
        assert_eq!(convert(&world, nowhere, unknown, hours(0)), None);
    }

    /// Two frames at the Sun's distance are 100 m apart: going through the
    /// world would lose a tenth of a millimetre.
    #[test]
    fn what_both_frames_are_in_is_left_out() {
        let mut world = World::new();
        let earth = frame(&mut world, "earth", None, earth());
        let still = |x: f64| FramePose {
            position: DVec3::new(x, 0.0, 0.0),
            ..FramePose::default()
        };
        frame(&mut world, "ship", Some(earth), still(0.25));
        frame(&mut world, "station", Some(earth), still(100.5));
        let place = Place {
            frame: frame_key("ship"),
            at: DVec3::new(0.1, 0.0, 0.0),
        };
        let place = convert(&world, place, frame_key("station"), hours(7)).unwrap();
        assert!((place.at.x - -100.15).abs() < 1e-12, "{:?}", place.at);
    }

    #[test]
    fn what_stands_on_a_spinning_frame_goes_with_it() {
        let mut world = World::new();
        let pose = FramePose {
            velocity: DVec3::new(5.0, 0.0, 0.0),
            spin: DVec3::new(0.0, 2.0, 0.0),
            ..FramePose::default()
        };
        frame(&mut world, "wheel", None, pose);
        let stands = FramePose {
            position: DVec3::new(3.0, 0.0, 0.0),
            ..FramePose::default()
        };
        let there = convert_pose(&world, frame_key("wheel"), &stands, LEVEL_FRAME).unwrap();
        // V + w × r.
        assert_eq!(there.velocity, DVec3::new(5.0, 0.0, -6.0));
        assert_eq!(there.spin, pose.spin);
        // It is where it goes: the place a moment later says the same.
        let place = Place {
            frame: frame_key("wheel"),
            at: stands.position,
        };
        let later = convert(&world, place, LEVEL_FRAME, FrameTime(1_000)).unwrap();
        let went = (later.at - there.position) / 1e-6;
        assert!(went.distance(there.velocity) < 1e-4, "{went:?}");
    }

    #[test]
    fn a_planet_and_what_stands_on_it_are_where_its_pose_has_them() {
        let mut world = World::new();
        let owner = frame(&mut world, "earth", None, earth());
        let house = object(&mut world, "house", Some(owner));
        let surface = DVec3::new(3.0e6, 5.0e6, 2.5e6);
        move_to(&world, house, |it| it.position = surface.to_array());
        for _ in 0..100 {
            pass_time(&mut world, TICK);
            let pose = pose_at(&earth(), frame_time(&world));
            let expected = pose.rotation * surface;
            // Before it is rounded to the `f32` of the renderer's table.
            let matrix = table_matrix(&world, owner, pose.position).unwrap();
            let there = matrix.transform_point3(surface);
            assert!(there.distance(expected) < 1e-3, "{there:?} {expected:?}");
            let house = world_matrix_of(&world, house).unwrap().w_axis.truncate();
            assert!((house - pose.position).distance(expected) < 1e-3);
        }
        // The transform follows, as well as it can.
        let transform = world.get::<Transform>(owner).unwrap().load();
        let pose = pose_of(&world, owner).unwrap();
        assert_eq!(transform.position, pose.position.to_array());
        let rounded = to_matrix(&transform).transform_vector3(surface);
        let off = rounded.distance(pose.rotation * surface);
        assert!((1e-3..1.0).contains(&off), "{off} m");
    }

    #[test]
    fn a_frame_and_what_stands_on_it_have_one_world_pose() {
        let mut world = World::new();
        let sun = FramePose {
            rotation: turned(0.2, 0.0, 0.9),
            spin: DVec3::new(0.0, 2.9e-6, 0.0),
            ..FramePose::default()
        };
        let sun = frame(&mut world, "sun", None, sun);
        // As the first in the level, and under another frame.
        let places = [("earth", "house", None), ("mars", "hut", Some(sun))];
        for (planet, house, parent) in places {
            let owner = frame(&mut world, planet, parent, earth());
            let house = object(&mut world, house, Some(owner));
            let surface = DVec3::new(3.0e6, 5.0e6, 2.5e6);
            move_to(&world, house, |it| it.position = surface.to_array());
            let mut rounded_off: f64 = 0.0;
            for _ in 0..100 {
                pass_time(&mut world, TICK);
                let planet = world_pose_of(&world, owner).unwrap().pose;
                let on_it = planet.position + planet.rotation * surface;
                let house_pose = world_pose_of(&world, house).unwrap();
                let off = house_pose.pose.position.distance(on_it);
                assert!(off < 1e-3, "{off} m");
                let matrix = world_matrix_of(&world, house).unwrap();
                let off = matrix.w_axis.truncate().distance(on_it);
                assert!(off < 1e-3, "{off} m from its matrix");
                assert!(house_pose.scale.distance(DVec3::ONE) < 1e-12);
                // The ground goes round under it as well.
                let ground = planet.velocity + planet.spin.cross(planet.rotation * surface);
                assert!(house_pose.pose.velocity.distance(ground) < 1e-6);
                let rounded = to_matrix(&world_transform_of(&world, owner).unwrap());
                let rounded = rounded.transform_point3(surface);
                rounded_off = rounded_off.max(rounded.distance(on_it));
            }
            assert!(rounded_off > 1e-3, "or a transform would do");
        }
    }

    #[test]
    fn a_world_pose_is_the_matrix_of_the_object() {
        let mut world = World::new();
        let group = object(&mut world, "group", None);
        let mirrored = object(&mut world, "mirrored", Some(group));
        let flat = object(&mut world, "flat", Some(mirrored));
        move_to(&world, group, |it| {
            it.position = [5.0, 6.0, 7.0];
            it.rotation = [10.0, 20.0, 30.0];
            it.scale = [2.0; 3];
        });
        move_to(&world, mirrored, |it| {
            it.position = [1.0, 2.0, 3.0];
            it.rotation = [40.0, 0.0, 50.0];
            it.scale = [1.0, -3.0, 0.5];
        });
        for object in [group, mirrored] {
            let there = world_pose_of(&world, object).unwrap();
            let (pose, matrix) = (there.pose, world_matrix_of(&world, object).unwrap());
            let made =
                DMat4::from_scale_rotation_translation(there.scale, pose.rotation, pose.position);
            assert!(made.abs_diff_eq(matrix, 1e-12), "{made} {matrix}");
        }
        move_to(&world, flat, |it| it.scale = [0.0; 3]);
        assert!(world_pose_of(&world, flat).unwrap().pose.is_finite());
    }

    #[test]
    fn a_written_transform_is_the_pose() {
        let mut world = World::new();
        let owner = frame(&mut world, "earth", None, earth());
        pass_time(&mut world, TICK);
        let before = pose_of(&world, owner).unwrap();

        // At once, and what was not written is as exact as it was.
        move_to(&world, owner, |it| it.position = [7.0, 0.0, 0.0]);
        let written = pose_of(&world, owner).unwrap();
        assert_eq!(written.position, DVec3::new(7.0, 0.0, 0.0));
        assert_eq!(written.rotation, before.rotation);
        let matrix = world_matrix_of(&world, owner).unwrap();
        assert_eq!(matrix.w_axis.truncate(), written.position);

        // The velocity is how far it goes in a tick.
        pass_time(&mut world, Duration::from_millis(20));
        for x in [8.0, 9.0] {
            move_to(&world, owner, |it| {
                it.position[0] = x;
                it.rotation = [0.0, (x * 2.0) as f32, 0.0];
            });
            let pose = pose_of(&world, owner).unwrap();
            assert!((pose.velocity.x - 50.0).abs() < 1e-9, "{pose:?}");
            pass_time(&mut world, Duration::from_millis(20));
        }
        let pose = pose_of(&world, owner).unwrap();
        let turn = 2.0_f64.to_radians() / 0.02;
        assert!((pose.spin.y - turn).abs() < 1e-6, "{pose:?}");

        // Nobody moves it any more: it stands, and does not drift on.
        pass_time(&mut world, TICK);
        let pose = pose_of(&world, owner).unwrap();
        assert_eq!(pose.position, DVec3::new(9.0, 0.0, 0.0));
        assert_eq!((pose.velocity, pose.spin), (DVec3::ZERO, DVec3::ZERO));
        assert_eq!(pose.at, frame_time(&world));
    }

    #[test]
    fn the_last_writer_of_a_tick_is_right() {
        let mut world = World::new();
        let owner = frame(&mut world, "ship", None, FramePose::default());
        let given = FramePose {
            position: DVec3::new(100.0, 0.0, 0.0),
            velocity: DVec3::new(50.0, 0.0, 0.0),
            ..FramePose::default()
        };
        let second = Duration::from_secs(1);
        let x = |world: &World| pose_of(world, owner).unwrap().position.x;

        move_to(&world, owner, |it| it.position[0] = 5.0);
        set_pose(&mut world, owner, given).unwrap();
        assert_eq!(x(&world), 100.0);
        pass_time(&mut world, second);
        assert_eq!(x(&world), 150.0);

        let at = frame_time(&world);
        set_pose(&mut world, owner, FramePose { at, ..given }).unwrap();
        move_to(&world, owner, |it| it.position[0] = 5.0);
        assert_eq!(x(&world), 5.0);
        pass_time(&mut world, second);
        assert_eq!(x(&world), 5.0);

        // A new size is no new place.
        let at = frame_time(&world);
        set_pose(&mut world, owner, FramePose { at, ..given }).unwrap();
        move_to(&world, owner, |it| it.scale = [2.0; 3]);
        pass_time(&mut world, second);
        assert_eq!(x(&world), 150.0);
        let transform = world.get::<Transform>(owner).unwrap().load();
        assert_eq!(transform.scale, [2.0; 3]);
    }

    #[test]
    fn a_pose_is_for_frames_and_finite() {
        let mut world = World::new();
        let group = object(&mut world, "group", None);
        let error = set_pose(&mut world, group, FramePose::default()).unwrap_err();
        assert_eq!(error, FrameError::NotAFrame);
        assert_eq!(pose_of(&world, group), None);
        make_frame(&mut world, group).unwrap();
        let nowhere = FramePose {
            position: DVec3::NAN,
            ..FramePose::default()
        };
        let not_finite = FrameError::NotFinite {
            frame: "'group' (id 'group')".into(),
        };
        let error = set_pose(&mut world, group, nowhere).unwrap_err();
        assert_eq!(error, not_finite);
        // Finite when it was there, and not now.
        pass_time(&mut world, Duration::from_secs(10));
        let too_fast = FramePose {
            velocity: DVec3::splat(f64::MAX),
            ..FramePose::default()
        };
        let error = set_pose(&mut world, group, too_fast).unwrap_err();
        assert_eq!(error, not_finite);
        assert_eq!(pose_of(&world, group).unwrap().position, DVec3::ZERO);
        world.despawn_tree(group);
        let error = set_pose(&mut world, group, FramePose::default()).unwrap_err();
        assert_eq!(error, FrameError::NoSuchObject);
    }

    #[test]
    fn a_pose_for_now_is_where_the_frame_is() {
        let mut world = World::new();
        pass_time(&mut world, Duration::from_secs(600));
        let pose = FramePose {
            position: DVec3::new(1.0, 2.0, 3.0),
            velocity: DVec3::new(30_000.0, 0.0, 0.0),
            ..FramePose::still_at(frame_time(&world))
        };
        let owner = frame(&mut world, "ship", None, pose);
        assert_eq!(pose_of(&world, owner), Some(pose));
    }

    #[test]
    fn a_frame_that_is_put_somewhere_was_not_fast() {
        let mut world = World::new();
        let owner = frame(&mut world, "ship", None, FramePose::default());
        let second = Duration::from_secs(1);
        pass_time(&mut world, second);
        let far = FramePose {
            position: DVec3::new(AU, 0.0, 0.0),
            velocity: DVec3::new(10.0, 0.0, 0.0),
            ..FramePose::still_at(frame_time(&world))
        };
        set_pose(&mut world, owner, far).unwrap();
        // A body pushes it a little in the same tick.
        move_to(&world, owner, |it| it.position[0] += 2.0);
        let velocity = pose_of(&world, owner).unwrap().velocity;
        assert!((velocity.x - 12.0).abs() < 1e-3, "{velocity:?}");
    }

    #[test]
    fn a_frame_keeps_its_axes_and_its_turn_under_a_mirrored_parent() {
        let mut world = World::new();
        let mirror = object(&mut world, "mirror", None);
        move_to(&world, mirror, |it| {
            it.position = [3.0, 4.0, 5.0];
            it.scale = [1.0, -1.0, 1.0];
        });
        let pose = FramePose {
            position: DVec3::new(100.0, 20.0, 3.0),
            rotation: turned(0.3, 0.8, -0.4),
            velocity: DVec3::new(1.0, 2.0, 3.0),
            spin: DVec3::new(0.1, 0.2, 0.3),
            ..FramePose::default()
        };
        let stays = frame(&mut world, "stays", None, pose);
        let goes = frame(&mut world, "goes", None, pose);
        pass_time(&mut world, TICK);
        let same = |world: &World| {
            let matrix = |object| world_matrix_of(world, object).unwrap();
            let (stays, goes) = (matrix(stays), matrix(goes));
            assert!(goes.abs_diff_eq(stays, 1e-9), "{goes} {stays}");
        };
        reparent_keeping_world(&mut world, goes, Some(mirror)).unwrap();
        same(&world);
        pass_time(&mut world, Duration::from_secs(2));
        same(&world);
        reparent_keeping_world(&mut world, goes, None).unwrap();
        same(&world);
    }

    #[test]
    fn a_frame_keeps_going_under_another_parent() {
        let mut world = World::new();
        let earth = frame(&mut world, "earth", None, earth());
        let pose = FramePose {
            position: DVec3::new(100.0, 0.0, 0.0),
            velocity: DVec3::new(10.0, 0.0, 0.0),
            ..FramePose::default()
        };
        let ship = frame(&mut world, "ship", Some(earth), pose);
        pass_time(&mut world, TICK);
        let of_ship = |world: &World| {
            let middle = FramePose {
                at: frame_time(world),
                ..FramePose::default()
            };
            convert_pose(world, frame_key("ship"), &middle, LEVEL_FRAME).unwrap()
        };
        let before = of_ship(&world);
        reparent_keeping_world(&mut world, ship, None).unwrap();
        let after = of_ship(&world);
        assert!(after.position.distance(before.position) < 1e-4);
        assert!(after.velocity.distance(before.velocity) < 1e-6);
        assert!(turn_between(after.rotation, before.rotation).length() < 1e-12);
        pass_time(&mut world, Duration::from_secs(1));
        let went = of_ship(&world).position - before.position;
        assert!(went.distance(before.velocity) < 1e-3, "{went:?}");
    }

    #[test]
    fn without_a_moving_frame_only_the_time_goes_on() {
        let mut world = World::new();
        let folder = object(&mut world, "folder", None);
        assert!(pass_time_at_rest(&world, TICK));
        assert_eq!(frame_time(&world), FrameTime(0).after(TICK));

        make_frame(&mut world, folder).unwrap();
        assert!(!pass_time_at_rest(&world, TICK), "it is new");
        assert_eq!(frame_time(&world), FrameTime(0).after(TICK));
        pass_time(&mut world, TICK);
        assert!(pass_time_at_rest(&world, TICK));
        assert_eq!(frame_time(&world), FrameTime(0).after(TICK * 3));

        // After any time at rest, a tick's way is still a tick's.
        move_to(&world, folder, |it| it.position[0] = 1.0);
        let velocity = pose_of(&world, folder).unwrap().velocity;
        assert!((velocity.x - 1.0 / TICK.as_secs_f64()).abs() < 1e-9);
        assert!(!pass_time_at_rest(&world, TICK));
    }

    #[test]
    fn time_goes_to_where_a_shared_clock_is_and_never_back() {
        let mut world = World::new();
        let to = FrameTime(5_000_000_000);
        assert!(pass_time_to_at_rest(&world, to));
        assert_eq!(frame_time(&world), to);
        // One that is a little behind.
        assert!(pass_time_to_at_rest(&world, FrameTime(4_500_000_000)));
        assert_eq!(frame_time(&world), to);

        let start = FramePose {
            at: to,
            rotation: DQuat::IDENTITY,
            ..earth()
        };
        let owner = frame(&mut world, "earth", None, start);
        // Steps of any length, and one in a tick that came too early.
        for seconds in [6, 6, 5, 4000, 4001] {
            let time = FrameTime(seconds * 1_000_000_000);
            let expected = frame_time(&world).max(time);
            pass_time_to(&mut world, time);
            assert_eq!(frame_time(&world), expected);
            let pose = pose_of(&world, owner).unwrap();
            assert_eq!(pose, pose_at(&start, expected));
        }
    }

    #[test]
    fn a_led_frame_goes_only_where_it_is_told() {
        let mut world = World::new();
        let second = Duration::from_secs(1);
        let given = FramePose {
            velocity: DVec3::new(10.0, 0.0, 0.0),
            ..FramePose::default()
        };
        let owner = frame(&mut world, "ship", None, given);
        let x = |world: &World| pose_of(world, owner).unwrap().position.x;
        let stored = |world: &World| world.get::<Transform>(owner).unwrap().load().position[0];
        follow(&mut world, owner, true).unwrap();
        move_to(&world, owner, |it| it.position[0] = -500.0);
        assert_eq!(x(&world), 0.0);
        assert_eq!(world_matrix_of(&world, owner).unwrap().w_axis.x, 0.0);
        let told = [FrameError::LedElsewhere {
            frame: "'ship' (id 'ship')".into(),
        }];
        assert_eq!(pass_time(&mut world, second), told);
        assert_eq!((x(&world), stored(&world)), (10.0, 10.0));
        move_to(&world, owner, |it| it.position[0] = -500.0);
        assert!(pass_time(&mut world, second).is_empty(), "once");
        assert_eq!((x(&world), stored(&world)), (20.0, 20.0));

        // What the one that leads it says does count.
        let pose = FramePose {
            position: DVec3::new(100.0, 0.0, 0.0),
            ..FramePose::still_at(frame_time(&world))
        };
        set_pose(&mut world, owner, pose).unwrap();
        // Also for one that stands still.
        move_to(&world, owner, |it| it.position[0] = -500.0);
        assert!(!pass_time_at_rest(&world, second));
        pass_time(&mut world, second);
        assert_eq!((x(&world), stored(&world)), (100.0, 100.0));

        follow(&mut world, owner, false).unwrap();
        pass_time(&mut world, second);
        assert_eq!(x(&world), 100.0);
        move_to(&world, owner, |it| it.position[0] = 7.0);
        assert_eq!(x(&world), 7.0);
    }

    #[test]
    fn a_frame_that_a_body_moved_goes_on_when_it_is_led() {
        let mut world = World::new();
        let owner = frame(&mut world, "ship", None, FramePose::default());
        let second = Duration::from_secs(1);
        pass_time(&mut world, second);
        move_to(&world, owner, |it| it.position[0] = 10.0);
        follow(&mut world, owner, true).unwrap();
        pass_time(&mut world, second);
        assert_eq!(pose_of(&world, owner).unwrap().position.x, 20.0);
    }

    #[test]
    fn a_place_is_in_the_nearest_frame_through_ordinary_parents() {
        let mut world = World::new();
        let earth = frame(&mut world, "earth", None, earth());
        let town = object(&mut world, "town", Some(earth));
        let house = object(&mut world, "house", Some(town));
        move_to(&world, town, |it| {
            it.position = [6.0e6, 0.0, 0.0];
            it.rotation = [0.0, 90.0, 0.0];
        });
        move_to(&world, house, |it| it.position = [0.0, 2.0, -10.0]);
        pass_time(&mut world, TICK);
        let there = pose_in_frame(&world, house).unwrap();
        assert_eq!(there.frame, frame_key("earth"));
        // A quarter turn to the left: what is ahead of the town is at -x.
        let expected = DVec3::new(6.0e6 - 10.0, 2.0, 0.0);
        assert!(there.pose.position.distance(expected) < 1e-6, "{there:?}");
        assert!(turn_between(there.pose.rotation, turned(0.0, FRAC_PI_2, 0.0)).length() < 1e-6);
        // The planet's own way is not in it.
        let own = (there.pose.velocity, there.pose.spin);
        assert_eq!(own, (DVec3::ZERO, DVec3::ZERO));

        // The same place as the world has it.
        let place = place_of(&world, house).unwrap();
        let time = frame_time(&world);
        let in_level = convert(&world, place, LEVEL_FRAME, time).unwrap();
        let world_pose = world_pose_of(&world, house).unwrap();
        assert!(in_level.at.distance(world_pose.pose.position) < 1e-3);
        // The planet itself is in the level.
        let planet = place_of(&world, earth).unwrap();
        assert_eq!(planet.frame, LEVEL_FRAME);
        assert_eq!(planet.at, pose_of(&world, earth).unwrap().position);
    }

    #[test]
    fn a_new_game_starts_at_zero_with_frames_where_they_are() {
        let mut world = World::new();
        let start = earth();
        let goes = frame(&mut world, "earth", None, start);
        let carried = frame(&mut world, "ship", None, FramePose::default());
        pass_time(&mut world, TICK);
        move_to(&world, carried, |it| it.position[0] = 3.0);
        let there = pose_of(&world, goes).unwrap();
        // Written there by mistake, while another machine led it.
        let led = frame(&mut world, "led", None, FramePose::default());
        follow(&mut world, led, true).unwrap();
        move_to(&world, led, |it| it.position[0] = -500.0);
        restart_time(&mut world);
        let stored = world.get::<Transform>(led).unwrap().load();
        assert_eq!(stored.position[0], 0.0, "undone");
        move_to(&world, led, |it| it.position[0] = 4.0);
        let led = pose_of(&world, led).unwrap();
        assert_eq!(led.position.x, 4.0, "nobody leads it in the new game");
        assert_eq!(frame_time(&world), FrameTime(0));
        let at = FrameTime(0);
        assert_eq!(pose_of(&world, goes), Some(FramePose { at, ..there }));
        let ship = pose_of(&world, carried).unwrap();
        assert_eq!((ship.position.x, ship.velocity), (3.0, DVec3::ZERO));
        pass_time(&mut world, TICK);
        let pose = pose_of(&world, goes).unwrap();
        let went = pose.position.z - there.position.z;
        assert!((went - start.velocity.z * TICK.as_secs_f64()).abs() < 1e-4);
    }

    #[test]
    fn the_clock_can_be_set_to_any_time() {
        let mut world = World::new();
        let start = FramePose {
            rotation: DQuat::IDENTITY,
            ..earth()
        };
        let goes = frame(&mut world, "earth", None, start);
        let carried = frame(&mut world, "ship", None, FramePose::default());
        pass_time(&mut world, TICK);
        move_to(&world, carried, |it| it.position[0] = 3.0);
        for time in [hours(5), hours(1), FrameTime(0)] {
            set_time(&mut world, time);
            assert_eq!(frame_time(&world), time);
            assert_eq!(pose_of(&world, goes), Some(pose_at(&start, time)));
            let ship = pose_of(&world, carried).unwrap();
            assert_eq!((ship.position.x, ship.velocity), (3.0, DVec3::ZERO));
        }
    }

    /// A ship flew into the world of a server whose clock was another.
    #[test]
    fn some_frames_go_on_from_where_they_are_whatever_the_time() {
        let mut world = World::new();
        let earth = frame(&mut world, "earth", None, earth());
        let flies = FramePose {
            velocity: DVec3::X,
            ..FramePose::default()
        };
        let ship = frame(&mut world, "ship", None, flies);
        pass_time(&mut world, TICK);
        let there = pose_of(&world, ship).unwrap();
        let start = pose_of(&world, earth).unwrap();
        set_time_for(&mut world, hours(5), |_, object| object == earth);
        assert_eq!(frame_time(&world), hours(5));
        assert!(pose_of(&world, earth).unwrap().position != start.position);
        let at = hours(5);
        assert_eq!(pose_of(&world, ship), Some(FramePose { at, ..there }));
        pass_time(&mut world, TICK);
        let went = pose_of(&world, ship).unwrap().position.x - there.position.x;
        assert!((went - TICK.as_secs_f64()).abs() < 1e-6, "{went}");
    }

    #[test]
    fn a_clock_that_is_far_behind_says_so_once() {
        let mut world = World::new();
        frame(&mut world, "earth", None, earth());
        let folder = World::new();
        set_time(&mut world, hours(2));
        let late = FrameTime(hours(2).0 - 500_000_000);
        assert!(pass_time_to(&mut world, late).is_empty(), "a correction");
        let behind = [FrameError::ClockBehind {
            behind: Duration::from_secs(3600),
        }];
        assert_eq!(pass_time_to(&mut world, hours(1)), behind);
        assert!(pass_time_to(&mut world, hours(1)).is_empty(), "once");
        assert!(pass_time_to(&mut world, hours(3)).is_empty());
        assert_eq!(pass_time_to(&mut world, hours(2)), behind, "again");

        // Also with nothing that moves.
        assert!(pass_time_to_at_rest(&folder, hours(2)));
        assert!(!pass_time_to_at_rest(&folder, hours(1)));
        let mut folder = folder;
        assert_eq!(pass_time_to(&mut folder, hours(1)), behind);
        assert!(pass_time_to_at_rest(&folder, hours(1)));
        assert_eq!(frame_time(&folder), hours(2));
    }

    #[test]
    fn what_moves_while_the_clock_waits_is_not_fast_after() {
        let mut world = World::new();
        let owner = frame(&mut world, "ship", None, FramePose::default());
        let tick = Duration::from_millis(100);
        let go = |world: &mut World, to| {
            move_to(world, owner, |it| it.position[0] += 1.0);
            let velocity = pose_of(world, owner).unwrap().velocity.x;
            assert!((velocity - 10.0).abs() < 1e-9, "{velocity}");
            pass_time_to(world, to);
        };
        pass_time(&mut world, tick);
        let held_at = FrameTime(0).after(tick * 2);
        for _ in 0..10 {
            go(&mut world, held_at);
        }
        go(&mut world, held_at.after(tick));
        assert_eq!(pose_of(&world, owner).unwrap().position.x, 11.0);
    }

    #[test]
    fn another_parent_and_another_size_are_new_to_others() {
        let mut world = World::new();
        let earth = frame(&mut world, "earth", None, FramePose::default());
        let ship = frame(&mut world, "ship", None, FramePose::default());
        pass_time(&mut world, TICK);
        let mut had = number_of(&world, ship);
        let mut is_new = |world: &mut World| {
            if !pass_time_at_rest(world, TICK) {
                pass_time(world, TICK);
            }
            let number = number_of(world, ship);
            std::mem::replace(&mut had, number) != number
        };
        assert!(!is_new(&mut world));
        world.reparent(ship, Some(earth)).unwrap();
        assert!(is_new(&mut world));
        assert!(!is_new(&mut world), "once");
        move_to(&world, ship, |it| it.scale = [2.0; 3]);
        assert!(is_new(&mut world));
        assert!(!is_new(&mut world), "once");
    }
}
