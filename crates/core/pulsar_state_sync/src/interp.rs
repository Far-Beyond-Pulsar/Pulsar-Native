//! Snapshot interpolation: show remote state a little in the past, between
//! two received samples, so network jitter never shows as stepping.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use crate::wire::StateKey;
use crate::Schema;

#[derive(Clone, Copy, Debug)]
pub struct InterpConfig {
    /// How far behind the newest sample the state is shown: about two sample
    /// intervals of the stream plus a little jitter.
    pub delay_us: u64,
    /// After the newest sample, how long to wait for another before settling
    /// exactly on it and letting the entity go.
    pub hold_us: u64,
}

impl Default for InterpConfig {
    fn default() -> Self {
        InterpConfig {
            delay_us: 35_000,
            hold_us: 120_000,
        }
    }
}

const MAX_SAMPLES: usize = 16;

struct Track {
    samples: VecDeque<(u64, Box<[f64]>)>,
    shown: Option<Box<[f64]>>,
}

pub struct Interp<K: StateKey> {
    schema: Arc<Schema>,
    cfg: InterpConfig,
    tracks: HashMap<K, Track>,
    scratch: Vec<f64>,
}

impl<K: StateKey> Interp<K> {
    pub fn new(schema: Arc<Schema>, cfg: InterpConfig) -> Self {
        Interp {
            schema,
            cfg,
            tracks: HashMap::new(),
            scratch: Vec::new(),
        }
    }

    pub fn active(&self) -> usize {
        self.tracks.len()
    }

    pub fn is_active(&self, key: &K) -> bool {
        self.tracks.contains_key(key)
    }

    /// Add a sample taken at `t_us` (the receiver's local timeline).
    pub fn push(&mut self, key: &K, t_us: u64, lanes: &[f64]) {
        let tr = self.tracks.entry(key.clone()).or_insert_with(|| Track {
            samples: VecDeque::new(),
            shown: None,
        });
        if let Some((t, _)) = tr.samples.back() {
            if *t > t_us {
                return; // out of order
            }
            if *t == t_us {
                tr.samples.pop_back();
            }
        }
        tr.samples.push_back((t_us, lanes.into()));
        while tr.samples.len() > MAX_SAMPLES {
            tr.samples.pop_front();
        }
    }

    /// Drop an entity (its committed state arrived, or it was removed).
    pub fn forget(&mut self, key: &K) {
        self.tracks.remove(key);
    }

    /// The value `key` was last given, if it is being interpolated.
    pub fn last_shown(&self, key: &K) -> Option<&[f64]> {
        self.tracks.get(key).and_then(|t| t.shown.as_deref())
    }

    /// Advance to `now_us`: `write(key, lanes, settled)` for each entity whose
    /// shown value changed. An entity that reached its newest sample and heard
    /// nothing for `hold_us` is written once more, exactly, with `settled`
    /// true, and dropped. Returns the number written.
    pub fn evaluate(&mut self, now_us: u64, mut write: impl FnMut(&K, &[f64], bool)) -> usize {
        let render = now_us.saturating_sub(self.cfg.delay_us);
        let n = self.schema.len();
        let mut written = 0;
        let mut done: Vec<K> = Vec::new();
        self.scratch.resize(n, 0.0);
        for (key, tr) in self.tracks.iter_mut() {
            while tr.samples.len() >= 2 && tr.samples[1].0 <= render {
                tr.samples.pop_front();
            }
            let out = &mut self.scratch;
            let first = &tr.samples[0];
            let settled;
            if tr.samples.len() >= 2 {
                let (t0, a) = (first.0, &first.1);
                let (t1, b) = (tr.samples[1].0, &tr.samples[1].1);
                if render <= t0 {
                    out.copy_from_slice(a);
                } else {
                    let f = (render - t0) as f64 / (t1 - t0).max(1) as f64;
                    for l in 0..n {
                        out[l] = lerp(&self.schema, l, a[l], b[l], f);
                    }
                }
                settled = false;
            } else {
                // One sample left: it is the newest.
                let (t, a) = (first.0, &first.1);
                out.copy_from_slice(a);
                settled = render >= t + self.cfg.hold_us;
            }
            let moved = tr.shown.as_ref().is_none_or(|s| **s != **out);
            if moved || settled {
                if moved {
                    tr.shown = Some(out.as_slice().into());
                    written += 1;
                }
                write(key, out, settled);
            }
            if settled {
                done.push(key.clone());
            }
        }
        for k in done {
            self.tracks.remove(&k);
        }
        written
    }
}

fn lerp(schema: &Schema, lane: usize, a: f64, b: f64, f: f64) -> f64 {
    let f = f.clamp(0.0, 1.0);
    match schema.lane(lane).wrap {
        Some(w) => {
            let d = (b - a + w / 2.0).rem_euclid(w) - w / 2.0;
            a + d * f
        }
        None => a + (b - a) * f,
    }
}
