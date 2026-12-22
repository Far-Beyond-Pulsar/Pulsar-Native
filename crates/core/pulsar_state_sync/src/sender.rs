//! The sending half: current state, the peer's acknowledged baseline, and
//! frames that carry everything still different from it.
//!
//! Scheduling: every frame, each entity that is due and allowed gains its
//! `weight` in an accumulator; entities go into the frame highest accumulator
//! first until the byte budget is spent, and a sent entity's accumulator
//! resets. An entity the budget keeps leaving out therefore always overtakes
//! the ones sent every frame: nothing starves, and a heavier weight is a
//! proportionally larger share of a scarce budget.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::Arc;

use crate::wire::{
    put_varint, put_zigzag, varint_len, StateKey, ACK_WINDOW, KIND_STATE, MAX_SINCE_BASE,
};
use crate::Schema;

struct Slot<K> {
    key: K,
    cur: Box<[i64]>,
    /// The last value the peer acknowledged, and the frame it travelled in.
    base: Option<(u32, Box<[i64]>, u32)>,
    /// Frames that carried this entity so far.
    sent_count: u32,
    /// Frames that carried the current value (reset by a change).
    sends_since_change: u32,
    def_acked: bool,
    /// Changed since it was last put in a frame.
    fresh: bool,
    sent_at: u64,
    /// Server tick at which `cur` was set.
    tick: u32,
    /// Priority accumulator (see the module docs).
    acc: f32,
    /// Not replicated to this peer now (out of interest); `set` still tracks.
    parked: bool,
}

struct Inflight {
    seq: u32,
    idx: Vec<u32>,
    vals: Vec<i64>,
    counts: Vec<u32>,
}

/// Counters for diagnostics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SenderStats {
    pub frames: u64,
    pub entries: u64,
    pub bytes: u64,
    pub acked_frames: u64,
    /// Candidates that were due and allowed but did not fit the frame.
    pub deferred: u64,
}

/// Which entities a frame may carry, and how much each is worth. The interest
/// and priority hook: [`StateSender::build_with`].
pub trait Select<K> {
    /// May this entity go to the peer now?
    fn allow(&mut self, key: &K) -> bool;
    /// Priority gained per frame the entity is due and left out (default 1).
    fn weight(&mut self, _key: &K) -> f32 {
        1.0
    }
}

struct AllowFn<F>(F);
impl<K, F: FnMut(&K) -> bool> Select<K> for AllowFn<F> {
    fn allow(&mut self, key: &K) -> bool {
        (self.0)(key)
    }
}

/// Replicates the states `set` into it to one peer.
pub struct StateSender<K: StateKey> {
    schema: Arc<Schema>,
    index: HashMap<K, u32>,
    slots: Vec<Option<Slot<K>>>,
    pending: BTreeSet<u32>,
    seq: u32,
    tick: u32,
    inflight: VecDeque<Inflight>,
    scratch: Vec<u8>,
    defs: Vec<u8>,
    body: Vec<u8>,
    keybuf: Vec<u8>,
    cands: Vec<(f32, u32)>,
    stats: SenderStats,
    /// An unacknowledged entity is sent again after this long (about one
    /// round trip and a half), not in every frame.
    pub resend_us: u64,
    /// Lossy lanes: stop resending a value after this many frames carried it
    /// (0: resend until acknowledged, the reliable class).
    pub max_sends: u32,
    /// Lossy lanes: once `max_sends` is spent, send the value again this
    /// often anyway (a refresh bounds how long a lost value stays missing).
    pub refresh_us: u64,
}

/// Unacknowledged frames remembered; older ones can no longer be acknowledged.
const MAX_INFLIGHT: usize = 64;
/// Upper bound of a frame header: kind, seq, ts, tick, ack, ack bits, counts.
const HEADER_RESERVE: usize = 1 + 5 + 10 + 5 + 5 + 5 + 3 + 3;
/// Candidates that may fail to fit before the scan of a frame stops.
const MAX_MISSES: usize = 16;

impl<K: StateKey> StateSender<K> {
    pub fn new(schema: Arc<Schema>) -> Self {
        StateSender {
            schema,
            index: HashMap::new(),
            slots: Vec::new(),
            pending: BTreeSet::new(),
            seq: 0,
            tick: 0,
            inflight: VecDeque::new(),
            scratch: Vec::new(),
            defs: Vec::new(),
            body: Vec::new(),
            keybuf: Vec::new(),
            cands: Vec::new(),
            stats: SenderStats::default(),
            resend_us: 60_000,
            max_sends: 0,
            refresh_us: 1_000_000,
        }
    }

    pub fn stats(&self) -> SenderStats {
        self.stats
    }

    /// Entities that still differ from what the peer acknowledged.
    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    pub fn len(&self) -> usize {
        self.index.len()
    }

    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }

    /// The server tick later `set`s are stamped with (and frames carry).
    pub fn set_tick(&mut self, tick: u32) {
        self.tick = tick;
    }

    pub fn tick(&self) -> u32 {
        self.tick
    }

    fn differs_from_base(cur: &[i64], base: &Option<(u32, Box<[i64]>, u32)>) -> bool {
        match base {
            Some((_, b, _)) => **b != *cur,
            None => true,
        }
    }

    /// Record the newest state of `key` (`values.len() == schema.len()`).
    /// O(lanes); allocates only for a key never seen.
    pub fn set(&mut self, key: &K, values: &[f64]) {
        debug_assert_eq!(values.len(), self.schema.len());
        let mut q = [0i64; crate::MAX_LANES];
        for (i, v) in values.iter().enumerate().take(self.schema.len()) {
            q[i] = self.schema.quantise(i, *v);
        }
        let n = self.schema.len();
        let idx = match self.index.get(key) {
            Some(&i) => i,
            None => {
                let i = self.slots.len() as u32;
                self.slots.push(Some(Slot {
                    key: key.clone(),
                    cur: q[..n].into(),
                    base: None,
                    sent_count: 0,
                    sends_since_change: 0,
                    def_acked: false,
                    fresh: true,
                    sent_at: 0,
                    tick: self.tick,
                    acc: 0.0,
                    parked: false,
                }));
                self.index.insert(key.clone(), i);
                self.pending.insert(i);
                return;
            }
        };
        let Some(slot) = self.slots[idx as usize].as_mut() else {
            return;
        };
        if *slot.cur == q[..n] {
            return;
        }
        slot.cur.copy_from_slice(&q[..n]);
        slot.fresh = true;
        slot.sends_since_change = 0;
        slot.tick = self.tick;
        if slot.parked {
            return;
        }
        if Self::differs_from_base(&slot.cur, &slot.base) {
            self.pending.insert(idx);
        } else {
            self.pending.remove(&idx);
        }
    }

    /// Stop replicating `key`. Its slot is not reused, so a late frame can
    /// never be read as another entity.
    pub fn remove(&mut self, key: &K) {
        if let Some(i) = self.index.remove(key) {
            self.slots[i as usize] = None;
            self.pending.remove(&i);
        }
    }

    /// The peer stopped caring about `key` (out of interest): nothing is sent
    /// or scanned for it until [`resume`](Self::resume).
    pub fn park(&mut self, key: &K) {
        if let Some(&i) = self.index.get(key) {
            if let Some(s) = self.slots[i as usize].as_mut() {
                s.parked = true;
                s.acc = 0.0;
            }
            self.pending.remove(&i);
        }
    }

    /// The peer cares again: the entity is sent in full (the peer dropped
    /// what it knew when it was told the entity left).
    pub fn resume(&mut self, key: &K) {
        if let Some(&i) = self.index.get(key) {
            if let Some(s) = self.slots[i as usize].as_mut() {
                s.parked = false;
                s.base = None;
                s.fresh = true;
                s.sends_since_change = 0;
                self.pending.insert(i);
            }
        }
    }

    pub fn is_parked(&self, key: &K) -> bool {
        self.index
            .get(key)
            .and_then(|&i| self.slots[i as usize].as_ref())
            .is_some_and(|s| s.parked)
    }

    /// Fold the peer's acknowledgement in: `ack` is the newest frame it got,
    /// bit `i` of `bits` says it also got frame `ack - 1 - i`.
    pub fn on_ack(&mut self, ack: u32, bits: u32) {
        if ack == 0 {
            return;
        }
        let acked = |seq: u32| {
            seq == ack
                || (seq < ack && ack - seq <= ACK_WINDOW && bits & (1 << (ack - seq - 1)) != 0)
        };
        let mut i = 0;
        while i < self.inflight.len() {
            let f = &self.inflight[i];
            if acked(f.seq) {
                let f = self.inflight.remove(i).expect("in range");
                self.stats.acked_frames += 1;
                let n = self.schema.len();
                for (k, &idx) in f.idx.iter().enumerate() {
                    let Some(slot) = self.slots.get_mut(idx as usize).and_then(Option::as_mut)
                    else {
                        continue;
                    };
                    slot.def_acked = true;
                    let newer = slot.base.as_ref().is_none_or(|(s, _, _)| *s < f.seq);
                    if newer {
                        let vals = &f.vals[k * n..(k + 1) * n];
                        slot.base = Some((f.seq, vals.into(), f.counts[k]));
                        if *slot.cur == *vals {
                            self.pending.remove(&idx);
                        }
                    }
                }
            } else if f.seq.saturating_add(MAX_INFLIGHT as u32) < self.seq {
                self.inflight.remove(i);
            } else {
                i += 1;
            }
        }
    }

    fn due(&self, s: &Slot<K>, ts_us: u64) -> bool {
        if s.fresh {
            return true;
        }
        let wait = if self.max_sends > 0 && s.sends_since_change >= self.max_sends {
            self.refresh_us
        } else {
            self.resend_us
        };
        ts_us >= s.sent_at + wait
    }

    /// Whether any entity is due to be (re)sent at `ts_us`.
    pub fn has_due(&self, ts_us: u64) -> bool {
        self.pending.iter().any(|&i| {
            self.slots[i as usize]
                .as_ref()
                .is_some_and(|s| self.due(s, ts_us))
        })
    }

    /// Build the next frame into `out` (cleared first). `ack`/`ack_bits` are
    /// what this side's receiver owes the peer. Returns `false` (and writes
    /// nothing) when no entity needs sending and `force` is not set; `force`
    /// makes an acknowledgement-only frame. The frame is at most `max_bytes`
    /// (a datagram or bandwidth budget; if even one entity does not fit,
    /// nothing is sent but a forced acknowledgement); the rest stay pending
    /// and the most starved go first next time. `allow` is the interest hook.
    pub fn build(
        &mut self,
        ts_us: u64,
        ack: (u32, u32),
        force: bool,
        max_bytes: usize,
        out: &mut Vec<u8>,
        allow: impl FnMut(&K) -> bool,
    ) -> bool {
        self.build_with(ts_us, ack, force, max_bytes, out, &mut AllowFn(allow))
    }

    /// [`build`](Self::build) with interest and priority from a [`Select`].
    pub fn build_with(
        &mut self,
        ts_us: u64,
        ack: (u32, u32),
        force: bool,
        max_bytes: usize,
        out: &mut Vec<u8>,
        sel: &mut dyn Select<K>,
    ) -> bool {
        out.clear();
        let n = self.schema.len();
        let next_seq = self.seq.wrapping_add(1).max(1);
        self.scratch.clear();
        self.defs.clear();
        let mut cands = std::mem::take(&mut self.cands);
        cands.clear();
        for &idx in &self.pending {
            let Some(slot) = self.slots[idx as usize].as_ref() else {
                continue;
            };
            if !self.due(slot, ts_us) || !sel.allow(&slot.key) {
                continue;
            }
            let w = sel.weight(&slot.key);
            let w = if w.is_finite() {
                w.clamp(0.001, 1.0e6)
            } else {
                1.0
            };
            cands.push((slot.acc + w, idx));
        }
        // Highest accumulated priority first; the index breaks ties.
        cands.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        let limit = max_bytes.saturating_sub(HEADER_RESERVE);
        let mut used = 0usize;
        let mut misses = 0usize;
        let mut chosen: Vec<(u32, usize, usize, usize, usize)> = Vec::new(); // idx, body range, def range
        let mut body = std::mem::take(&mut self.body);
        body.clear();
        let mut sent_idx: Vec<u32> = Vec::new();
        let mut sent_vals: Vec<i64> = Vec::new();
        let mut sent_counts: Vec<u32> = Vec::new();
        for &(acc, idx) in &cands {
            let slot = self.slots[idx as usize]
                .as_mut()
                .expect("candidate slots exist");
            if chosen.len() >= crate::wire::MAX_ENTRIES || misses >= MAX_MISSES {
                slot.acc = acc;
                self.stats.deferred += 1;
                continue;
            }
            let sent_count = slot.sent_count;
            let use_base = slot
                .base
                .as_ref()
                .filter(|(_, _, c)| sent_count - *c < MAX_SINCE_BASE);
            let (base_seq, base): (u32, Option<&[i64]>) = match use_base {
                Some((s, b, _)) => (*s, Some(b)),
                None => (0, None),
            };
            let start = body.len();
            let tick_back = self.tick.wrapping_sub(slot.tick);
            let age = if base.is_some() {
                u64::from(next_seq - base_seq)
            } else {
                0
            };
            put_varint(&mut body, (age << 1) | u64::from(tick_back != 0));
            if tick_back != 0 {
                put_varint(&mut body, u64::from(tick_back));
            }
            let mut mask = 0u32;
            let mut diffs = [0i64; crate::MAX_LANES];
            for l in 0..n {
                let b = base.map_or(0, |b| b[l]);
                let d = self.schema.diff(l, slot.cur[l], b);
                if d != 0 {
                    mask |= 1 << l;
                    diffs[l] = d;
                }
            }
            put_varint(&mut body, u64::from(mask));
            for l in 0..n {
                if mask & (1 << l) != 0 {
                    put_zigzag(&mut body, diffs[l]);
                }
            }
            let dstart = self.defs.len();
            let mut cost = body.len() - start + varint_len(u64::from(idx));
            if !slot.def_acked {
                put_varint(&mut self.defs, u64::from(idx));
                self.keybuf.clear();
                slot.key.write(&mut self.keybuf);
                self.defs.extend_from_slice(&self.keybuf);
                cost += self.defs.len() - dstart;
            }
            if used + cost > limit {
                body.truncate(start);
                self.defs.truncate(dstart);
                slot.acc = acc;
                self.stats.deferred += 1;
                misses += 1;
                continue;
            }
            used += cost;
            slot.sent_count += 1;
            slot.sends_since_change += 1;
            sent_counts.push(slot.sent_count);
            slot.fresh = false;
            slot.sent_at = ts_us;
            slot.acc = 0.0;
            chosen.push((idx, start, body.len(), dstart, self.defs.len()));
        }
        self.cands = cands;
        if chosen.is_empty() && !force {
            self.body = body;
            return false;
        }
        // Wire order is ascending index (indices are delta coded); the
        // inflight record follows the same order.
        let mut order: Vec<usize> = (0..chosen.len()).collect();
        order.sort_unstable_by_key(|&i| chosen[i].0);
        let mut prev_idx = 0u32;
        let mut defs_out: Vec<u8> = Vec::new();
        let mut ndefs = 0usize;
        for &i in &order {
            let (idx, b0, b1, d0, d1) = chosen[i];
            put_varint(&mut self.scratch, u64::from(idx - prev_idx));
            prev_idx = idx;
            self.scratch.extend_from_slice(&body[b0..b1]);
            if d1 > d0 {
                defs_out.extend_from_slice(&self.defs[d0..d1]);
                ndefs += 1;
            }
            sent_idx.push(idx);
            sent_vals.extend_from_slice(&self.slots[idx as usize].as_ref().expect("chosen").cur);
        }
        // sent_counts was pushed in selection order; reorder to wire order.
        let counts_sel = std::mem::take(&mut sent_counts);
        sent_counts = order.iter().map(|&i| counts_sel[i]).collect();
        self.body = body;
        self.seq = next_seq;
        out.push(KIND_STATE);
        put_varint(out, u64::from(next_seq));
        put_varint(out, ts_us);
        put_varint(out, u64::from(self.tick));
        put_varint(out, u64::from(ack.0));
        put_varint(out, u64::from(ack.1));
        put_varint(out, ndefs as u64);
        out.extend_from_slice(&defs_out);
        put_varint(out, chosen.len() as u64);
        out.extend_from_slice(&self.scratch);
        if !chosen.is_empty() {
            self.inflight.push_back(Inflight {
                seq: next_seq,
                idx: sent_idx,
                vals: sent_vals,
                counts: sent_counts,
            });
        }
        while self.inflight.len() > MAX_INFLIGHT {
            self.inflight.pop_front();
        }
        self.stats.frames += 1;
        self.stats.entries += chosen.len() as u64;
        self.stats.bytes += out.len() as u64;
        true
    }
}
