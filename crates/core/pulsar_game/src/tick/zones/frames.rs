//! The frames of the map (`crate::zones::map`) are at the same place on every
//! server: one moves each and tells the others, and all have one clock.
//!
//! The clock is that of the first zone there is. The others ask it for the time and go a little
//! faster or slower until theirs is the same. One that is far behind, because it was
//! away, goes on at the right time at once, and so does the first one when it was
//! away itself. What is loose on a frame goes along then. A server where nothing
//! is a frame has the time that it has: nobody asks for it.
//!
//! A server that moves a frame and begins again has the pose that its store has.
//! The others may have heard a later one, so they tell it what they know.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Duration;

use engine_backend::scene::frames::{
    self, frame_of, frame_records, frame_time, set_led_pose, set_pose_in_frame, FrameError,
    FrameKey, FramePose, FrameRecord, FrameTime, ObjectPose, PoseOrder, RigidFrame,
};
use engine_backend::scene::hierarchy_transform::{world_transform_of, write_transforms};
use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::TransformValue;
use glam::DVec3;
use pulsar_scenedb::{Entity, World};

use super::look::Look;
use super::Zoned;
use crate::clock::Instant;
use crate::tick::TickLoop;
use crate::zones::grounds::{put_on, world_place, Grounds};
use crate::zones::map::Ground;
use crate::zones::moves::{OfFrames, SaidPose, Word};
use crate::zones::Zone;

/// How often the first zone is asked for the time.
const ASK_EVERY: Duration = Duration::from_secs(1);
/// The same until it is known.
const ASK_FIRST: Duration = Duration::from_millis(50);

/// How many answers are compared: the one that was fastest says it best.
const ANSWERS: usize = 8;
/// After how many of them the clock is set.
const ENOUGH: usize = 4;

/// A clock is made to go faster or slower by this part of a tick.
const STEER: i64 = 50;

/// One that is further behind than this is set, in nanoseconds.
const FAR: i64 = 1_000_000_000;

/// What this server and the others know of the frames.
pub(super) struct Frames {
    /// This run of this server.
    run: u64,
    met: BTreeSet<Zone>,
    /// Those of them that are to hear what this server knows of their frames.
    unsaid: BTreeSet<Zone>,
    /// Those this server moves.
    led: BTreeMap<FrameKey, Led>,
    /// What was heard last of the others.
    heard: BTreeMap<FrameKey, SaidPose>,
    /// What others said since the last tick.
    said: Vec<(Zone, OfFrames)>,
    /// What the next tick begins with.
    changes: Vec<Change>,
    /// What was loose on frames that are elsewhere since this tick began.
    loose: Vec<Loose>,
    clock: Clock,
    /// There are frames here: the time counts.
    is_timed: bool,
}

/// Something that goes along with a frame.
pub(super) struct Loose {
    pub object: Entity,
    pub on: Ground,
    /// Where it is on it.
    pub place: TransformValue,
    /// Where the world had it before.
    pub was: DVec3,
}

struct Led {
    /// The first half of the `PoseOrder`.
    start: u64,
    /// The number of the pose it began with, and when that was; `None`: it has got
    /// another one since.
    began: Option<(u64, FrameTime)>,
    /// The start and number that each zone was told last.
    told: BTreeMap<Zone, (u64, u64)>,
}

/// How far off the game time of this server is.
struct Clock {
    began: Instant,
    asked: Option<Instant>,
    /// How long each answer took and how far ahead the first zone was, both in
    /// nanoseconds, by a clock that is not steered.
    answers: VecDeque<(i64, i64)>,
    /// How much this one was steered since.
    steered: i64,
    is_set: bool,
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            began: Instant::now(),
            asked: None,
            answers: VecDeque::new(),
            steered: 0,
            is_set: false,
        }
    }
}

impl Clock {
    /// How far ahead the shared time is, by the best answer.
    fn ahead(&self) -> Option<i64> {
        let best = self.answers.iter().min_by_key(|(took, _)| *took)?;
        Some(best.1 - self.steered)
    }

    /// What to ask, if it is time to.
    fn ask(&mut self, now: FrameTime) -> Option<OfFrames> {
        let every = if self.is_set { ASK_EVERY } else { ASK_FIRST };
        if self.asked.is_some_and(|asked| asked.elapsed() < every) {
            return None;
        }
        self.asked = Some(Instant::now());
        Some(OfFrames::Ask {
            asked: self.elapsed(),
            time: now.0,
        })
    }

    fn elapsed(&self) -> u64 {
        u64::try_from(self.began.elapsed().as_micros()).unwrap_or(u64::MAX)
    }

    /// It was `time` when the first zone answered what was `asked` then.
    fn hear(&mut self, asked: u64, time: i64, now: FrameTime) {
        let took = self.elapsed().saturating_sub(asked).saturating_mul(1000);
        let took = i64::try_from(took).unwrap_or(i64::MAX);
        let there = time.saturating_add(took / 2);
        let ahead = there.saturating_sub(now.0).saturating_add(self.steered);
        self.answers.push_back((took, ahead));
        if self.answers.len() > ANSWERS {
            self.answers.pop_front();
        }
    }

    /// How far to set the clock ahead at once, if it is wrong.
    fn jump(&mut self) -> Option<i64> {
        let ahead = self.ahead()?;
        if !self.is_set && self.answers.len() < ENOUGH {
            return None;
        }
        let first = !std::mem::replace(&mut self.is_set, true);
        (ahead > FAR || (first && ahead > 0)).then_some(ahead)
    }

    /// By how much a tick of `step` is to be longer, in nanoseconds.
    fn steer(&mut self, step: Duration) -> i64 {
        let most = i64::try_from(step.as_nanos()).unwrap_or(0) / STEER;
        let by = self.ahead().unwrap_or(0).clamp(-most, most);
        if self.is_set {
            self.steered += by;
            by
        } else {
            0
        }
    }
}

impl SaidPose {
    fn of(record: &FrameRecord, run: u64, start: u64) -> Self {
        let ObjectPose { frame, pose, scale } = record.there;
        Self {
            key: record.key.0,
            run,
            start,
            number: record.number,
            above: frame.0,
            position: pose.position.to_array(),
            rotation: pose.rotation.to_array(),
            velocity: pose.velocity.to_array(),
            spin: pose.spin.to_array(),
            at: pose.at.0,
            scale: scale.to_array(),
        }
    }

    fn there(&self) -> ObjectPose {
        ObjectPose {
            frame: FrameKey(self.above),
            pose: FramePose {
                position: self.position.into(),
                rotation: glam::DQuat::from_array(self.rotation),
                velocity: self.velocity.into(),
                spin: self.spin.into(),
                at: FrameTime(self.at),
            },
            scale: self.scale.into(),
        }
    }

    fn order(&self) -> PoseOrder {
        PoseOrder {
            start: self.start,
            number: self.number,
        }
    }
}

/// What is to change in the world.
enum Change {
    /// Another server moved this frame.
    Led(SaidPose),
    /// This one moves it, and had forgotten where it was.
    Mine(SaidPose),
    /// The clock is set to this.
    Time(FrameTime),
}

impl Frames {
    pub fn new(run: u64) -> Self {
        Self {
            run,
            met: BTreeSet::new(),
            unsaid: BTreeSet::new(),
            led: BTreeMap::new(),
            heard: BTreeMap::new(),
            said: Vec::new(),
            changes: Vec::new(),
            loose: Vec::new(),
            clock: Clock::default(),
            is_timed: false,
        }
    }

    /// Whose clock is that of all; `None`: this one's.
    fn first(&self, me: Zone) -> Option<Zone> {
        self.met.first().copied().filter(|first| *first < me)
    }

    /// The frames of the level are others, or there again.
    pub fn level_begins(&mut self) {
        for led in self.led.values_mut() {
            led.began = None;
            led.told.clear();
        }
        self.loose.clear();
    }

    /// The server of `zone` is there, and knows who this one is.
    pub fn met(&mut self, zone: Zone) {
        self.lost(zone);
        let before = self.met.first().copied();
        self.met.insert(zone);
        self.first_was(before);
        self.unsaid.insert(zone);
    }

    pub fn lost(&mut self, zone: Zone) {
        let before = self.met.first().copied();
        self.met.remove(&zone);
        self.first_was(before);
        self.unsaid.remove(&zone);
        for led in self.led.values_mut() {
            led.told.remove(&zone);
        }
        self.said.retain(|(from, _)| *from != zone);
    }

    /// The first of the others was `before`. The next may have another time, and
    /// so may this one when it is back.
    fn first_was(&mut self, before: Option<Zone>) {
        if self.met.first().copied() != before {
            self.clock.answers.clear();
            self.clock.asked = None;
        }
    }

    pub fn hear(&mut self, zone: Zone, said: OfFrames) {
        self.said.push((zone, said));
    }

    /// This server moves these of the frames in `world` from now on, if it did not
    /// already.
    fn lead(&mut self, me: Zone, leads: &BTreeMap<FrameKey, Zone>, world: &World) {
        let now = frame_time(world);
        for record in frame_records(world) {
            if leads.get(&record.key) != Some(&me) {
                continue;
            }
            let led = self.led.entry(record.key).or_insert_with(|| Led {
                start: 1,
                began: Some((record.number, now)),
                told: BTreeMap::new(),
            });
            if led.began.is_some_and(|(number, _)| number != record.number) {
                led.began = None;
            }
        }
    }

    /// How far to set the clock ahead now.
    fn next_jump(&mut self, me: Zone) -> Option<i64> {
        self.first(me).filter(|_| self.is_timed)?;
        self.clock.jump()
    }

    /// Take what was said. `leads` are who moves the frames with these keys.
    fn listen(
        &mut self,
        me: Zone,
        leads: &BTreeMap<FrameKey, Zone>,
        world: &World,
        mut say: impl FnMut(Zone, OfFrames),
    ) -> Vec<Change> {
        let now = frame_time(world);
        let first = self.first(me);
        let mut changes = Vec::new();
        for (from, said) in std::mem::take(&mut self.said) {
            match said {
                OfFrames::Ask { asked, time } if first.is_none() => {
                    let mut now = now;
                    if time.saturating_sub(now.0) > FAR {
                        // This server was away, and the others went on.
                        now = FrameTime(time);
                        changes.push(Change::Time(now));
                    }
                    say(from, OfFrames::Time { asked, time: now.0 });
                }
                OfFrames::Time { asked, time } if Some(from) == first => {
                    self.clock.hear(asked, time, now);
                }
                OfFrames::Pose(said) => match leads.get(&FrameKey(said.key)) {
                    Some(lead) if *lead == me => changes.extend(self.hear_back(said)),
                    Some(lead) if *lead == from => {
                        let had = self.heard.get(&FrameKey(said.key));
                        match had.filter(|had| had.order() >= said.order()) {
                            // It began again, and does not know this yet.
                            Some(had) if had.run != said.run => say(from, OfFrames::Pose(*had)),
                            Some(_) => {}
                            None => {
                                self.heard.insert(FrameKey(said.key), said);
                                changes.push(Change::Led(said));
                            }
                        }
                    }
                    _ => {}
                },
                OfFrames::Ask { .. } | OfFrames::Time { .. } => {}
            }
        }
        changes
    }

    /// The clock was set, which gives every frame another number.
    fn clock_was_set(&mut self, world: &World, before: &[FrameRecord]) {
        let now = frame_records(world);
        let number_of = |all: &[FrameRecord], key: FrameKey| {
            let record = all.iter().find(|record| record.key == key);
            record.map(|record| record.number)
        };
        for (key, led) in &mut self.led {
            if let Some((number, _)) = &mut led.began {
                if number_of(before, *key) == Some(*number) {
                    *number = number_of(&now, *key).unwrap_or(*number);
                }
            }
        }
    }

    /// Somebody knows this of a frame that this server moves.
    fn hear_back(&mut self, said: SaidPose) -> Option<Change> {
        let led = self.led.get_mut(&FrameKey(said.key))?;
        if said.run == self.run || said.start < led.start {
            return None;
        }
        led.start = said.start.saturating_add(1);
        // It was said after the cut this server began from.
        let (_, began) = led.began?;
        if FrameTime(said.at) <= began {
            return None;
        }
        led.began = None;
        Some(Change::Mine(said))
    }

    /// Tell the others what is new.
    fn tell(
        &mut self,
        me: Zone,
        leads: &BTreeMap<FrameKey, Zone>,
        world: &World,
        mut say: impl FnMut(Zone, OfFrames),
    ) {
        for zone in std::mem::take(&mut self.unsaid) {
            let known = self.heard.iter();
            for (_, said) in known.filter(|(key, _)| leads.get(*key) == Some(&zone)) {
                say(zone, OfFrames::Pose(*said));
            }
        }
        let now = frame_time(world);
        let records = frame_records(world);
        for record in records.iter().filter(|it| leads.get(&it.key) == Some(&me)) {
            let Some(led) = self.led.get_mut(&record.key) else {
                continue;
            };
            let order = (led.start, record.number);
            for zone in &self.met {
                if led.told.insert(*zone, order) != Some(order) {
                    let said = SaidPose::of(record, self.run, led.start);
                    say(*zone, OfFrames::Pose(said));
                }
            }
        }
        if let Some(first) = self.first(me).filter(|_| self.is_timed) {
            if let Some(ask) = self.clock.ask(now) {
                say(first, ask);
            }
        }
    }
}

impl TickLoop {
    /// The frames are at once where others said, before anything of this tick runs:
    /// physics sees that its ground went, and takes along what is on it.
    pub(in crate::tick) fn begin_frames(&mut self) {
        let Some(zoned) = &mut self.zoned else {
            return;
        };
        zoned.frames.loose.clear();
        for change in std::mem::take(&mut zoned.frames.changes) {
            self.change_frames(change);
        }
    }

    /// What physics did not take along goes there now.
    pub(in crate::tick) fn take_loose_along(&mut self) {
        let Some(zoned) = self.zoned.as_mut().filter(|it| !it.frames.loose.is_empty()) else {
            return;
        };
        let loose = std::mem::take(&mut zoned.frames.loose);
        let world = &mut self.scene_store.write_traced().world;
        let grounds = Grounds::new(world, &zoned.map);
        let mut left = Vec::new();
        for it in loose {
            let Some(at) = world_transform_of(world, it.object) else {
                continue;
            };
            let frame = grounds.object_of(it.on);
            let at = DVec3::from(at.position);
            if at.distance(world_place(world, frame, &it.place)) < at.distance(it.was) {
                continue;
            }
            left.extend(put_on(world, it.object, frame, &it.place).map(|to| (it.object, to)));
        }
        write_transforms(world, &left);
    }

    /// How long a tick of `step` is to be instead, a little longer or shorter, so
    /// that the game time is the same on all servers. All of the tick goes by that:
    /// for physics, ground would go faster than what is on it if only the frames did.
    pub(in crate::tick) fn steered(&mut self, step: Duration) -> Duration {
        let Some(zoned) = &mut self.zoned else {
            return step;
        };
        let frames = &zoned.frames;
        let is_first = frames.first(zoned.me).is_none();
        if !frames.is_timed || is_first || self.frame_time.is_some() || step.is_zero() {
            return step;
        }
        let by = zoned.frames.clock.steer(step);
        let by_that = Duration::from_nanos(by.unsigned_abs());
        if by < 0 {
            step.saturating_sub(by_that)
        } else {
            step + by_that
        }
    }

    /// Take what others said of the time and the frames of the map, and tell them.
    pub(super) fn advance_frames(&mut self) {
        let Some(zoned) = &mut self.zoned else {
            return;
        };
        profiling::profile_scope!("TickLoop::advance_frames");
        let keys = zoned.map.frames().iter().map(|frame| frame.key());
        let leads: BTreeMap<FrameKey, Zone> = keys.zip(zoned.leads.iter().copied()).collect();
        let mut changes = {
            let store = self.scene_store.read_traced();
            let Zoned {
                frames, wire, me, ..
            } = &mut *zoned;
            let has_frames = store.world.query::<&RigidFrame>().next().is_some();
            frames.is_timed = !leads.is_empty() || has_frames;
            let say = |zone, word| wire.say(zone, Word::Frames(word));
            frames.lead(*me, &leads, &store.world);
            let mut changes = frames.listen(*me, &leads, &store.world, say);
            if let Some(ahead) = frames.next_jump(*me) {
                frames.clock.steered += ahead;
                let now = frame_time(&store.world);
                changes.insert(0, Change::Time(FrameTime(now.0 + ahead)));
            }
            changes
        };
        // The time first: a pose is where it is by that.
        changes.sort_by_key(|change| !matches!(change, Change::Time(_)));
        zoned.frames.changes = changes;
        let store = self.scene_store.read_traced();
        let Zoned {
            frames, wire, me, ..
        } = zoned;
        let say = |zone, word| wire.say(zone, Word::Frames(word));
        frames.tell(*me, &leads, &store.world, say);
    }

    /// `change` how the frames go. What is loose on them is to go along with one
    /// that is somewhere else at once ([`Self::take_loose_along`]).
    fn change_frames(&mut self, change: Change) {
        let Some(zoned) = &mut self.zoned else {
            return;
        };
        let goes_on = match &change {
            Change::Led(said) => {
                let store = self.scene_store.read_traced();
                let there = frame_of(&store.world, FrameKey(said.key));
                let there = there.and_then(|owner| frames::pose_in_frame(&store.world, owner));
                there.is_some_and(|had| {
                    let had = frames::pose_at(&had.pose, frame_time(&store.world));
                    let has = frames::pose_at(&said.there().pose, had.at);
                    had.position.distance(has.position) < NEAR
                })
            }
            Change::Mine(_) | Change::Time(_) => false,
        };
        let is_first = zoned.frames.loose.is_empty();
        if let Some(tracker) = self.saves.tracker().filter(|_| is_first && !goes_on) {
            let store = self.scene_store.read_traced();
            let look = Look::new(zoned, self.net.as_deref(), &store.world, tracker);
            zoned.frames.loose = look.loose_on_frames();
        }
        let world = &mut self.scene_store.write_traced().world;
        let done: Result<(), FrameError> = match change {
            Change::Led(said) => {
                let key = FrameKey(said.key);
                set_led_pose(world, key, &said.there(), said.order()).map(|_| ())
            }
            Change::Mine(said) => match frame_of(world, FrameKey(said.key)) {
                Some(owner) => set_pose_in_frame(world, owner, &said.there()),
                None => Ok(()),
            },
            Change::Time(time) => {
                let before = frame_records(world);
                let map = &zoned.map;
                // The others are where they went, on whichever server.
                frames::set_time_for(world, time, |world, frame| {
                    let key = frames::frame_key_of(world, frame);
                    map.frames().iter().any(|it| Some(it.key()) == key)
                });
                zoned.frames.clock_was_set(world, &before);
                Ok(())
            }
        };
        if let Err(error) = done {
            tracing::warn!("What another server says of a frame is not done: {error}");
        }
    }
}

/// A frame that is as near as this to where it was said to be goes on there without
/// anything on it noticing, in metres.
const NEAR: f64 = 1.0;

#[cfg(test)]
mod tests {
    use super::*;

    /// The first zone rests, or its server is not there: the next one's clock
    /// counts until it is back.
    #[test]
    fn the_first_zone_there_is_has_the_clock() {
        let [a, b, c] = [0, 1, 2].map(Zone);
        let mut frames = Frames::new(1);
        assert_eq!(frames.first(b), None, "it is alone");
        frames.met(c);
        assert_eq!(frames.first(b), None);
        frames.clock.answers.push_back((1, 1));
        frames.met(a);
        assert_eq!(frames.first(b), Some(a));
        assert!(frames.clock.answers.is_empty(), "another's answers");
        frames.clock.answers.push_back((1, 1));
        frames.lost(c);
        assert_eq!(frames.clock.answers.len(), 1, "that says no time");
        frames.lost(a);
        assert!(frames.clock.answers.is_empty());
        assert_eq!((frames.first(a), frames.first(b)), (None, None));
    }
}
