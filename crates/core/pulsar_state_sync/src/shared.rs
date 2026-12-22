//! Thread-safe, parallel-friendly seams between this crate and a shared
//! world (SceneDB's `SharedWorld`), with no dependency on one.
//!
//! The crate never touches a world. Four traits and a few helpers say what it
//! needs, so a host adapts SceneDB (or anything else) behind them:
//!
//! * [`ChangeSource`]: *capture*. "What changed since the last snapshot":
//!   a SceneDB adapter holds a coalesced change cursor
//!   (`open_change_cursor_coalesced`), so any number of writes to an entity
//!   between two captures are one record, and reads each changed entity
//!   through `SharedView::read` (never torn, no world lock held across the
//!   capture). The result is one [`SnapshotBuf`] shared by every peer.
//! * [`StateStore`]: *apply*. Remote state is written with `&self` through
//!   shared writes (`SharedWorld::write_many`: one gate entry per 64 writes),
//!   so several receiving threads apply into one world at once, and the
//!   renderer's exclusive access waits at most for 64 writes.
//! * [`SpatialSource`]: *interest*. Positions are visited in parallel
//!   (`World::par_for_each`) and every peer's relevance is decided inside the
//!   visit ([`par_update_interest`]); this is the one phase that takes the
//!   world exclusively, for the length of one pass.
//! * [`par_for_each_mut`]: *peers and reconciliation*. Sessions and
//!   predictors are independent `&mut` values: they fan out over threads
//!   with no lock at all.
//!
//! Everything here is bounded: a [`SnapshotBuf`] is cleared and reused.

use std::sync::Mutex;

use crate::interest::{Candidate, Change, PeerId, Pos};
use crate::session::Session;
use crate::wire::StateKey;

/// A flat batch of entity states: keys, ticks and `lane_count` lanes each.
/// Reused between captures (no allocation once warm).
#[derive(Clone, Debug)]
pub struct SnapshotBuf<K> {
    lane_count: usize,
    keys: Vec<K>,
    ticks: Vec<u32>,
    lanes: Vec<f64>,
}

impl<K> SnapshotBuf<K> {
    pub fn new(lane_count: usize) -> Self {
        SnapshotBuf {
            lane_count,
            keys: Vec::new(),
            ticks: Vec::new(),
            lanes: Vec::new(),
        }
    }
    pub fn lane_count(&self) -> usize {
        self.lane_count
    }
    pub fn len(&self) -> usize {
        self.keys.len()
    }
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }
    pub fn clear(&mut self) {
        self.keys.clear();
        self.ticks.clear();
        self.lanes.clear();
    }
    pub fn push(&mut self, key: K, tick: u32, lanes: &[f64]) {
        debug_assert_eq!(lanes.len(), self.lane_count);
        self.keys.push(key);
        self.ticks.push(tick);
        self.lanes.extend_from_slice(lanes);
    }
    pub fn iter(&self) -> impl Iterator<Item = (&K, u32, &[f64])> {
        let n = self.lane_count;
        self.keys
            .iter()
            .zip(&self.ticks)
            .enumerate()
            .map(move |(i, (k, t))| (k, *t, &self.lanes[i * n..(i + 1) * n]))
    }
    /// The batch as slices (for a store that writes in chunks).
    pub fn parts(&self) -> (&[K], &[u32], &[f64]) {
        (&self.keys, &self.ticks, &self.lanes)
    }
}

/// What a capture saw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Poll {
    /// The buffer holds every change since the previous poll.
    Complete,
    /// The source lost its place (a journal overflowed) and wrote a full
    /// snapshot instead: peers must be given every entity again.
    Full,
}

/// Where the server's state is read from.
pub trait ChangeSource<K: StateKey> {
    /// Append the entities changed since the previous call, with their
    /// current lanes and `tick`.
    fn poll(&mut self, tick: u32, out: &mut SnapshotBuf<K>) -> Poll;
}

/// Where received state is written. `&self`: callable from many threads.
pub trait StateStore<K: StateKey>: Sync {
    /// Write the batch; returns how many entries were skipped (entity gone).
    fn apply(&self, batch: &SnapshotBuf<K>) -> usize;
}

/// Where entity positions are read from.
pub trait SpatialSource<K: StateKey> {
    /// Call `f(key, position, priority, owner)` once per entity, from up to
    /// `threads` threads (0: the implementation's choice).
    fn par_scan(&mut self, threads: usize, f: &(dyn Fn(&K, Pos, f32, Option<PeerId>) + Sync));
}

/// Run `f` on every item, from up to `threads` threads (1: this thread).
/// Items are independent `&mut` values, so there is no lock.
pub fn par_for_each_mut<T: Send>(items: &mut [T], threads: usize, f: impl Fn(&mut T) + Sync) {
    let threads = threads.clamp(1, items.len().max(1));
    if threads == 1 {
        items.iter_mut().for_each(f);
        return;
    }
    let per = items.len().div_ceil(threads);
    std::thread::scope(|s| {
        for chunk in items.chunks_mut(per) {
            let f = &f;
            s.spawn(move || chunk.iter_mut().for_each(f));
        }
    });
}

const SHARDS: usize = 16;

/// Re-evaluate every session's interest from a parallel scan of `src`.
///
/// Each visited entity is judged against every peer inside the visit (the
/// judgement reads each peer's previous state only), the relevant ones go to
/// a shard chosen by key hash, and then the peers commit in parallel. Returns
/// each session's entered/left changes, in session order.
pub fn par_update_interest<K: StateKey>(
    src: &mut dyn SpatialSource<K>,
    sessions: &mut [Session<K>],
    threads: usize,
) -> Vec<Vec<Change<K>>> {
    let np = sessions.len();
    let shards: Vec<Vec<Mutex<Vec<(K, Candidate)>>>> = (0..np)
        .map(|_| (0..SHARDS).map(|_| Mutex::new(Vec::new())).collect())
        .collect();
    {
        let views: Vec<Option<&crate::interest::PeerInterest<K>>> =
            sessions.iter().map(|s| s.interest()).collect();
        let shards = &shards;
        let views = &views;
        src.par_scan(threads, &move |key, pos, prio, owner| {
            let mut h = 0xcbf29ce484222325u64;
            // A cheap, stable shard from the key's hash.
            {
                use std::hash::Hasher;
                let mut s = std::collections::hash_map::DefaultHasher::new();
                key.hash(&mut s);
                h ^= s.finish();
            }
            let shard = (h as usize) % SHARDS;
            for (p, v) in views.iter().enumerate() {
                if let Some(c) = v.and_then(|i| i.decide(key, pos, prio, owner)) {
                    shards[p][shard]
                        .lock()
                        .expect("shard")
                        .push((key.clone(), c));
                }
            }
        });
    }
    let mut work: Vec<(&mut Session<K>, Vec<(K, Candidate)>, Vec<Change<K>>)> = sessions
        .iter_mut()
        .zip(shards)
        .map(|(s, sh)| {
            let all: Vec<(K, Candidate)> = sh
                .into_iter()
                .flat_map(|m| m.into_inner().expect("shard"))
                .collect();
            (s, all, Vec::new())
        })
        .collect();
    par_for_each_mut(&mut work, threads, |(s, cands, out)| {
        *out = s.commit_interest(std::mem::take(cands));
    });
    work.into_iter().map(|(_, _, c)| c).collect()
}

/// Give every session the changes in `snap` (group `group`), peers in parallel.
pub fn par_fan_out<K: StateKey>(
    sessions: &mut [Session<K>],
    group: usize,
    snap: &SnapshotBuf<K>,
    threads: usize,
) {
    par_for_each_mut(sessions, threads, |s| s.set_snapshot(group, snap));
}

/// Apply several batches (one per receiving thread) into one store.
pub fn par_apply<K: StateKey>(
    store: &dyn StateStore<K>,
    batches: &[SnapshotBuf<K>],
    threads: usize,
) -> usize {
    let skipped = std::sync::atomic::AtomicUsize::new(0);
    let mut idx: Vec<&SnapshotBuf<K>> = batches.iter().collect();
    par_for_each_mut(&mut idx, threads, |b| {
        skipped.fetch_add(store.apply(b), std::sync::atomic::Ordering::Relaxed);
    });
    skipped.into_inner()
}
