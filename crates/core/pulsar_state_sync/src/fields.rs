//! Non-numeric fields (names, enum tags, flags, paths, small blobs): each
//! `(key, field)` holds a byte string that is replicated reliably (resent
//! until acknowledged, newest value wins) and delta coded against the last
//! version the peer acknowledged: the unchanged prefix and suffix are not
//! sent, only the middle. A rename of one letter of a 40 byte string costs
//! about 4 bytes. A value that did not change costs nothing.
//!
//! Versions are per field and count up from 1; the receiver keeps the last
//! [`FIELD_HISTORY`] versions it received to resolve a delta's base. The
//! sender uses a base only while fewer than `FIELD_HISTORY` versions have
//! been made since it (so the receiver still holds it).

use std::collections::{HashMap, VecDeque};

use crate::sender::Select;
use crate::wire::{put_varint, varint_len, DecodeError, Reader, StateKey, ACK_WINDOW, MAX_ENTRIES};

pub const KIND_FIELDS: u8 = 0xA2;
/// Versions of a field the receiver keeps as delta bases.
pub const FIELD_HISTORY: usize = 8;
/// Longest field value (bytes).
pub const MAX_FIELD_BYTES: usize = 4096;
const MAX_INFLIGHT: usize = 64;
const HEADER_RESERVE: usize = 1 + 5 + 5 + 5 + 3;

struct FSlot<K> {
    key: K,
    field: u8,
    cur: Vec<u8>,
    ver: u32,
    /// Versions sent, newest last (bounded): bases for acknowledged versions.
    sent: VecDeque<(u32, Vec<u8>)>,
    /// The version the peer acknowledged.
    acked: Option<u32>,
    fresh: bool,
    sent_at: u64,
    acc: f32,
    parked: bool,
}

struct FInflight {
    seq: u32,
    items: Vec<(u32, u32)>, // slot, version
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FieldStats {
    pub frames: u64,
    pub entries: u64,
    pub bytes: u64,
    pub full_bytes: u64,
}

pub struct FieldSender<K: StateKey> {
    index: HashMap<(K, u8), u32>,
    slots: Vec<Option<FSlot<K>>>,
    by_key: HashMap<K, Vec<u32>>,
    pending: std::collections::BTreeSet<u32>,
    inflight: VecDeque<FInflight>,
    seq: u32,
    stats: FieldStats,
    pub resend_us: u64,
}

impl<K: StateKey> Default for FieldSender<K> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: StateKey> FieldSender<K> {
    pub fn new() -> Self {
        FieldSender {
            index: HashMap::new(),
            slots: Vec::new(),
            by_key: HashMap::new(),
            pending: Default::default(),
            inflight: VecDeque::new(),
            seq: 0,
            stats: FieldStats::default(),
            resend_us: 80_000,
        }
    }

    pub fn stats(&self) -> FieldStats {
        self.stats
    }

    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    /// Set `key`'s field to `value` (at most [`MAX_FIELD_BYTES`]; longer is cut).
    pub fn set(&mut self, key: &K, field: u8, value: &[u8]) {
        let value = &value[..value.len().min(MAX_FIELD_BYTES)];
        let id = (key.clone(), field);
        match self.index.get(&id) {
            Some(&i) => {
                let s = self.slots[i as usize].as_mut().expect("indexed");
                if s.cur == value {
                    return;
                }
                s.cur.clear();
                s.cur.extend_from_slice(value);
                s.ver += 1;
                s.fresh = true;
                if !s.parked {
                    self.pending.insert(i);
                }
            }
            None => {
                let i = self.slots.len() as u32;
                self.slots.push(Some(FSlot {
                    key: key.clone(),
                    field,
                    cur: value.to_vec(),
                    ver: 1,
                    sent: VecDeque::new(),
                    acked: None,
                    fresh: true,
                    sent_at: 0,
                    acc: 0.0,
                    parked: false,
                }));
                self.index.insert(id, i);
                self.by_key.entry(key.clone()).or_default().push(i);
                self.pending.insert(i);
            }
        }
    }

    pub fn remove(&mut self, key: &K) {
        if let Some(v) = self.by_key.remove(key) {
            for i in v {
                if let Some(s) = self.slots[i as usize].take() {
                    self.index.remove(&(s.key, s.field));
                }
                self.pending.remove(&i);
            }
        }
    }

    pub fn park(&mut self, key: &K) {
        if let Some(v) = self.by_key.get(key) {
            for &i in v {
                if let Some(s) = self.slots[i as usize].as_mut() {
                    s.parked = true;
                    s.acc = 0.0;
                }
                self.pending.remove(&i);
            }
        }
    }

    pub fn resume(&mut self, key: &K) {
        if let Some(v) = self.by_key.get(key) {
            for &i in v {
                if let Some(s) = self.slots[i as usize].as_mut() {
                    s.parked = false;
                    s.acked = None;
                    s.fresh = true;
                    self.pending.insert(i);
                }
            }
        }
    }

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
                for (slot, ver) in f.items {
                    let Some(s) = self.slots.get_mut(slot as usize).and_then(Option::as_mut) else {
                        continue;
                    };
                    if s.acked.is_none_or(|a| a < ver) {
                        s.acked = Some(ver);
                    }
                    if s.acked == Some(s.ver) {
                        self.pending.remove(&slot);
                    }
                }
            } else if f.seq.saturating_add(MAX_INFLIGHT as u32) < self.seq {
                self.inflight.remove(i);
            } else {
                i += 1;
            }
        }
    }

    fn due(s: &FSlot<K>, now: u64, resend: u64) -> bool {
        s.fresh || now >= s.sent_at + resend
    }

    pub fn has_due(&self, now: u64) -> bool {
        self.pending.iter().any(|&i| {
            self.slots[i as usize]
                .as_ref()
                .is_some_and(|s| Self::due(s, now, self.resend_us))
        })
    }

    /// Build a frame of at most `max_bytes` (see `StateSender::build`).
    pub fn build_with(
        &mut self,
        now: u64,
        ack: (u32, u32),
        force: bool,
        max_bytes: usize,
        out: &mut Vec<u8>,
        sel: &mut dyn Select<K>,
    ) -> bool {
        out.clear();
        let mut cands: Vec<(f32, u32)> = Vec::new();
        for &i in &self.pending {
            let Some(s) = self.slots[i as usize].as_ref() else {
                continue;
            };
            if !Self::due(s, now, self.resend_us) || !sel.allow(&s.key) {
                continue;
            }
            let w = sel.weight(&s.key);
            cands.push((
                s.acc
                    + if w.is_finite() {
                        w.clamp(0.001, 1.0e6)
                    } else {
                        1.0
                    },
                i,
            ));
        }
        cands.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        let limit = max_bytes.saturating_sub(HEADER_RESERVE);
        let mut used = 0usize;
        let mut body: Vec<u8> = Vec::new();
        let mut items: Vec<(u32, u32)> = Vec::new();
        let mut keybuf: Vec<u8> = Vec::new();
        for (acc, i) in cands {
            let s = self.slots[i as usize].as_mut().expect("candidate");
            if items.len() >= MAX_ENTRIES {
                s.acc = acc;
                continue;
            }
            let base = s
                .acked
                .filter(|a| s.ver - *a < FIELD_HISTORY as u32)
                .and_then(|a| s.sent.iter().find(|(v, _)| *v == a));
            let start = body.len();
            keybuf.clear();
            s.key.write(&mut keybuf);
            body.extend_from_slice(&keybuf);
            body.push(s.field);
            put_varint(&mut body, u64::from(s.ver));
            let full = 3 + s.cur.len();
            let mut used_base = false;
            if let Some((bv, b)) = base {
                let pre = b.iter().zip(&s.cur).take_while(|(x, y)| x == y).count();
                let maxsuf = b.len().min(s.cur.len()) - pre;
                let suf = b
                    .iter()
                    .rev()
                    .zip(s.cur.iter().rev())
                    .take(maxsuf)
                    .take_while(|(x, y)| x == y)
                    .count();
                let mid = &s.cur[pre..s.cur.len() - suf];
                let dcost = varint_len(u64::from(*bv))
                    + varint_len(pre as u64)
                    + varint_len(suf as u64)
                    + varint_len(mid.len() as u64)
                    + mid.len();
                if dcost < varint_len(0) + varint_len(s.cur.len() as u64) + s.cur.len() {
                    put_varint(&mut body, u64::from(*bv));
                    put_varint(&mut body, pre as u64);
                    put_varint(&mut body, suf as u64);
                    put_varint(&mut body, mid.len() as u64);
                    body.extend_from_slice(mid);
                    used_base = true;
                }
            }
            if !used_base {
                put_varint(&mut body, 0);
                put_varint(&mut body, s.cur.len() as u64);
                body.extend_from_slice(&s.cur);
            }
            let cost = body.len() - start;
            if used + cost > limit {
                body.truncate(start);
                s.acc = acc;
                continue;
            }
            used += cost;
            self.stats.full_bytes += (full + keybuf.len()) as u64;
            s.fresh = false;
            s.sent_at = now;
            s.acc = 0.0;
            if s.sent.back().map(|(v, _)| *v) != Some(s.ver) {
                s.sent.push_back((s.ver, s.cur.clone()));
                while s.sent.len() > FIELD_HISTORY + 1 {
                    s.sent.pop_front();
                }
            }
            items.push((i, s.ver));
        }
        if items.is_empty() && !force {
            return false;
        }
        self.seq = self.seq.wrapping_add(1).max(1);
        out.push(KIND_FIELDS);
        put_varint(out, u64::from(self.seq));
        put_varint(out, u64::from(ack.0));
        put_varint(out, u64::from(ack.1));
        put_varint(out, items.len() as u64);
        out.extend_from_slice(&body);
        if !items.is_empty() {
            self.inflight.push_back(FInflight {
                seq: self.seq,
                items: items.clone(),
            });
        }
        while self.inflight.len() > MAX_INFLIGHT {
            self.inflight.pop_front();
        }
        self.stats.frames += 1;
        self.stats.entries += items.len() as u64;
        self.stats.bytes += out.len() as u64;
        true
    }
}

struct FRecv {
    hist: Vec<(u32, Vec<u8>)>,
    latest: u32,
}

pub struct FieldReceiver<K: StateKey> {
    slots: HashMap<(K, u8), FRecv>,
    newest: u32,
    bits: u32,
    pub malformed: u64,
    pub missing_base: u64,
}

impl<K: StateKey> Default for FieldReceiver<K> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: StateKey> FieldReceiver<K> {
    pub fn new() -> Self {
        FieldReceiver {
            slots: HashMap::new(),
            newest: 0,
            bits: 0,
            malformed: 0,
            missing_base: 0,
        }
    }

    pub fn ack(&self) -> (u32, u32) {
        (self.newest, self.bits)
    }

    pub fn value(&self, key: &K, field: u8) -> Option<&[u8]> {
        self.slots
            .get(&(key.clone(), field))
            .and_then(|s| s.hist.iter().max_by_key(|(v, _)| *v))
            .map(|(_, b)| b.as_slice())
    }

    pub fn forget(&mut self, key: &K) {
        self.slots.retain(|(k, _), _| k != key);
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

    /// Decode a frame; `sink(key, field, bytes)` for each field whose newest
    /// version it advanced. Returns `(fresh, ack, ack_bits, entries)`.
    pub fn receive(
        &mut self,
        bytes: &[u8],
        mut sink: impl FnMut(&K, u8, &[u8]),
    ) -> Result<(bool, u32, u32, usize), DecodeError> {
        let r = self.receive_inner(bytes, &mut sink);
        if r.is_err() {
            self.malformed += 1;
        }
        r
    }

    fn receive_inner(
        &mut self,
        bytes: &[u8],
        sink: &mut impl FnMut(&K, u8, &[u8]),
    ) -> Result<(bool, u32, u32, usize), DecodeError> {
        let mut r = Reader::new(bytes);
        if r.u8()? != KIND_FIELDS {
            return Err(DecodeError::BadKind);
        }
        let seq = u32::try_from(r.varint()?).map_err(|_| DecodeError::Invalid)?;
        let ack = u32::try_from(r.varint()?).map_err(|_| DecodeError::Invalid)?;
        let bits = u32::try_from(r.varint()?).map_err(|_| DecodeError::Invalid)?;
        let n = r.varint()? as usize;
        if n > MAX_ENTRIES {
            return Err(DecodeError::TooLong);
        }
        let fresh = seq != 0 && self.note_seq(seq);
        // Parse everything first so a malformed frame changes nothing.
        struct E<K> {
            key: K,
            field: u8,
            ver: u32,
            base: u32,
            pre: usize,
            suf: usize,
            mid: Vec<u8>,
        }
        let mut es: Vec<E<K>> = Vec::with_capacity(n.min(64));
        for _ in 0..n {
            let key = K::read(&mut r)?;
            let field = r.u8()?;
            let ver = u32::try_from(r.varint()?).map_err(|_| DecodeError::Invalid)?;
            let base = u32::try_from(r.varint()?).map_err(|_| DecodeError::Invalid)?;
            let (pre, suf, mid) = if base == 0 {
                let len = r.varint()? as usize;
                if len > MAX_FIELD_BYTES {
                    return Err(DecodeError::TooLong);
                }
                (0, 0, r.take(len)?.to_vec())
            } else {
                let pre = r.varint()? as usize;
                let suf = r.varint()? as usize;
                let len = r.varint()? as usize;
                if len > MAX_FIELD_BYTES || pre > MAX_FIELD_BYTES || suf > MAX_FIELD_BYTES {
                    return Err(DecodeError::TooLong);
                }
                (pre, suf, r.take(len)?.to_vec())
            };
            es.push(E {
                key,
                field,
                ver,
                base,
                pre,
                suf,
                mid,
            });
        }
        if !r.is_done() {
            return Err(DecodeError::Invalid);
        }
        if !fresh {
            return Ok((false, ack, bits, n));
        }
        for e in es {
            if self.slots.len() >= 1 << 20 && !self.slots.contains_key(&(e.key.clone(), e.field)) {
                continue; // bounded
            }
            let slot = self
                .slots
                .entry((e.key.clone(), e.field))
                .or_insert_with(|| FRecv {
                    hist: Vec::new(),
                    latest: 0,
                });
            let value: Vec<u8> = if e.base == 0 {
                e.mid
            } else {
                let Some((_, b)) = slot.hist.iter().find(|(v, _)| *v == e.base) else {
                    self.missing_base += 1;
                    continue;
                };
                if e.pre + e.suf > b.len() {
                    self.malformed += 1;
                    continue;
                }
                let mut v = Vec::with_capacity(e.pre + e.mid.len() + e.suf);
                v.extend_from_slice(&b[..e.pre]);
                v.extend_from_slice(&e.mid);
                v.extend_from_slice(&b[b.len() - e.suf..]);
                if v.len() > MAX_FIELD_BYTES {
                    self.malformed += 1;
                    continue;
                }
                v
            };
            let pos = slot.hist.partition_point(|(v, _)| *v < e.ver);
            if slot.hist.get(pos).is_some_and(|(v, _)| *v == e.ver) {
                continue;
            }
            slot.hist.insert(pos, (e.ver, value));
            if slot.hist.len() > FIELD_HISTORY {
                slot.hist.remove(0);
            }
            if e.ver > slot.latest {
                slot.latest = e.ver;
                let v = &slot
                    .hist
                    .iter()
                    .find(|(x, _)| *x == e.ver)
                    .expect("just inserted")
                    .1;
                sink(&e.key, e.field, v);
            }
        }
        Ok((true, ack, bits, n))
    }
}
