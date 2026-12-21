//! The receiving half: baselines per entity, newest-wins, a clock mapping.

use std::collections::HashMap;
use std::sync::Arc;

use crate::wire::{DecodeError, Reader, StateKey, ACK_WINDOW, HISTORY, KIND_STATE, MAX_ENTRIES};
use crate::Schema;

struct RSlot<K> {
    key: Option<K>,
    /// Versions received, oldest first: `(frame seq, lanes)`.
    hist: Vec<(u32, Box<[i64]>)>,
    latest: u32,
}

/// What a frame's header said.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub seq: u32,
    pub ts_us: u64,
    /// The sender's tick when the frame was built.
    pub tick: u32,
    /// The peer's acknowledgement of our frames.
    pub ack: u32,
    pub ack_bits: u32,
    pub entries: usize,
    /// False for a duplicate or a frame too old to matter.
    pub fresh: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReceiverStats {
    pub frames: u64,
    pub duplicates: u64,
    pub stale_entries: u64,
    /// Entries whose baseline we no longer held (the sender falls back to zero).
    pub missing_base: u64,
    pub malformed: u64,
}

pub struct StateReceiver<K: StateKey> {
    schema: Arc<Schema>,
    slots: HashMap<u32, RSlot<K>>,
    newest: u32,
    bits: u32,
    /// `arrival - sender timestamp`, smallest seen (the least-delayed frame
    /// defines zero latency; jitter shows as later samples).
    min_delta: i64,
    have_delta: bool,
    stats: ReceiverStats,
}

impl<K: StateKey> StateReceiver<K> {
    pub fn new(schema: Arc<Schema>) -> Self {
        StateReceiver {
            schema,
            slots: HashMap::new(),
            newest: 0,
            bits: 0,
            min_delta: 0,
            have_delta: false,
            stats: ReceiverStats::default(),
        }
    }

    pub fn stats(&self) -> ReceiverStats {
        self.stats
    }

    /// What this side owes the peer: `(newest frame received, bitfield of the 32 before it)`.
    pub fn ack(&self) -> (u32, u32) {
        (self.newest, self.bits)
    }

    /// The last value held for `key`, as lanes (tests, settling).
    pub fn value_of(&self, key: &K) -> Option<Vec<f64>> {
        self.slots
            .values()
            .find(|s| s.key.as_ref() == Some(key))
            .and_then(|s| s.hist.iter().max_by_key(|(seq, _)| *seq))
            .map(|(_, q)| {
                q.iter()
                    .enumerate()
                    .map(|(i, v)| self.schema.dequantise(i, *v))
                    .collect()
            })
    }

    fn note_seq(&mut self, seq: u32) -> bool {
        if seq > self.newest {
            let d = seq - self.newest;
            self.bits = if d >= ACK_WINDOW { 0 } else { self.bits << d };
            if self.newest > 0 && d <= ACK_WINDOW {
                self.bits |= 1 << (d - 1);
            }
            self.newest = seq;
            true
        } else {
            let d = self.newest - seq;
            if d == 0 || d > ACK_WINDOW || self.bits & (1 << (d - 1)) != 0 {
                return false;
            }
            self.bits |= 1 << (d - 1);
            true
        }
    }

    /// Decode one frame. `sink(key, local_time_us, lanes)` is called for each
    /// entity whose newest state this frame advanced. Never panics.
    pub fn receive(
        &mut self,
        bytes: &[u8],
        now_us: u64,
        mut sink: impl FnMut(&K, u64, &[f64]),
    ) -> Result<Header, DecodeError> {
        self.receive_ticked(bytes, now_us, |k, t, _tick, v| sink(k, t, v))
    }

    /// [`receive`](Self::receive) with the server tick each state was set at:
    /// `sink(key, local_time_us, tick, lanes)`.
    pub fn receive_ticked(
        &mut self,
        bytes: &[u8],
        now_us: u64,
        mut sink: impl FnMut(&K, u64, u32, &[f64]),
    ) -> Result<Header, DecodeError> {
        let r = self.receive_inner(bytes, now_us, &mut sink);
        if r.is_err() {
            self.stats.malformed += 1;
        }
        r
    }

    fn receive_inner(
        &mut self,
        bytes: &[u8],
        now_us: u64,
        sink: &mut impl FnMut(&K, u64, u32, &[f64]),
    ) -> Result<Header, DecodeError> {
        let mut r = Reader::new(bytes);
        if r.u8()? != KIND_STATE {
            return Err(DecodeError::BadKind);
        }
        let seq = u32::try_from(r.varint()?).map_err(|_| DecodeError::Invalid)?;
        let ts = r.varint()?;
        let ftick = u32::try_from(r.varint()?).map_err(|_| DecodeError::Invalid)?;
        let ack = u32::try_from(r.varint()?).map_err(|_| DecodeError::Invalid)?;
        let ack_bits = u32::try_from(r.varint()?).map_err(|_| DecodeError::Invalid)?;
        let ndefs = r.varint()? as usize;
        if ndefs > MAX_ENTRIES {
            return Err(DecodeError::TooLong);
        }
        let mut defs: Vec<(u32, K)> = Vec::with_capacity(ndefs.min(64));
        for _ in 0..ndefs {
            let idx = u32::try_from(r.varint()?).map_err(|_| DecodeError::Invalid)?;
            defs.push((idx, K::read(&mut r)?));
        }
        let nents = r.varint()? as usize;
        if nents > MAX_ENTRIES {
            return Err(DecodeError::TooLong);
        }
        let fresh = seq != 0 && self.note_seq(seq);
        self.stats.frames += 1;
        let header = Header {
            seq,
            ts_us: ts,
            tick: ftick,
            ack,
            ack_bits,
            entries: nents,
            fresh,
        };
        if !fresh {
            self.stats.duplicates += 1;
            return Ok(header);
        }
        let delta = now_us as i64 - ts as i64;
        if !self.have_delta || delta < self.min_delta {
            self.min_delta = delta;
            self.have_delta = true;
        } else {
            // Let the estimate follow a slowly drifting clock upward.
            self.min_delta = (self.min_delta + 20).min(delta);
        }
        let local_t = (ts as i64 + self.min_delta).max(0) as u64;
        for (idx, key) in defs {
            let s = self.slots.entry(idx).or_insert_with(|| RSlot {
                key: None,
                hist: Vec::new(),
                latest: 0,
            });
            if s.key.as_ref() != Some(&key) {
                s.key = Some(key);
                s.hist.clear();
                s.latest = 0;
            }
        }
        let n = self.schema.len();
        let mut idx = 0u32;
        let mut lanes = [0i64; crate::MAX_LANES];
        let mut vals = [0f64; crate::MAX_LANES];
        for _ in 0..nents {
            idx = idx
                .checked_add(u32::try_from(r.varint()?).map_err(|_| DecodeError::Invalid)?)
                .ok_or(DecodeError::Invalid)?;
            let raw = r.varint()?;
            let age = u32::try_from(raw >> 1).map_err(|_| DecodeError::Invalid)?;
            let tick_back = if raw & 1 != 0 {
                u32::try_from(r.varint()?).map_err(|_| DecodeError::Invalid)?
            } else {
                0
            };
            let mask = u32::try_from(r.varint()?).map_err(|_| DecodeError::Invalid)?;
            if n < 32 && mask >> n != 0 {
                return Err(DecodeError::Invalid);
            }
            let mut diffs = [0i64; crate::MAX_LANES];
            for (l, d) in diffs.iter_mut().enumerate().take(n) {
                if mask & (1 << l) != 0 {
                    *d = r.zigzag()?;
                }
            }
            let Some(slot) = self.slots.get_mut(&idx) else {
                self.stats.missing_base += 1;
                continue;
            };
            if slot.key.is_none() {
                self.stats.missing_base += 1;
                continue;
            }
            if age == 0 {
                lanes[..n].fill(0);
            } else {
                let want = seq.wrapping_sub(age);
                match slot.hist.iter().find(|(s, _)| *s == want) {
                    Some((_, b)) => lanes[..n].copy_from_slice(b),
                    None => {
                        self.stats.missing_base += 1;
                        continue;
                    }
                }
            }
            for l in 0..n {
                lanes[l] = self.schema.apply(l, lanes[l], diffs[l]);
            }
            let q: Box<[i64]> = lanes[..n].into();
            // Keep it as a baseline whatever its age; show it only if it is the newest.
            let pos = slot.hist.partition_point(|(s, _)| *s < seq);
            slot.hist.insert(pos, (seq, q));
            if slot.hist.len() > HISTORY {
                slot.hist.remove(0);
            }
            if seq > slot.latest {
                slot.latest = seq;
                for l in 0..n {
                    vals[l] = self.schema.dequantise(l, lanes[l]);
                }
                if let Some(k) = slot.key.as_ref() {
                    sink(k, local_t, ftick.saturating_sub(tick_back), &vals[..n]);
                }
            } else {
                self.stats.stale_entries += 1;
            }
        }
        if !r.is_done() {
            return Err(DecodeError::Invalid);
        }
        Ok(header)
    }
}
