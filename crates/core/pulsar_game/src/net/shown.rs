//! Where a client shows the objects: their states come in steps, those of far
//! objects in every fourth tick only, and are shown moving evenly a little
//! behind the server.
//!
//! A state is relative to something ([`super::on`]), and so is the way between
//! two. When an object comes to be on something else, the way it came is seen
//! from there.
//!
//! The game time of the server's ticks goes the same way: it is what the rigid
//! frames are shown by.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use pulsar_scene_model::frames::{FrameKey, FrameTime, LEVEL_FRAME};
use pulsar_state_sync::{Schema, TickInterp, TickInterpConfig};

use super::Lanes;

/// How far behind the newest tick objects are shown: states that arrive up to
/// this late change nothing that is seen.
const DELAY_TICKS: u32 = 3;
/// Times of ticks that are kept.
const TIMES: usize = 32;

/// What is known of an object: the tick, what it was relative to, and where it
/// was from there.
pub(super) type State = (u32, FrameKey, Lanes);

/// Where the lanes that are relative to the first are at that time from the
/// second; `None`: nobody knows.
pub(super) type SeenFrom<'a> =
    &'a dyn Fn(FrameKey, FrameKey, Option<FrameTime>, &Lanes) -> Option<Lanes>;

pub(super) struct Shown {
    /// By number; `None` is the time, in nanoseconds.
    moving: TickInterp<Option<u32>>,
    /// The newest state of each object.
    newest: HashMap<u32, State>,
    /// Where those that are relative to the level were shown before.
    before: HashMap<u32, Lanes>,
    /// The game time of ticks, the newest last.
    times: VecDeque<(u32, FrameTime)>,
    tick_ns: f64,
}

impl Shown {
    /// `tick_hz` is how often the server sends.
    pub fn new(schema: Arc<Schema>, tick_hz: f64) -> Self {
        let config = TickInterpConfig {
            tick_hz,
            delay_ticks: f64::from(DELAY_TICKS),
            max_extrapolate_ticks: 2.0,
            ..TickInterpConfig::default()
        };
        Self {
            moving: TickInterp::new(schema, config),
            newest: HashMap::new(),
            before: HashMap::new(),
            times: VecDeque::new(),
            tick_ns: 1e9 / tick_hz,
        }
    }

    /// The newest state known of object `net`.
    pub fn hear(&mut self, net: u32, state: &State, seen_from: SeenFrom<'_>) {
        let (tick, frame, lanes) = *state;
        let Some((heard, on, old)) = self.newest.get(&net).copied() else {
            // New: there is nothing to come from.
            self.newest.insert(net, *state);
            return;
        };
        if heard >= tick {
            return;
        }
        self.newest.insert(net, *state);
        let key = Some(net);
        // What rests goes along with what it is on: it is let go from what is
        // shown now, and not from where that was when it came to rest.
        let is_at_rest = self.moving.last_shown(&key).is_none();
        let since = match is_at_rest {
            true => heard.max(tick.saturating_sub(DELAY_TICKS)),
            false => heard,
        };
        let mut old = old;
        if on != frame {
            self.before.remove(&net);
            let Some(seen) = seen_from(on, frame, self.time_of(since), &old) else {
                self.moving.forget(&key);
                return;
            };
            old = seen;
            let times = std::mem::take(&mut self.times);
            let mut is_known = true;
            self.moving.edit(&key, |tick, lanes| {
                let was = Lanes::try_from(&*lanes).ok();
                let time = time_in(&times, self.tick_ns, tick);
                match was.and_then(|was| seen_from(on, frame, time, &was)) {
                    Some(seen) => lanes.copy_from_slice(&seen),
                    None => is_known = false,
                }
            });
            self.times = times;
            if !is_known {
                self.moving.forget(&key);
            }
        }
        if self.moving.last_shown(&key).is_none() {
            if on == frame && old == lanes {
                return;
            }
            // It was at rest, or nobody knows how it went.
            let since = heard.max(tick.saturating_sub(DELAY_TICKS));
            self.moving.push(&key, since, &old);
        }
        self.moving.push(&key, tick, &lanes);
        if on != frame {
            // It came with what it was on. That does not say how it goes on.
            self.moving.hold(&key);
        }
    }

    /// It was `time` in `tick`.
    pub fn hear_time(&mut self, tick: u32, time: FrameTime) {
        if self.times.back().is_some_and(|(last, _)| *last >= tick) {
            return;
        }
        if self.moving.last_shown(&None).is_none() {
            // It went on before that too.
            let since = tick.saturating_sub(DELAY_TICKS);
            let before = f64::from(tick - since) * self.tick_ns;
            self.moving
                .push(&None, since, &at_time(time.0 as f64 - before));
        }
        self.moving.push(&None, tick, &at_time(time.0 as f64));
        self.times.push_back((tick, time));
        if self.times.len() > TIMES {
            self.times.pop_front();
        }
    }

    /// What time it was in `tick`, as far as that is known.
    pub fn time_of(&self, tick: u32) -> Option<FrameTime> {
        time_in(&self.times, self.tick_ns, f64::from(tick))
    }

    pub fn advance(&mut self, now_us: u64) {
        self.before.clear();
        if self.time().is_some() {
            let level = self.newest.iter();
            let level = level.filter(|(_, (_, frame, _))| *frame == LEVEL_FRAME);
            let shown = level.filter_map(|(net, _)| Some((*net, self.shown(*net)?)));
            self.before = shown.collect();
        }
        let (times, tick_ns) = (&self.times, self.tick_ns);
        let time_of = |key: &Option<u32>, tick: f64| {
            // The time itself goes by the ticks.
            key.and_then(|_| Some(time_in(times, tick_ns, tick)?.0 as f64))
        };
        self.moving.evaluate_by(now_us, time_of, |_, _, _| {});
    }

    /// The server's tick that is shown now, between two of them. While nothing
    /// moves it stands still.
    pub fn tick(&self) -> f64 {
        self.moving.render_tick()
    }

    /// The game time that is shown now; `None`: no frame goes, and the time is
    /// nobody's concern.
    pub fn time(&self) -> Option<FrameTime> {
        let lanes = self.moving.last_shown(&None)?;
        Some(FrameTime(lanes[0].round() as i64))
    }

    fn shown(&self, net: u32) -> Option<Lanes> {
        Lanes::try_from(self.moving.last_shown(&Some(net))?).ok()
    }

    /// Where to show object `net`, and what that is relative to.
    pub fn place(&self, net: u32) -> Option<(FrameKey, Lanes)> {
        let (_, frame, newest) = self.newest.get(&net)?;
        Some((*frame, self.shown(net).unwrap_or(*newest)))
    }

    /// The same as it was with the time before this one: the frames are only
    /// there until the next tick begins.
    pub fn place_before(&self, net: u32) -> Option<(FrameKey, Lanes)> {
        let before = self.before.get(&net);
        let before = before.map(|lanes| (LEVEL_FRAME, *lanes));
        before.or_else(|| self.place(net))
    }

    pub fn forget(&mut self, net: u32) {
        self.moving.forget(&Some(net));
        self.newest.remove(&net);
        self.before.remove(&net);
    }
}

fn at_time(ns: f64) -> Lanes {
    let mut lanes = [0.0; 9];
    lanes[0] = ns;
    lanes
}

/// What time it was in `tick`, which may be between two: as the ticks around it
/// were.
fn time_in(times: &VecDeque<(u32, FrameTime)>, tick_ns: f64, tick: f64) -> Option<FrameTime> {
    let after = times.partition_point(|(known, _)| f64::from(*known) <= tick);
    // Before the first and after the last it went as beside it.
    let after = after.clamp(1, times.len().max(2) - 1);
    let (from, then) = *times.get(after - 1)?;
    let length = times.get(after).map_or(tick_ns, |(to, time)| {
        (time.0 - then.0) as f64 / f64::from(to - from)
    });
    let since = (tick - f64::from(from)) * length;
    Some(FrameTime(then.0 + since.round() as i64))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f64) -> Lanes {
        [x, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0]
    }

    fn nobody(_: FrameKey, _: FrameKey, _: Option<FrameTime>, _: &Lanes) -> Option<Lanes> {
        None
    }

    /// The shortest and the longest step of an object 20 cm a tick fast, in
    /// frames at 120 Hz of a server that sends 30 times a second. It is far:
    /// its state comes every fourth tick, but not in the ticks `lost` names.
    fn steps(lost: impl Fn(u32) -> bool) -> (f64, f64) {
        let mut shown = Shown::new(super::super::schema(0.002), 30.0);
        let truth = |tick: u32| at(f64::from(tick.clamp(60, 240) - 60) * 0.2);
        let (mut last, mut shortest, mut longest) = (0.0, f64::MAX, f64::MIN);
        for frame in 0..1400u32 {
            let tick = frame / 4;
            if frame % 16 == 0 && !lost(tick) {
                shown.hear(7, &(tick, LEVEL_FRAME, truth(tick)), &nobody);
            }
            shown.advance(u64::from(frame) * 1_000_000 / 120);
            let x = shown.place(7).expect("it was heard of").1[0];
            shortest = shortest.min(x - last);
            longest = longest.max(x - last);
            last = x;
        }
        assert_eq!(last, truth(240)[0], "it ends exactly where it stands");
        (shortest, longest)
    }

    #[test]
    fn a_far_object_starts_moves_and_stops_evenly() {
        // Evenly is 5 cm a frame.
        let (shortest, longest) = steps(|_| false);
        assert!(shortest > -1e-9 && longest < 0.1, "{shortest} {longest}");
    }

    #[test]
    fn a_lost_state_is_bridged() {
        // Without a state for eight ticks it would jump 1.6 m.
        let (shortest, longest) = steps(|tick| tick % 20 == 8);
        assert!(shortest > -0.1 && longest < 0.4, "{shortest} {longest}");
    }

    /// The shortest and the longest step of an object 20 cm a tick fast, in
    /// frames at 60 Hz, once it moves. The server should send 60 times a
    /// second, but its machine has too much to do and it sends `speed` of that.
    fn steps_of_a_slow_server(speed: f64) -> (f64, f64) {
        let mut shown = Shown::new(super::super::schema(0.002), 60.0);
        let (mut last, mut shortest, mut longest) = (0.0, f64::MAX, f64::MIN);
        for frame in 0..1200u32 {
            let tick = (f64::from(frame) * speed) as u32;
            let there = at(f64::from(tick) * 0.2);
            shown.hear(7, &(tick, LEVEL_FRAME, there), &nobody);
            shown.advance(u64::from(frame) * 1_000_000 / 60);
            let x = shown.place(7).expect("it was heard of").1[0];
            if frame > 300 {
                shortest = shortest.min(x - last);
                longest = longest.max(x - last);
            }
            last = x;
        }
        // It stands, and the server has nothing more to say.
        let (_, frame, lanes) = shown.newest[&7];
        for later in 1200..1290u32 {
            shown.advance(u64::from(later) * 1_000_000 / 60);
        }
        assert_eq!(shown.moving.active(), 0, "it rests within 1.5 s");
        assert_eq!(shown.place(7), Some((frame, lanes)), "where it stands");
        (shortest, longest)
    }

    #[test]
    fn what_a_slow_server_moves_is_shown_moving_evenly() {
        for speed in [1.0, 0.8, 0.6, 0.4, 0.2] {
            let (shortest, longest) = steps_of_a_slow_server(speed);
            let even = 0.2 * speed;
            assert!(
                shortest > even * 0.6 && longest < even * 1.4,
                "{speed} of its speed: {even} m a frame, shown {shortest} to {longest}"
            );
        }
    }

    #[test]
    fn a_new_object_is_shown_at_once_and_a_forgotten_one_is_not() {
        let mut shown = Shown::new(super::super::schema(0.002), 30.0);
        shown.hear(1, &(10, LEVEL_FRAME, at(5.0)), &nobody);
        assert_eq!(shown.place(1), Some((LEVEL_FRAME, at(5.0))));
        shown.forget(1);
        assert_eq!(shown.place(1), None);
    }

    #[test]
    fn what_is_put_on_something_else_goes_there_and_no_further() {
        let mut shown = Shown::new(super::super::schema(0.002), 30.0);
        let (lorry, rock) = (FrameKey(5), FrameKey(9));
        // The lorry is shown 6 m from the rock, and is 5 m from it on the server.
        let seen_from = |_: FrameKey, _: FrameKey, _: Option<FrameTime>, lanes: &Lanes| {
            Some(super::tests::at(lanes[0] - 6.0))
        };
        let mut last = -6.0;
        for frame in 0..200u32 {
            let tick = frame / 4;
            match tick {
                0..10 => shown.hear(1, &(0, lorry, at(0.0)), &seen_from),
                _ => shown.hear(1, &(10, rock, at(-5.0)), &seen_from),
            }
            // Something else goes all the time.
            shown.hear(2, &(tick, LEVEL_FRAME, at(f64::from(tick))), &nobody);
            shown.advance(u64::from(frame) * 1_000_000 / 120);
            let (on, lanes) = shown.place(1).expect("it was heard of");
            if on == rock {
                assert!(
                    lanes[0] >= last && lanes[0] <= -5.0,
                    "{} in {frame}",
                    lanes[0]
                );
                last = lanes[0];
            }
        }
        assert_eq!(last, -5.0);
    }

    #[test]
    fn who_steps_onto_something_that_goes_is_shown_walking_on() {
        // The ground goes 1000 m a tick, and who walks 0.2 m on it. It was seen
        // from the level until tick 50, and from the ground from then on.
        let ground = FrameKey(7);
        let goes = |tick: f64| 1000.0 * tick;
        let hz = 30.0;
        let time = |tick: f64| FrameTime((tick * 1e9 / hz) as i64);
        let seen_from = |from: FrameKey, to: FrameKey, at: Option<FrameTime>, lanes: &Lanes| {
            assert_eq!((from, to), (LEVEL_FRAME, ground));
            let tick = at.expect("it is known").0 as f64 * hz / 1e9;
            Some(super::tests::at(lanes[0] - goes(tick)))
        };
        let mut shown = Shown::new(super::super::schema(0.002), hz);
        let mut last: Option<f64> = None;
        for frame in 0..400u32 {
            let tick = frame / 4;
            if frame % 4 == 0 {
                let walked = 0.2 * f64::from(tick);
                shown.hear_time(tick, time(f64::from(tick)));
                let state = match tick {
                    0..50 => (tick, LEVEL_FRAME, at(goes(f64::from(tick)) + walked)),
                    _ => (tick, ground, at(walked)),
                };
                shown.hear(1, &state, &seen_from);
            }
            shown.advance(u64::from(frame) * 1_000_000 / 120);
            let (on, lanes) = shown.place(1).expect("it was heard of");
            let now = shown.time().expect("it goes").0 as f64 * hz / 1e9;
            let walked = if on == ground {
                lanes[0]
            } else {
                lanes[0] - goes(now)
            };
            if let Some(last) = last.filter(|_| frame > 40) {
                let step = walked - last;
                assert!((step - 0.05).abs() < 0.03, "{step} in {frame}");
            }
            last = Some(walked);
        }
    }
}
