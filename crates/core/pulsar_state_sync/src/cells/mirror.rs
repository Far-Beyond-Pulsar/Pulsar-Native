//! The client's side: the segments it was sent.

use std::collections::VecDeque;

use rustc_hash::FxHashMap;
use std::sync::Arc;

use super::block;
use super::values::read_values;
use super::{Cell, Layout, Snapshot, HISTORY, SHARED, SLOTS, VALUES};
use crate::wire::{DecodeError, Reader};

/// Which datagrams arrived: the newest, and one bit for it and each of the 63
/// before it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ack {
    pub newest: u32,
    pub received: u64,
}

struct Segment {
    cell: Cell,
    /// When it was last heard of.
    tick: u32,
    /// The versions a block may build on, oldest first, by the low byte of
    /// their number. The last is the newest.
    versions: VecDeque<(u8, Snapshot)>,
}

/// A value an object says of itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Said<'a> {
    pub object: u32,
    pub field: u16,
    /// The newest one counts.
    pub tick: u32,
    /// Whether it stays known while the object is out of range: every player
    /// gets it, or this one alone.
    pub lasting: bool,
    pub bytes: &'a [u8],
}

fn say(
    block: &[u8],
    tick: u32,
    lasting: bool,
    value: &mut impl FnMut(Said<'_>),
) -> Result<(), DecodeError> {
    read_values(block, |object, field, bytes| {
        value(Said {
            object,
            field,
            tick,
            lasting,
            bytes,
        });
    })
}

/// What a client knows of the server's world.
pub struct Mirror {
    layout: Arc<Layout>,
    segments: FxHashMap<u32, Segment>,
    ack: Ack,
    /// Datagrams from before this tick are about another world.
    since: u32,
    values: Vec<f64>,
}

fn unzigzag(value: u64) -> Result<i32, DecodeError> {
    let value = u32::try_from(value).map_err(|_| DecodeError::Invalid)?;
    Ok((value >> 1) as i32 ^ -((value & 1) as i32))
}

impl Mirror {
    pub fn new(layout: Arc<Layout>) -> Self {
        Self {
            layout,
            segments: FxHashMap::default(),
            ack: Ack::default(),
            since: 0,
            values: Vec::new(),
        }
    }

    /// What to acknowledge; `None` before the first datagram.
    pub fn ack(&self) -> Option<Ack> {
        (self.ack.received != 0).then_some(self.ack)
    }

    /// Segments held.
    pub fn segments(&self) -> usize {
        self.segments.len()
    }

    /// Read a datagram: `state(id, tick, values)` is called for every object
    /// of every segment in it, and `value` for what objects say of
    /// themselves. A datagram that cannot be read to its end is
    /// not acknowledged; what came before the end still counts.
    pub fn read(
        &mut self,
        datagram: &[u8],
        mut state: impl FnMut(u32, u32, &[f64]),
        mut value: impl FnMut(Said<'_>),
    ) -> Result<(), DecodeError> {
        let mut head = Reader::new(datagram);
        let mut number = || u32::try_from(head.varint()?).map_err(|_| DecodeError::Invalid);
        let (tick, number) = (number()?, number()?);
        if tick < self.since {
            return Ok(());
        }
        let mut rest = head.rest();
        while !rest.is_empty() {
            let mut head = Reader::new(rest);
            let id = u32::try_from(head.varint()?).map_err(|_| DecodeError::Invalid)?;
            rest = if id < VALUES {
                self.read_block(id, head.rest(), tick, &mut state)?
            } else {
                let length = usize::try_from(head.varint()?).map_err(|_| DecodeError::TooLong)?;
                let block = head.take(length)?;
                say(block, tick, id >= SHARED, &mut value)?;
                head.rest()
            };
        }
        let ahead = number.wrapping_sub(self.ack.newest);
        if ahead < 1 << 31 {
            self.ack.received = self.ack.received.checked_shl(ahead).unwrap_or(0) | 1;
            self.ack.newest = number;
        }
        Ok(())
    }

    /// Read values that came by themselves
    /// ([`Parcel::Values`](super::Parcel::Values)), as [`Mirror::read`] does.
    pub fn read_values(
        &self,
        tick: u32,
        lasting: bool,
        bytes: &[u8],
        mut value: impl FnMut(Said<'_>),
    ) -> Result<(), DecodeError> {
        if tick < self.since {
            return Ok(());
        }
        say(bytes, tick, lasting, &mut value)
    }

    fn read_block<'a>(
        &mut self,
        id: u32,
        bytes: &'a [u8],
        tick: u32,
        state: &mut impl FnMut(u32, u32, &[f64]),
    ) -> Result<&'a [u8], DecodeError> {
        let mut head = Reader::new(bytes);
        let (version, age) = (head.u8()?, head.u8()?);
        let mut now;
        let segment = if age == 0 {
            let mut place = || unzigzag(head.varint()?);
            let cell = Cell([place()?, place()?, place()?]);
            now = Snapshot::empty(self.layout.lanes());
            let segment = self.segments.entry(id).or_insert_with(|| Segment {
                cell,
                tick,
                versions: VecDeque::new(),
            });
            segment.cell = cell;
            segment
        } else {
            let segment = self.segments.get_mut(&id).ok_or(DecodeError::Invalid)?;
            let base = version.wrapping_sub(age);
            let known = segment.versions.iter().position(|(v, _)| *v == base);
            // The server builds on ever newer versions.
            segment.versions.drain(..known.ok_or(DecodeError::Invalid)?);
            now = segment.versions[0].1.clone();
            segment
        };
        let rest = head.rest();
        let used = block::decode(&self.layout, rest, &mut now)?;
        segment.tick = tick;
        let size = self.layout.lanes();
        for (slot, &id) in now.ids.iter().enumerate().filter(|(_, &id)| id != 0) {
            let lanes = &now.lanes[slot * size..(slot + 1) * size];
            self.layout.values(segment.cell, lanes, &mut self.values);
            state(id, tick, &self.values);
        }
        segment.versions.retain(|(v, _)| *v != version);
        if segment.versions.len() == HISTORY as usize {
            segment.versions.pop_front();
        }
        segment.versions.push_back((version, now));
        Ok(&rest[used..])
    }

    /// The newest state of object `id`, if a segment here holds it.
    pub fn find(&mut self, id: u32) -> Option<(u32, &[f64])> {
        let size = self.layout.lanes();
        let holds = |segment: &Segment| {
            let now = &segment.versions.back()?.1;
            let slot = (0..SLOTS).find(|&slot| now.ids[slot] == id)?;
            Some((segment.tick, segment.cell, slot * size))
        };
        let (id, (tick, cell, at)) = self
            .segments
            .iter()
            .filter_map(|(&segment, held)| Some((segment, holds(held)?)))
            .max_by_key(|(_, (tick, ..))| *tick)?;
        let now = &self.segments[&id].versions.back()?.1;
        self.layout
            .values(cell, &now.lanes[at..at + size], &mut self.values);
        Some((tick, &self.values))
    }

    /// The server no longer tells this client about these segments, as of
    /// `tick`. One heard of since was subscribed to again.
    pub fn forget(&mut self, tick: u32, segments: &[u32]) {
        for id in segments {
            if self.segments.get(id).is_some_and(|s| s.tick < tick) {
                self.segments.remove(id);
            }
        }
    }

    /// Forget everything heard before `tick` (the level changed).
    pub fn forget_before(&mut self, tick: u32) {
        self.since = tick;
        self.segments.retain(|_, segment| segment.tick >= tick);
    }
}
