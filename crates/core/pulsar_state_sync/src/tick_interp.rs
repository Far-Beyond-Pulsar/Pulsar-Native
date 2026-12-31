//! Snapshot interpolation keyed by the *server tick*, not by when a datagram
//! was sent or arrived.
//!
//! Samples are `(tick, lanes)`: the tick at which the server set the state
//! (see `StateSender::set_tick`). Network jitter, resends and datagram
//! reordering change when a sample arrives but never where it sits on the
//! timeline. The viewer renders at a fractional *render tick* that runs at
//! the server's pace on the local clock (the tick rate, or less from a server
//! that cannot keep up) and is steered (slewed, never jumped
//! unless far off) to stay `delay_ticks` behind the newest tick heard, so the
//! buffer keeps about `delay_ticks` of samples through jitter and speed
//! differences between the two clocks.
//!
//! Past the newest sample the value is extrapolated along the last two
//! samples for at most `max_extrapolate_ticks`, then held; an entity that
//! stayed silent for `hold_ticks` past its newest sample settles exactly on
//! it and is dropped.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::sync::Arc;

use crate::Schema;

#[derive(Clone, Copy, Debug)]
pub struct TickInterpConfig {
    /// Server ticks per second.
    pub tick_hz: f64,
    /// Ticks of buffer to keep behind the newest tick heard (2 at 60 Hz = 33 ms).
    pub delay_ticks: f64,
    /// Extrapolation allowed past the newest sample, in ticks (0: hold).
    pub max_extrapolate_ticks: f64,
    /// Ticks without news after which an entity settles and is dropped.
    pub hold_ticks: f64,
    /// Strength of the steering toward the target delay (fraction of the error per second).
    pub slew: f64,
    /// An error beyond this many ticks snaps the render tick to the target.
    pub snap_ticks: f64,
}

impl Default for TickInterpConfig {
    fn default() -> Self {
        TickInterpConfig {
            tick_hz: 60.0,
            delay_ticks: 2.0,
            max_extrapolate_ticks: 3.0,
            hold_ticks: 8.0,
            slew: 4.0,
            snap_ticks: 30.0,
        }
    }
}

/// Samples kept per entity.
pub const MAX_TICK_SAMPLES: usize = 32;

/// After this long without a newer tick there is no more to wait for: a server
/// sends nothing while nothing moves.
const QUIET_US: u64 = 500_000;

struct Track {
    samples: VecDeque<(u32, Box<[f64]>)>,
    shown: Option<Box<[f64]>>,
    /// The newest sample says nothing of what comes after it.
    held: bool,
}

pub struct TickInterp<K: Clone + Eq + Hash> {
    schema: Arc<Schema>,
    cfg: TickInterpConfig,
    tracks: HashMap<K, Track>,
    newest_tick: u32,
    render_tick: f64,
    started: bool,
    last_now: u64,
    /// How fast the server goes, as a fraction of the tick rate: 1, or less
    /// when it has too much to do.
    pace: f64,
    /// The newest tick there was at the last look, and since when.
    heard: (u32, u64),
    scratch: Vec<f64>,
    pub dropped_old: u64,
}

impl<K: Clone + Eq + Hash> TickInterp<K> {
    pub fn new(schema: Arc<Schema>, cfg: TickInterpConfig) -> Self {
        TickInterp {
            schema,
            cfg,
            tracks: HashMap::new(),
            newest_tick: 0,
            render_tick: 0.0,
            started: false,
            last_now: 0,
            pace: 1.0,
            heard: (0, 0),
            scratch: Vec::new(),
            dropped_old: 0,
        }
    }

    pub fn active(&self) -> usize {
        self.tracks.len()
    }

    pub fn render_tick(&self) -> f64 {
        self.render_tick
    }

    pub fn newest_tick(&self) -> u32 {
        self.newest_tick
    }

    /// A sample set at server tick `tick`. A sample older than the newest one
    /// held for the entity is kept in order if it fits, else dropped.
    pub fn push(&mut self, key: &K, tick: u32, lanes: &[f64]) {
        self.newest_tick = self.newest_tick.max(tick);
        let tr = self.tracks.entry(key.clone()).or_insert_with(|| Track {
            samples: VecDeque::new(),
            shown: None,
            held: false,
        });
        let pos = tr.samples.partition_point(|(t, _)| *t < tick);
        if tr.samples.get(pos).is_some_and(|(t, _)| *t == tick) {
            tr.samples[pos].1 = lanes.into();
            return;
        }
        if pos == 0 && !tr.samples.is_empty() && tr.samples.len() >= MAX_TICK_SAMPLES {
            self.dropped_old += 1;
            return;
        }
        tr.held &= pos < tr.samples.len();
        tr.samples.insert(pos, (tick, lanes.into()));
        while tr.samples.len() > MAX_TICK_SAMPLES {
            tr.samples.pop_front();
        }
    }

    /// Do not go on past the newest sample of an entity until there is a newer
    /// one: it was put there, and did not get there by its own speed.
    pub fn hold(&mut self, key: &K) {
        if let Some(track) = self.tracks.get_mut(key) {
            track.held = true;
        }
    }

    pub fn forget(&mut self, key: &K) {
        self.tracks.remove(key);
    }

    /// Change the samples kept of an entity, each with its tick, and what is shown
    /// of it, as of the render tick: they are to be seen from somewhere else.
    pub fn edit(&mut self, key: &K, mut change: impl FnMut(f64, &mut [f64])) {
        let Some(track) = self.tracks.get_mut(key) else {
            return;
        };
        for (tick, lanes) in &mut track.samples {
            change(f64::from(*tick), lanes);
        }
        if let Some(shown) = &mut track.shown {
            change(self.render_tick, shown);
        }
    }

    pub fn last_shown(&self, key: &K) -> Option<&[f64]> {
        self.tracks.get(key).and_then(|t| t.shown.as_deref())
    }

    /// Advance the render tick to the local time `now_us`, then
    /// `write(key, lanes, settled)` for each entity whose shown value changed
    /// (and once, exactly, for each that settles). Returns the number written.
    pub fn evaluate(&mut self, now_us: u64, write: impl FnMut(&K, &[f64], bool)) -> usize {
        self.evaluate_by(now_us, |_, _| None, write)
    }

    /// [`evaluate`](Self::evaluate) for ticks that are not all as long: `time_of`
    /// says when a tick was, or a moment between two, by any clock. What moves
    /// goes evenly by that, however many ticks its samples are apart. `None`: by
    /// the ticks.
    pub fn evaluate_by(
        &mut self,
        now_us: u64,
        time_of: impl Fn(&K, f64) -> Option<f64>,
        mut write: impl FnMut(&K, &[f64], bool),
    ) -> usize {
        let target = self.newest_tick as f64 - self.cfg.delay_ticks;
        if !self.started {
            if self.tracks.is_empty() {
                return 0;
            }
            self.started = true;
            self.render_tick = target;
            self.last_now = now_us;
            self.heard = (self.newest_tick, now_us);
        } else {
            let dt = now_us.saturating_sub(self.last_now) as f64 / 1e6;
            self.last_now = now_us;
            let err = target - self.render_tick;
            if err.abs() > self.cfg.snap_ticks {
                self.render_tick = target;
            } else {
                let since = now_us.saturating_sub(self.heard.1);
                if since > QUIET_US {
                    // Nothing moves any more: what is left comes to rest.
                    self.render_tick += dt * self.cfg.tick_hz;
                } else {
                    // Run at the server's pace, nudged toward the target; never backwards.
                    let nudge = (err * self.cfg.slew / self.cfg.tick_hz).clamp(-0.5, 0.5);
                    self.render_tick += dt * self.cfg.tick_hz * (self.pace + nudge).max(0.0);
                    if self.newest_tick != self.heard.0 {
                        // An error that stays is one of the pace. This much of
                        // it a second is the most that does not overshoot.
                        let learn = self.cfg.slew * self.cfg.slew / (4.0 * self.cfg.tick_hz);
                        let learnt = err * learn * since as f64 / 1e6;
                        self.pace = (self.pace + learnt).clamp(0.0, 1.0);
                    }
                }
            }
        }
        if self.newest_tick != self.heard.0 {
            self.heard = (self.newest_tick, now_us);
        }
        let n = self.schema.len();
        let render = self.render_tick;
        let mut written = 0;
        let mut done: Vec<K> = Vec::new();
        self.scratch.resize(n, 0.0);
        let cfg = self.cfg;
        for (key, tr) in self.tracks.iter_mut() {
            while tr.samples.len() >= 3 && tr.samples[1].0 as f64 <= render {
                tr.samples.pop_front();
            }
            let out = &mut self.scratch;
            let first = &tr.samples[0];
            let settled;
            if tr.samples.len() >= 2 {
                let (t0, a) = (first.0 as f64, &first.1);
                let (t1, b) = (tr.samples[1].0 as f64, &tr.samples[1].1);
                if render <= t0 {
                    out.copy_from_slice(a);
                } else {
                    // Past t1 this extrapolates along the last pair, up to the cap.
                    let span = (t1 - t0).max(1e-9);
                    let is_held = tr.held && tr.samples.len() == 2;
                    let further = if is_held {
                        0.0
                    } else {
                        cfg.max_extrapolate_ticks
                    };
                    let to = render.min(t1 + further);
                    let times = || Some([time_of(key, t0)?, time_of(key, t1)?, time_of(key, to)?]);
                    let f = match times() {
                        Some([from, next, at]) if next > from => (at - from) / (next - from),
                        _ => (to - t0) / span,
                    };
                    for l in 0..n {
                        out[l] = blend(&self.schema, l, a[l], b[l], f);
                    }
                }
                settled = render >= t1 + cfg.hold_ticks;
                if settled {
                    out.copy_from_slice(b);
                }
            } else {
                out.copy_from_slice(&first.1);
                settled = render >= first.0 as f64 + cfg.hold_ticks;
            }
            let moved = tr.shown.as_ref().is_none_or(|s| **s != **out);
            if moved {
                tr.shown = Some(out.as_slice().into());
                written += 1;
            }
            if moved || settled {
                write(key, out, settled);
            }
            if settled {
                done.push(key.clone());
            }
        }
        for k in done {
            self.tracks.remove(&k);
        }
        // With nothing in motion the clock has nothing to keep to: the next
        // sample sets it.
        self.started = !self.tracks.is_empty();
        written
    }
}

fn blend(schema: &Schema, lane: usize, a: f64, b: f64, f: f64) -> f64 {
    match schema.lane(lane).wrap {
        Some(w) => {
            let d = (b - a + w / 2.0).rem_euclid(w) - w / 2.0;
            (a + d * f).rem_euclid(w)
        }
        None => a + (b - a) * f,
    }
}
