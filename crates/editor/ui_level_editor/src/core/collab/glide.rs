//! Easing other people's moves in.
//!
//! A drag in another editor arrives as a stream of transform edits, a few
//! tens of milliseconds apart and never evenly. Writing each into the world
//! as it lands makes the object step; this module shows it moving instead.
//!
//! The document and the world are kept apart for an object that is moving:
//!
//! * the **document** (what the protocol reads, digests and snapshots) always
//!   holds the newest value the authority sent: [`GlideScene::read`] answers
//!   it, so a digest, an undo and a later op see exactly what the authority
//!   sees;
//! * the **world** (what the renderer draws) holds a value a short, fixed time
//!   behind it, [`DELAY_MS`], interpolated between the samples that arrived.
//!   [`GlideState::step`] writes it once a tick and ends on the exact value.
//!
//! Only objects that changed by a transform-only remote op are tracked. A local
//! edit of the object wins: the world no longer holds what was last shown, so
//! the glide is dropped and never fights it. Nothing here touches the renderer.
//!
//! Cost per tick: one world read and, when the pose changed, one
//! `set_transform` for each moving object. No object that is not moving is
//! read, and nothing is captured whole.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;

use engine_backend::scene::{SceneWorldExt as _, Transform};
use engine_collaboration::{ApplyScope, SceneBackend};
use parking_lot::Mutex;
use pulsar_scenedb::World;
use serde_json::Value;

use crate::scene_edit::collab::LiveScene;
use crate::scene_edit::objects;

/// How far behind the newest sample the world is drawn. Two sample intervals
/// of a 60 Hz stream plus a little for network jitter: a late packet
/// is absorbed instead of stalling the object.
pub const DELAY_MS: u64 = 66;
/// Where the start of a first movement is placed before its first sample.
const FIRST_GAP_MS: u64 = 16;
/// Samples kept per object.
const MAX_SAMPLES: usize = 24;
/// Objects eased at once; the rest are written exactly.
const MAX_ENTRIES: usize = 2048;

/// One object being eased.
struct Entry {
    /// The newest value the authority sent, as the node's `transform` JSON.
    auth: Value,
    auth_t: Transform,
    /// What the world was last given: if it differs, someone else wrote it.
    shown: Transform,
    samples: VecDeque<(u64, Transform)>,
    /// The samples of the arrival tick in progress start here, after one stamped `group_base`.
    group_from: usize,
    group_base: u64,
    group_tick: u64,
}

impl Entry {
    fn new(from: Transform, now: u64) -> Self {
        let start = now.saturating_sub(FIRST_GAP_MS);
        Entry {
            auth: Value::Null,
            auth_t: from,
            shown: from,
            samples: VecDeque::from([(start, from)]),
            group_from: 1,
            group_base: start,
            group_tick: u64::MAX,
        }
    }

    /// Record a sample that arrived at `tick`. Several that arrive in one tick (a
    /// stalled link delivering a burst) are spread over the time since the
    /// previous sample, which is when they were sent, not when they landed.
    fn push(&mut self, tick: u64, t: Transform) {
        if self.group_tick == tick && self.samples.len() > self.group_from {
            self.samples.push_back((tick, t));
            let n = (self.samples.len() - self.group_from) as u64;
            let base = self.group_base;
            let span = tick.saturating_sub(base);
            for (j, s) in self.samples.iter_mut().skip(self.group_from).enumerate() {
                s.0 = base + span * (j as u64 + 1) / n;
            }
        } else {
            self.group_base = self.samples.back().map_or(tick.saturating_sub(FIRST_GAP_MS), |s| s.0.min(tick));
            self.group_from = self.samples.len();
            self.group_tick = tick;
            self.samples.push_back((tick, t));
        }
        while self.samples.len() > MAX_SAMPLES {
            self.samples.pop_front();
            self.group_from = self.group_from.saturating_sub(1);
        }
    }
}

/// What remote ops did since the last [`GlideState::take_remote`].
#[derive(Default)]
pub struct Remote {
    /// Something other than a transform changed (or an object appeared).
    pub structural: bool,
    /// Objects a transform-only remote op moved, with the transform JSON the authority holds.
    pub moved: BTreeMap<String, Value>,
}

/// The shared state of the easing: the backend feeds it, the session steps it.
#[derive(Default)]
pub struct GlideState {
    pub enabled: bool,
    /// The session's clock as of this tick: arrival time of what is applied now.
    pub now: u64,
    scope: Option<ApplyScope>,
    entries: HashMap<String, Entry>,
    structural: bool,
    moved: BTreeMap<String, Value>,
}

impl GlideState {
    pub fn is_gliding(&self, id: &str) -> bool {
        self.entries.contains_key(id)
    }

    pub fn active(&self) -> usize {
        self.entries.len()
    }

    /// The authoritative transform JSON of every object being eased.
    pub fn authoritative(&self) -> impl Iterator<Item = (&String, &Value)> {
        self.entries.iter().map(|(id, e)| (id, &e.auth))
    }

    pub fn take_remote(&mut self) -> Remote {
        Remote { structural: std::mem::take(&mut self.structural), moved: std::mem::take(&mut self.moved) }
    }

    /// Write this tick's pose of every eased object into `world`; returns how many
    /// were written. An object reaching its newest sample is written exactly and
    /// let go.
    pub fn step(&mut self, now: u64, world: &mut World) -> usize {
        if self.entries.is_empty() {
            return 0;
        }
        let render = now.saturating_sub(DELAY_MS);
        let mut written = 0;
        let mut finished: Vec<String> = Vec::new();
        for (id, e) in self.entries.iter_mut() {
            let Some(cur) = world_transform(world, id) else {
                finished.push(id.clone());
                continue;
            };
            if cur != e.shown {
                // Someone else (the local user's own drag or edit) moved it: theirs wins.
                finished.push(id.clone());
                continue;
            }
            while e.samples.len() >= 2 && e.samples[1].0 <= render {
                e.samples.pop_front();
                e.group_from = e.group_from.saturating_sub(1);
            }
            let (pose, done) = if e.samples.len() < 2 {
                (e.auth_t, true)
            } else {
                let (t0, a) = e.samples[0];
                let (t1, b) = e.samples[1];
                if render <= t0 {
                    (a, false)
                } else {
                    (lerp(&a, &b, (render - t0) as f64 / (t1 - t0).max(1) as f64), false)
                }
            };
            if pose != e.shown {
                objects::set_transform(world, id, Some(pose.position), Some(pose.rotation), Some(pose.scale));
                e.shown = pose;
                written += 1;
            }
            if done {
                finished.push(id.clone());
            }
        }
        for id in finished {
            self.entries.remove(&id);
        }
        written
    }
}

fn world_transform(world: &World, id: &str) -> Option<Transform> {
    let entity = world.entity_for(id)?;
    world.get::<Transform>(entity).copied()
}

/// Position and scale blend; each Euler angle takes the short way round. The
/// samples are one network tick apart, so their angles are close and this is the
/// same path a quaternion slerp takes, without its branch flips at the poles.
fn lerp(a: &Transform, b: &Transform, f: f64) -> Transform {
    let f = f.clamp(0.0, 1.0);
    let mut out = *a;
    for i in 0..3 {
        out.position[i] = a.position[i] + (b.position[i] - a.position[i]) * f;
        out.scale[i] = a.scale[i] + (b.scale[i] - a.scale[i]) * f as f32;
        let d = ((b.rotation[i] - a.rotation[i] + 180.0).rem_euclid(360.0)) - 180.0;
        out.rotation[i] = a.rotation[i] + d * f as f32;
    }
    out
}

fn parse(v: &Value) -> Option<Transform> {
    let t: crate::scene_edit::Transform = serde_json::from_value(v.clone()).ok()?;
    Some((&t).into())
}

fn to_json(t: &Transform) -> Value {
    serde_json::to_value(crate::scene_edit::Transform::from(*t)).unwrap_or(Value::Null)
}

/// The live scene as the document sees it, with remote moves eased into the world.
pub struct GlideScene {
    inner: LiveScene,
    state: Arc<Mutex<GlideState>>,
}

impl GlideScene {
    pub fn new(inner: LiveScene, state: Arc<Mutex<GlideState>>) -> Self {
        GlideScene { inner, state }
    }
}

impl SceneBackend for GlideScene {
    fn ids(&self) -> Vec<String> {
        self.inner.ids()
    }

    fn read(&self, id: &str) -> Option<Value> {
        let mut node = self.inner.read(id)?;
        let st = self.state.lock();
        if let Some(e) = st.entries.get(id) {
            if let Some(map) = node.as_object_mut() {
                map.insert("transform".into(), e.auth.clone());
            }
        }
        Some(node)
    }

    fn children(&self, id: &str) -> Vec<String> {
        self.inner.children(id)
    }

    fn write(&mut self, id: &str, node: &Value) -> Result<(), String> {
        let mut st = self.state.lock();
        if !st.enabled {
            drop(st);
            return self.inner.write(id, node);
        }
        // Our own rollbacks and replays, a snapshot: the world takes the value as it is.
        let Some(scope) = st.scope.filter(|s| s.remote) else {
            st.entries.remove(id);
            drop(st);
            return self.inner.write(id, node);
        };
        let exact = |st: &mut GlideState, structural: bool| {
            st.entries.remove(id);
            if structural {
                st.structural = true;
            }
        };
        let new_t = node.get("transform").and_then(parse);
        let cur = self.inner.with_world(|w| world_transform(w, id));
        let (Some(new_t), Some(cur), true) = (new_t, cur, scope.transform_only) else {
            // A new object, or an op that is more than a move.
            exact(&mut st, true);
            drop(st);
            return self.inner.write(id, node);
        };
        if st.entries.get(id).is_some_and(|e| e.shown != cur) {
            // The local user is moving it: theirs wins.
            st.entries.remove(id);
        }
        let had = st.entries.contains_key(id);
        let before = st.entries.get(id).map_or(cur, |e| e.auth_t);
        st.moved.insert(id.to_string(), node["transform"].clone());
        if (!had && new_t == before) || (!had && st.entries.len() >= MAX_ENTRIES) {
            drop(st);
            return self.inner.write(id, node);
        }
        let now = st.now;
        let entry = st.entries.entry(id.to_string()).or_insert_with(|| Entry::new(cur, now));
        entry.auth = node["transform"].clone();
        entry.auth_t = new_t;
        entry.push(now, new_t);
        // The world keeps showing the pose it had; `step` moves it.
        let mut shown = node.clone();
        shown["transform"] = to_json(&entry.shown);
        drop(st);
        self.inner.write(id, &shown)
    }

    fn remove(&mut self, id: &str) -> bool {
        self.state.lock().entries.remove(id);
        self.inner.remove(id)
    }

    fn clear(&mut self) {
        self.state.lock().entries.clear();
        self.inner.clear();
    }

    fn len(&self) -> usize {
        self.inner.len()
    }

    fn applying(&mut self, scope: Option<ApplyScope>) {
        self.state.lock().scope = scope;
    }
}
