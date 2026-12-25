//! Messages that all arrive, in the order they were sent, over datagrams that
//! may not. It does no I/O of its own: the owner puts [`Outbox::write`]'s
//! pieces into datagrams, says which arrived and which have to go again, and
//! hands what comes to [`Inbox::read`].
//!
//! The messages are one row of bytes, each after its length (4 bytes). A
//! piece is a part of it: `place (4) | length (2) | bytes`, big endian.

use std::collections::{BTreeMap, VecDeque};

/// Largest message.
pub const MAX_MESSAGE: usize = 64 * 1024;
/// Most bytes waiting to arrive before a peer counts as stuck.
pub const MAX_QUEUED: usize = 8 * 1024 * 1024;
/// Bytes on their way at once, and how far ahead of the next expected one is
/// kept.
const WINDOW: u64 = 256 * 1024;
/// Bytes of a piece that are not the messages'.
pub const HEAD: usize = 6;
const LENGTH: usize = 4;
/// Less than this is not worth a piece of its own while more waits.
const SMALL: usize = 64;

/// A part of a channel's bytes that is on its way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Piece {
    /// The owner's: which channel it is of.
    pub channel: u8,
    from: u64,
    to: u64,
}

/// Parts of a row, apart from each other: where each begins and ends.
#[derive(Default)]
struct Parts(BTreeMap<u64, u64>);

impl Parts {
    /// Add a part; it may overlap what is there.
    fn add(&mut self, mut from: u64, mut to: u64) {
        while let Some((&start, &end)) = self.0.range(..=to).next_back() {
            if end < from {
                break;
            }
            from = from.min(start);
            to = to.max(end);
            self.0.remove(&start);
        }
        self.0.insert(from, to);
    }

    /// Take a part, or its first `most` bytes.
    fn take_first(&mut self, most: u64) -> Option<(u64, u64)> {
        let (from, to) = self.0.pop_first()?;
        let end = to.min(from + most);
        if end < to {
            self.0.insert(end, to);
        }
        Some((from, end))
    }

    /// Leave out what is before `place`; the end of a part that begins there.
    fn take_up_to(&mut self, place: u64) -> Option<u64> {
        let mut reached = None;
        while let Some(first) = self.0.first_entry() {
            if *first.key() > place {
                break;
            }
            reached = reached.max(Some(first.remove()));
        }
        reached.filter(|end| *end > place)
    }
}

/// The sending end of a channel.
#[derive(Default)]
pub struct Outbox {
    /// The bytes from `base` on.
    bytes: VecDeque<u8>,
    /// Everything before has arrived.
    base: u64,
    /// Everything from here on was never sent.
    next: u64,
    /// What arrived after `base`.
    arrived: Parts,
    /// What has to go again.
    again: Parts,
}

impl Outbox {
    /// Queue `message`. `false` when it is too long or the peer has stopped
    /// answering (the connection is then useless: drop it).
    pub fn send(&mut self, message: &[u8]) -> bool {
        if message.len() > MAX_MESSAGE || self.bytes.len() + message.len() > MAX_QUEUED {
            return false;
        }
        self.bytes.extend((message.len() as u32).to_be_bytes());
        self.bytes.extend(message);
        true
    }

    /// Bytes that have not arrived yet.
    pub fn queued(&self) -> usize {
        self.bytes.len()
    }

    /// Whether everything queued has arrived.
    pub fn idle(&self) -> bool {
        self.bytes.is_empty()
    }

    /// Whether there is something to send now.
    pub fn waits(&self) -> bool {
        !self.again.0.is_empty() || self.fresh() > 0
    }

    /// Bytes that were never sent and may go.
    fn fresh(&self) -> u64 {
        (self.base + self.bytes.len() as u64).min(self.base + WINDOW) - self.next
    }

    /// Append the next piece to `out`, at most `max` bytes with its head.
    /// `None` when there is none, or no room worth using.
    pub fn write(&mut self, channel: u8, max: usize, out: &mut Vec<u8>) -> Option<Piece> {
        let most = max.saturating_sub(HEAD).min(usize::from(u16::MAX)) as u64;
        let waiting = match self.again.0.first_key_value() {
            Some((from, to)) => to - from,
            None => self.fresh(),
        };
        if waiting == 0 || most < waiting.min(SMALL as u64) {
            return None;
        }
        let (from, to) = self.again.take_first(most).unwrap_or_else(|| {
            let from = self.next;
            self.next += waiting.min(most);
            (from, self.next)
        });
        out.extend_from_slice(&(from as u32).to_be_bytes());
        out.extend_from_slice(&((to - from) as u16).to_be_bytes());
        let range = (from - self.base) as usize..(to - self.base) as usize;
        out.extend(self.bytes.range(range));
        Some(Piece { channel, from, to })
    }

    /// `piece` arrived.
    pub fn arrived(&mut self, piece: Piece) {
        self.arrived
            .add(piece.from.max(self.base), piece.to.max(self.base));
        if let Some(end) = self.arrived.take_up_to(self.base) {
            self.bytes.drain(..(end - self.base) as usize);
            self.base = end;
            // It arrived after all.
            if let Some(rest) = self.again.take_up_to(end) {
                self.again.add(end, rest);
            }
        }
    }

    /// `piece` has to go again.
    pub fn lost(&mut self, piece: Piece) {
        let from = piece.from.max(self.base);
        if from < piece.to {
            self.again.add(from, piece.to);
        }
    }
}

/// The receiving end of a channel.
#[derive(Default)]
pub struct Inbox {
    /// The bytes from `base` on, with gaps.
    bytes: VecDeque<u8>,
    base: u64,
    parts: Parts,
    /// Everything before is there.
    whole: u64,
}

impl Inbox {
    /// Read the piece at the start of `bytes`; messages that are complete go
    /// to `messages`, in the order they were sent. What comes after the piece,
    /// or `None` when it is none.
    pub fn read<'a>(
        &mut self,
        bytes: &'a [u8],
        mut messages: impl FnMut(Vec<u8>),
    ) -> Option<&'a [u8]> {
        let (head, rest) = bytes.split_first_chunk::<HEAD>()?;
        let place = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
        let length = usize::from(u16::from_be_bytes([head[4], head[5]]));
        let (data, rest) = rest.split_at_checked(length)?;
        // The place in full: it is not far from what is expected.
        let ahead = place.wrapping_sub(self.whole as u32) as i32;
        let from = self.whole.checked_add_signed(ahead.into())?;
        let to = from + length as u64;
        if to > self.whole + WINDOW {
            return None;
        }
        if to <= self.whole {
            return Some(rest);
        }
        let skipped = self.whole.saturating_sub(from) as usize;
        let from = from.max(self.whole);
        let (start, end) = ((from - self.base) as usize, (to - self.base) as usize);
        if self.bytes.len() < end {
            self.bytes.resize(end, 0);
        }
        for (to, byte) in self.bytes.range_mut(start..end).zip(&data[skipped..]) {
            *to = *byte;
        }
        self.parts.add(from, to);
        if let Some(end) = self.parts.take_up_to(self.whole) {
            self.whole = end;
            self.open(&mut messages)?;
        }
        Some(rest)
    }

    /// Take out the messages that are complete. `None`: a length that no
    /// message has.
    fn open(&mut self, messages: &mut impl FnMut(Vec<u8>)) -> Option<()> {
        loop {
            let there = (self.whole - self.base) as usize;
            if there < LENGTH {
                break;
            }
            let mut length = [0; LENGTH];
            for (to, byte) in length.iter_mut().zip(&self.bytes) {
                *to = *byte;
            }
            let length = u32::from_be_bytes(length) as usize;
            if length > MAX_MESSAGE {
                return None;
            }
            if there < LENGTH + length {
                break;
            }
            self.bytes.drain(..LENGTH);
            messages(self.bytes.drain(..length).collect());
            self.base += (LENGTH + length) as u64;
        }
        if self.bytes.is_empty() {
            self.bytes = VecDeque::new();
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::udp::tests::Rng;

    /// Loss, duplicates and disorder, always the same.
    #[test]
    fn every_message_arrives_once_in_order_over_a_bad_link() {
        let (mut out, mut inbox) = (Outbox::default(), Inbox::default());
        let sent: Vec<Vec<u8>> = (0..300usize)
            .map(|i| vec![i as u8; (i * 37) % 2500])
            .collect();
        for message in &sent {
            assert!(out.send(message));
        }
        let mut rng = Rng(0x2545_F491);
        let mut got = Vec::new();
        let mut held: Option<(Piece, Vec<u8>)> = None;
        let mut rounds = 0;
        while !out.idle() {
            rounds += 1;
            assert!(rounds < 10_000);
            let mut bytes = Vec::new();
            let Some(piece) = out.write(0, 300 + (rng.next() % 900) as usize, &mut bytes) else {
                let (piece, bytes) = held.take().expect("something is on its way");
                assert_eq!(inbox.read(&bytes, |m| got.push(m)), Some(&[][..]));
                out.arrived(piece);
                continue;
            };
            if rng.pct(20) {
                out.lost(piece);
                continue;
            }
            let (piece, bytes) = if rng.pct(30) {
                match held.replace((piece, bytes)) {
                    Some(late) => late,
                    None => continue,
                }
            } else {
                (piece, bytes)
            };
            assert_eq!(inbox.read(&bytes, |m| got.push(m)), Some(&[][..]));
            if rng.pct(10) {
                // It came, but was taken for lost.
                out.lost(piece);
                continue;
            }
            out.arrived(piece);
        }
        assert_eq!(got, sent);
        assert!(inbox.bytes.is_empty() && !out.waits());
    }

    #[test]
    fn small_messages_travel_together_and_large_ones_in_parts() {
        let mut out = Outbox::default();
        for i in 0..10u8 {
            assert!(out.send(&[i; 20]));
        }
        assert!(out.send(&[9; 3000]));
        let mut inbox = Inbox::default();
        let mut got = Vec::new();
        let mut pieces = 0;
        let mut bytes = Vec::new();
        while let Some(_piece) = out.write(0, 1100, &mut bytes) {
            assert!(bytes.len() <= 1100);
            inbox.read(&bytes, |m| got.push(m.len())).expect("a piece");
            bytes.clear();
            pieces += 1;
        }
        assert_eq!(pieces, 3);
        assert_eq!(got, [[20; 10].as_slice(), &[3000]].concat());
    }

    #[test]
    fn garbage_is_refused_and_so_is_what_is_too_long() {
        let mut inbox = Inbox::default();
        let mut rng = Rng(7);
        for length in 0..200 {
            let bytes: Vec<u8> = (0..length).map(|_| rng.next() as u8).collect();
            inbox.read(&bytes, |_| ());
            assert!(inbox.bytes.len() as u64 <= WINDOW + MAX_MESSAGE as u64);
        }
        assert!(!Outbox::default().send(&vec![0; MAX_MESSAGE + 1]));
        // A length no message has.
        let huge = [0, 0, 0, 0, 0, 4, 0xFF, 0xFF, 0xFF, 0xFF];
        assert_eq!(Inbox::default().read(&huge, |_| ()), None);
        // A place that wraps goes on.
        let mut out = Outbox {
            base: u64::from(u32::MAX) - 10,
            next: u64::from(u32::MAX) - 10,
            ..Outbox::default()
        };
        let mut inbox = Inbox {
            base: out.base,
            whole: out.base,
            ..Inbox::default()
        };
        assert!(out.send(&[5; 100]));
        let (mut bytes, mut got) = (Vec::new(), Vec::new());
        while out.write(0, 80, &mut bytes).is_some() {
            inbox.read(&bytes, |m| got.push(m)).expect("a piece");
            bytes.clear();
        }
        assert_eq!(got, [vec![5; 100]]);
    }
}
