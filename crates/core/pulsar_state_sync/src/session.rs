//! One peer's whole replication state: several *groups* of numeric lanes (each
//! with its own schema, quantisation and reliability class), byte-string
//! fields, interest, a per-peer bandwidth budget, the server tick and the
//! input stream of client-side prediction, in one datagram stream.
//!
//! # Datagram
//!
//! `0xA3 | input_ack | inputs | n | (group id, len, frame)*` where each frame
//! is a `StateSender` frame (group id 0..=253) or a `FieldSender` frame (id
//! 254). Each group keeps its own sequence numbers and acknowledgements, so a
//! group is exactly the single-schema protocol of [`Endpoint`], and a lost
//! datagram is repaired per group by redundancy, never by a retransmit queue.
//!
//! # Per-property policy
//!
//! A *property* is a group: the lanes that share a reliability class and
//! quantisation.
//!
//! * `Reliable`: the newest value is resent (every `resend_us`) until the peer
//!   acknowledges it. Health, ammo, team, anything whose last value must land.
//! * `Lossy { max_sends, refresh_us }`: the value is put in at most
//!   `max_sends` frames, then left alone, and sent again only every
//!   `refresh_us` (a refresh bounds how long a lost value stays missing). A
//!   transform changing every tick costs one send per change and no resend
//!   traffic; a transform at rest costs one refresh a second.
//! * Quantisation is per lane (`Lane::step`), so a coarse step is a cheap field.
//! * Fields (non-numeric) are reliable and delta coded.
//!
//! # Budget
//!
//! Each peer has a token bucket: `rate_bytes_per_s` refill, `burst_bytes`
//! capacity. A datagram is built within `min(mtu, tokens)`, and its real size
//! is charged. Hence in any window `w` the peer is sent at most
//! `burst + rate * w` bytes, however much is pending. Inside a datagram the
//! groups are served in order, each leaving `min_share` of the datagram to
//! those after it; inside a group entities go by accumulated priority
//! (distance weight times group weight, growing while left out).

use std::sync::Arc;

use crate::fields::{FieldReceiver, FieldSender, FieldStats};
use crate::interest::{Change, InterestMap, PeerId, PeerInterest, Viewer};
use crate::predict::{MAX_INPUTS_OUT, MAX_INPUT_BYTES};
use crate::sender::Select;
use crate::wire::{put_varint, varint_len, DecodeError, Reader, StateKey};
use crate::{Endpoint, Header, Schema};

pub const KIND_SESSION: u8 = 0xA3;
const FIELDS_ID: u8 = 254;
/// Most groups a session may have.
pub const MAX_GROUPS: usize = 8;
const MAX_INBOX: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reliability {
    Reliable,
    Lossy { max_sends: u32, refresh_us: u64 },
}

#[derive(Clone)]
pub struct GroupSpec {
    pub name: &'static str,
    pub schema: Arc<Schema>,
    pub reliability: Reliability,
    pub resend_us: u64,
    /// Priority multiplier of every entity in this group.
    pub weight: f32,
    /// Fraction of a datagram kept for the groups after this one.
    pub min_share: f32,
}

impl GroupSpec {
    pub fn new(name: &'static str, schema: Arc<Schema>, reliability: Reliability) -> Self {
        GroupSpec {
            name,
            schema,
            reliability,
            resend_us: 60_000,
            weight: 1.0,
            min_share: 0.0,
        }
    }
}

#[derive(Clone)]
pub struct SessionConfig {
    pub groups: Vec<GroupSpec>,
    /// Carry byte-string fields (`Session::set_field`).
    pub fields: bool,
    /// Largest datagram.
    pub mtu: usize,
    pub rate_bytes_per_s: u64,
    pub burst_bytes: u64,
    pub peer: PeerId,
    /// With a viewer, only relevant entities are sent.
    pub viewer: Option<Viewer>,
    /// Resend unacknowledged inputs this often.
    pub input_resend_us: u64,
}

impl SessionConfig {
    pub fn new(groups: Vec<GroupSpec>) -> Self {
        SessionConfig {
            groups,
            fields: false,
            mtu: 1200,
            rate_bytes_per_s: 128 * 1024,
            burst_bytes: 4096,
            peer: 0,
            viewer: None,
            input_resend_us: 50_000,
        }
    }
}

struct Bucket {
    rate: f64,
    burst: f64,
    tokens: f64,
    last: u64,
}

impl Bucket {
    fn refill(&mut self, now: u64) {
        let dt = now.saturating_sub(self.last) as f64 / 1e6;
        self.last = self.last.max(now);
        self.tokens = (self.tokens + dt * self.rate).min(self.burst);
    }
}

struct PeerSel<'a, K: StateKey> {
    interest: Option<&'a PeerInterest<K>>,
    weight: f32,
}

impl<K: StateKey> Select<K> for PeerSel<'_, K> {
    fn allow(&mut self, key: &K) -> bool {
        self.interest.is_none_or(|i| i.relevant(key))
    }
    fn weight(&mut self, key: &K) -> f32 {
        self.interest.map_or(1.0, |i| i.weight(key)) * self.weight
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SessionStats {
    pub datagrams: u64,
    pub bytes: u64,
    pub budget_limited: u64,
    pub malformed: u64,
    pub inputs_in: u64,
}

pub struct Session<K: StateKey> {
    cfg: SessionConfig,
    groups: Vec<Endpoint<K>>,
    fields_tx: Option<FieldSender<K>>,
    fields_rx: FieldReceiver<K>,
    fields_ack_owed: bool,
    interest: Option<PeerInterest<K>>,
    bucket: Bucket,
    tick: u32,
    // Inputs: client side (out), server side (in).
    inputs_out: std::collections::VecDeque<(u32, Vec<u8>)>,
    inputs_sent_at: u64,
    inputs_dirty: bool,
    inbox: std::collections::BTreeMap<u32, Vec<u8>>,
    processed: u32,
    peer_input_ack: u32,
    dg_input_ack: u32,
    ack_dirty: bool,
    stats: SessionStats,
    bufs: Vec<Vec<u8>>,
}

impl<K: StateKey> Session<K> {
    pub fn new(cfg: SessionConfig) -> Self {
        assert!(
            !cfg.groups.is_empty() && cfg.groups.len() <= MAX_GROUPS,
            "1..=8 groups"
        );
        let mut groups = Vec::new();
        for g in &cfg.groups {
            let mut e = Endpoint::new(g.schema.clone());
            e.tx.resend_us = g.resend_us;
            if let Reliability::Lossy {
                max_sends,
                refresh_us,
            } = g.reliability
            {
                e.tx.max_sends = max_sends.max(1);
                e.tx.refresh_us = refresh_us;
            }
            groups.push(e);
        }
        let interest = cfg.viewer.map(|v| PeerInterest::new(cfg.peer, v));
        Session {
            bucket: Bucket {
                rate: cfg.rate_bytes_per_s as f64,
                burst: cfg.burst_bytes as f64,
                tokens: cfg.burst_bytes as f64,
                last: 0,
            },
            fields_tx: cfg.fields.then(FieldSender::new),
            fields_rx: FieldReceiver::new(),
            fields_ack_owed: false,
            cfg,
            groups,
            interest,
            tick: 0,
            inputs_out: Default::default(),
            inputs_sent_at: 0,
            inputs_dirty: false,
            inbox: Default::default(),
            processed: 0,
            peer_input_ack: 0,
            dg_input_ack: 0,
            ack_dirty: false,
            stats: SessionStats::default(),
            bufs: Vec::new(),
        }
    }

    pub fn stats(&self) -> SessionStats {
        self.stats
    }
    pub fn group(&self, g: usize) -> &Endpoint<K> {
        &self.groups[g]
    }
    pub fn group_mut(&mut self, g: usize) -> &mut Endpoint<K> {
        &mut self.groups[g]
    }
    pub fn field_stats(&self) -> Option<FieldStats> {
        self.fields_tx.as_ref().map(|f| f.stats())
    }
    pub fn field_value(&self, key: &K, field: u8) -> Option<&[u8]> {
        self.fields_rx.value(key, field)
    }
    pub fn interest(&self) -> Option<&PeerInterest<K>> {
        self.interest.as_ref()
    }
    pub fn interest_mut(&mut self) -> Option<&mut PeerInterest<K>> {
        self.interest.as_mut()
    }
    pub fn set_viewer_pos(&mut self, pos: [f32; 3]) {
        if let Some(i) = self.interest.as_mut() {
            i.viewer.pos = pos;
        }
    }
    pub fn tokens(&self) -> f64 {
        self.bucket.tokens
    }
    pub fn set_rate(&mut self, bytes_per_s: u64, burst: u64) {
        self.bucket.rate = bytes_per_s as f64;
        self.bucket.burst = burst as f64;
        self.bucket.tokens = self.bucket.tokens.min(self.bucket.burst);
    }

    /// The server tick later `set`s are stamped with.
    pub fn set_tick(&mut self, tick: u32) {
        self.tick = tick;
        for g in &mut self.groups {
            g.tx.set_tick(tick);
        }
    }

    fn is_relevant(&self, key: &K) -> bool {
        self.interest.as_ref().is_none_or(|i| i.relevant(key))
    }

    /// Set the numeric state of `key` in `group`.
    pub fn set(&mut self, group: usize, key: &K, values: &[f64]) {
        let relevant = self.is_relevant(key);
        let g = &mut self.groups[group];
        g.tx.set(key, values);
        if !relevant {
            g.tx.park(key);
        }
    }

    /// Set a byte-string field of `key` (needs `SessionConfig::fields`).
    pub fn set_field(&mut self, key: &K, field: u8, value: &[u8]) {
        let relevant = self.is_relevant(key);
        if let Some(f) = self.fields_tx.as_mut() {
            f.set(key, field, value);
            if !relevant {
                f.park(key);
            }
        }
    }

    /// Stop replicating `key` everywhere.
    pub fn remove(&mut self, key: &K) {
        for g in &mut self.groups {
            g.tx.remove(key);
        }
        if let Some(f) = self.fields_tx.as_mut() {
            f.remove(key);
        }
        self.fields_rx.forget(key);
    }

    /// Re-evaluate interest against `map`; parked and resumed entities follow.
    /// Returns the entered/left changes (tell the peer about leavers).
    pub fn update_interest(&mut self, map: &InterestMap<K>) -> Vec<Change<K>> {
        let Some(i) = self.interest.as_mut() else {
            return Vec::new();
        };
        let changes = i.update(map);
        self.apply_changes(&changes);
        changes
    }

    /// Park and resume entities as `changes` (from a [`PeerInterest`] commit) say.
    pub fn apply_changes(&mut self, changes: &[Change<K>]) {
        for c in changes {
            for g in &mut self.groups {
                if c.entered {
                    g.tx.resume(&c.key);
                } else {
                    g.tx.park(&c.key);
                }
            }
            if let Some(f) = self.fields_tx.as_mut() {
                if c.entered {
                    f.resume(&c.key);
                } else {
                    f.park(&c.key);
                }
            }
        }
    }

    // ---- inputs ----

    /// Client: queue an input for the server (kept, and resent in every
    /// datagram, until the server acknowledges it).
    pub fn push_input(&mut self, tick: u32, bytes: &[u8]) {
        let b = &bytes[..bytes.len().min(MAX_INPUT_BYTES)];
        self.inputs_out.push_back((tick, b.to_vec()));
        while self.inputs_out.len() > MAX_INPUTS_OUT {
            self.inputs_out.pop_front();
        }
        self.inputs_dirty = true;
    }

    /// Server: inputs received since the last call, in tick order, each once.
    /// Taking them is "applying them": their newest tick becomes the
    /// `input_ack` the client reconciles against.
    pub fn take_inputs(&mut self) -> Vec<(u32, Vec<u8>)> {
        let v: Vec<_> = std::mem::take(&mut self.inbox).into_iter().collect();
        if let Some((t, _)) = v.last() {
            self.processed = self.processed.max(*t);
            self.ack_dirty = true;
        }
        v
    }

    /// Server: the newest input tick applied. Client: the newest the server reported.
    pub fn input_ack(&self) -> u32 {
        self.processed.max(self.peer_input_ack)
    }

    /// The input acknowledgement carried by the datagram most recently received
    /// (the one to reconcile that datagram's states against: the states in it
    /// were set after the server applied exactly the inputs up to this tick).
    pub fn last_datagram_input_ack(&self) -> u32 {
        self.dg_input_ack
    }

    /// The newest input tick the server has told us it applied.
    pub fn peer_input_ack(&self) -> u32 {
        self.peer_input_ack
    }

    // ---- datagrams ----

    /// Whether something is waiting that a datagram could carry.
    pub fn has_work(&self, now_us: u64) -> bool {
        self.ack_dirty
            || self.groups.iter().any(|g| g.due(now_us))
            || self.fields_ack_owed
            || self.fields_tx.as_ref().is_some_and(|f| f.has_due(now_us))
            || (!self.inputs_out.is_empty()
                && (self.inputs_dirty || now_us >= self.inputs_sent_at + self.cfg.input_resend_us))
    }

    /// The next datagram within the peer's budget, or `false`.
    pub fn build(&mut self, now_us: u64, out: &mut Vec<u8>) -> bool {
        out.clear();
        self.bucket.refill(now_us);
        let cap = self.cfg.mtu.min(self.bucket.tokens as usize);
        if cap < 32 {
            if self.has_work(now_us) {
                self.stats.budget_limited += 1;
            }
            return false;
        }
        // Inputs go first, at most a quarter of the datagram, newest kept.
        let send_inputs = !self.inputs_out.is_empty()
            && (self.inputs_dirty || now_us >= self.inputs_sent_at + self.cfg.input_resend_us);
        let mut inputs: Vec<&(u32, Vec<u8>)> = Vec::new();
        let mut input_bytes = 0usize;
        if send_inputs {
            for it in self.inputs_out.iter().rev() {
                let c = 5 + 2 + it.1.len();
                if input_bytes + c > cap / 4 {
                    break;
                }
                input_bytes += c;
                inputs.push(it);
            }
            inputs.reverse();
        }
        let head = 1 + 5 + 3 + input_bytes + 2;
        let mut remaining = cap.saturating_sub(head);
        let ng = self.groups.len() + usize::from(self.fields_tx.is_some());
        let mut frames: Vec<(u8, usize)> = Vec::new();
        while self.bufs.len() < ng {
            self.bufs.push(Vec::new());
        }
        let interest = self.interest.as_ref();
        for gix in 0..ng {
            let is_fields = gix == self.groups.len();
            let (spec_weight, min_share) = if is_fields {
                (1.0, 0.0)
            } else {
                (self.cfg.groups[gix].weight, self.cfg.groups[gix].min_share)
            };
            let later: f32 = (gix + 1..self.cfg.groups.len())
                .map(|j| self.cfg.groups[j].min_share)
                .sum();
            let reserve = (later * cap as f32) as usize;
            let _ = min_share;
            let limit = remaining.saturating_sub(reserve + 4);
            if limit < 16 {
                continue;
            }
            let mut sel = PeerSel {
                interest,
                weight: spec_weight,
            };
            let buf = &mut self.bufs[gix];
            let sent = if is_fields {
                let f = self.fields_tx.as_mut().expect("fields group");
                let ack = self.fields_rx.ack();
                let s = f.build_with(now_us, ack, self.fields_ack_owed, limit, buf, &mut sel);
                if s {
                    self.fields_ack_owed = false;
                }
                s
            } else {
                self.groups[gix].build_with(now_us, limit, buf, &mut sel)
            };
            if sent {
                let id = if is_fields { FIELDS_ID } else { gix as u8 };
                remaining = remaining.saturating_sub(buf.len() + 1 + varint_len(buf.len() as u64));
                frames.push((id, gix));
            }
        }
        if frames.is_empty() && !send_inputs && !self.ack_dirty {
            return false;
        }
        out.push(KIND_SESSION);
        put_varint(out, u64::from(self.input_ack()));
        put_varint(out, inputs.len() as u64);
        for (t, b) in &inputs {
            put_varint(out, u64::from(*t));
            put_varint(out, b.len() as u64);
            out.extend_from_slice(b);
        }
        put_varint(out, frames.len() as u64);
        for (id, gix) in &frames {
            out.push(*id);
            put_varint(out, self.bufs[*gix].len() as u64);
            out.extend_from_slice(&self.bufs[*gix]);
        }
        debug_assert!(
            out.len() <= cap,
            "datagram {} over its budget {}",
            out.len(),
            cap
        );
        if send_inputs {
            self.inputs_dirty = false;
            self.inputs_sent_at = now_us;
        }
        self.ack_dirty = false;
        self.bucket.tokens -= out.len() as f64;
        self.stats.datagrams += 1;
        self.stats.bytes += out.len() as u64;
        true
    }

    /// Feed a received datagram. `on_state(group, key, local_time_us, tick, lanes)`
    /// per numeric state advanced, `on_field(key, field, bytes)` per field.
    /// Never panics on any input.
    pub fn receive(
        &mut self,
        bytes: &[u8],
        now_us: u64,
        mut on_state: impl FnMut(usize, &K, u64, u32, &[f64]),
        mut on_field: impl FnMut(&K, u8, &[u8]),
    ) -> Result<(), DecodeError> {
        let r = self.receive_inner(bytes, now_us, &mut on_state, &mut on_field);
        if r.is_err() {
            self.stats.malformed += 1;
        }
        r
    }

    fn receive_inner(
        &mut self,
        bytes: &[u8],
        now_us: u64,
        on_state: &mut impl FnMut(usize, &K, u64, u32, &[f64]),
        on_field: &mut impl FnMut(&K, u8, &[u8]),
    ) -> Result<(), DecodeError> {
        let mut r = Reader::new(bytes);
        if r.u8()? != KIND_SESSION {
            return Err(DecodeError::BadKind);
        }
        let ack = u32::try_from(r.varint()?).map_err(|_| DecodeError::Invalid)?;
        let nin = r.varint()? as usize;
        if nin > MAX_INPUTS_OUT * 2 {
            return Err(DecodeError::TooLong);
        }
        let mut ins = Vec::with_capacity(nin);
        for _ in 0..nin {
            let t = u32::try_from(r.varint()?).map_err(|_| DecodeError::Invalid)?;
            let n = r.varint()? as usize;
            if n > MAX_INPUT_BYTES {
                return Err(DecodeError::TooLong);
            }
            ins.push((t, r.take(n)?));
        }
        let ng = r.varint()? as usize;
        if ng > MAX_GROUPS + 1 {
            return Err(DecodeError::TooLong);
        }
        let mut frames = Vec::with_capacity(ng);
        for _ in 0..ng {
            let id = r.u8()?;
            let n = r.varint()? as usize;
            frames.push((id, r.take(n)?));
        }
        if !r.is_done() {
            return Err(DecodeError::Invalid);
        }
        // The structure is sound: apply.
        self.dg_input_ack = ack;
        if ack > self.peer_input_ack {
            self.peer_input_ack = ack;
        }
        while self
            .inputs_out
            .front()
            .is_some_and(|(t, _)| *t <= self.peer_input_ack)
        {
            self.inputs_out.pop_front();
        }
        for (t, b) in ins {
            if t > self.processed && !self.inbox.contains_key(&t) && self.inbox.len() < MAX_INBOX {
                self.inbox.insert(t, b.to_vec());
                self.stats.inputs_in += 1;
            }
        }
        for (id, f) in frames {
            if id == FIELDS_ID {
                let Some(tx) = self.fields_tx.as_mut() else {
                    continue;
                };
                match self.fields_rx.receive(f, &mut *on_field) {
                    Ok((fresh, a, b, n)) => {
                        tx.on_ack(a, b);
                        if fresh && n > 0 {
                            self.fields_ack_owed = true;
                        }
                    }
                    Err(_) => self.stats.malformed += 1,
                }
            } else if let Some(g) = self.groups.get_mut(id as usize) {
                let gix = id as usize;
                if g.receive_ticked(f, now_us, |k, t, tick, v| on_state(gix, k, t, tick, v))
                    .is_err()
                {
                    self.stats.malformed += 1;
                }
            }
        }
        Ok(())
    }

    /// Header of the newest frame of group `g` (diagnostics): its ack state.
    pub fn group_ack(&self, g: usize) -> (u32, u32) {
        self.groups[g].rx.ack()
    }
}

#[allow(dead_code)]
fn _h(_: Header) {}

impl<K: StateKey> Session<K> {
    /// The peer's interest, replaced after a parallel evaluation.
    pub fn commit_interest(
        &mut self,
        cands: Vec<(K, crate::interest::Candidate)>,
    ) -> Vec<Change<K>> {
        let Some(i) = self.interest.as_mut() else {
            return Vec::new();
        };
        let changes = i.commit(cands);
        self.apply_changes(&changes);
        changes
    }

    /// Set every state of a snapshot buffer in `group` (what changed since
    /// the last capture), stamping each with its own tick.
    pub fn set_snapshot(&mut self, group: usize, snap: &crate::shared::SnapshotBuf<K>) {
        let saved = self.tick;
        for (k, tick, lanes) in snap.iter() {
            self.groups[group].tx.set_tick(tick);
            self.set(group, k, lanes);
        }
        self.groups[group].tx.set_tick(saved);
    }
}
