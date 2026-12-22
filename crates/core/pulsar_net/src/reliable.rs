//! A reliable, ordered message channel over lossy datagrams, with no I/O of
//! its own: the owner carries what [`Reliable::write`] produces and hands
//! what arrives to [`Reliable::read`].
//!
//! Segment: `ack (4) | chunks: (seq (4) | last (1) | len (2) | bytes)*`, big
//! endian. `ack` is the next chunk this end expects. A message longer than a
//! chunk is split; `last` ends it. A chunk is sent again until acknowledged.

use std::collections::{BTreeMap, VecDeque};

/// Largest message.
pub const MAX_MESSAGE: usize = 64 * 1024;
/// Bytes of one chunk.
const CHUNK: usize = 1000;
/// Chunks in flight, and how far ahead of the next expected one is kept.
const WINDOW: u32 = 64;
/// Most bytes waiting to be acknowledged before a peer counts as stuck.
pub const MAX_QUEUED: usize = 8 * 1024 * 1024;
/// How long an unacknowledged chunk waits before it is sent again.
const RESEND_US: u64 = 100_000;
const HEAD: usize = 4;
const CHUNK_HEAD: usize = 7;

struct Chunk {
    seq: u32,
    last: bool,
    data: Vec<u8>,
    sent_at: Option<u64>,
}

/// One end of the channel.
#[derive(Default)]
pub struct Reliable {
    next_seq: u32,
    unacked: VecDeque<Chunk>,
    queued: usize,
    expected: u32,
    ahead: BTreeMap<u32, (bool, Vec<u8>)>,
    partial: Vec<u8>,
    ack_owed: bool,
}

impl Reliable {
    /// Queue `message`. `false` when it is too long or the peer has stopped
    /// acknowledging (the connection is then useless: drop it).
    pub fn send(&mut self, message: &[u8]) -> bool {
        if message.len() > MAX_MESSAGE || self.queued + message.len() > MAX_QUEUED {
            return false;
        }
        let count = message.len().div_ceil(CHUNK).max(1);
        for index in 0..count {
            let data = message[index * CHUNK..message.len().min((index + 1) * CHUNK)].to_vec();
            self.queued += data.len();
            self.unacked.push_back(Chunk {
                seq: self.next_seq,
                last: index + 1 == count,
                data,
                sent_at: None,
            });
            self.next_seq = self.next_seq.wrapping_add(1);
        }
        true
    }

    /// Whether everything queued was acknowledged.
    pub fn idle(&self) -> bool {
        self.unacked.is_empty()
    }

    /// Whether there is nothing to say: all was acknowledged, both ways.
    pub fn is_quiet(&self) -> bool {
        self.unacked.is_empty() && !self.ack_owed
    }

    /// The next segment to put on the wire, at most `max` bytes, into `out`.
    /// Call until it returns `false`.
    pub fn write(&mut self, now_us: u64, max: usize, out: &mut Vec<u8>) -> bool {
        out.clear();
        out.extend_from_slice(&self.expected.to_be_bytes());
        for chunk in self.unacked.iter_mut().take(WINDOW as usize) {
            if chunk.sent_at.is_some_and(|at| now_us < at + RESEND_US) {
                continue;
            }
            if out.len() + CHUNK_HEAD + chunk.data.len() > max {
                break;
            }
            out.extend_from_slice(&chunk.seq.to_be_bytes());
            out.push(u8::from(chunk.last));
            out.extend_from_slice(&(chunk.data.len() as u16).to_be_bytes());
            out.extend_from_slice(&chunk.data);
            chunk.sent_at = Some(now_us);
        }
        let carries = out.len() > HEAD || self.ack_owed;
        self.ack_owed = false;
        carries
    }

    /// Feed a received segment; whole messages are appended to `messages` in
    /// the order they were sent. Anything malformed ends the reading.
    pub fn read(&mut self, segment: &[u8], messages: &mut Vec<Vec<u8>>) {
        let Some(ack) = segment.get(..HEAD) else {
            return;
        };
        let ack = u32::from_be_bytes([ack[0], ack[1], ack[2], ack[3]]);
        while self.unacked.front().is_some_and(|c| {
            c.sent_at.is_some() && ack.wrapping_sub(c.seq).wrapping_sub(1) < WINDOW
        }) {
            if let Some(chunk) = self.unacked.pop_front() {
                self.queued -= chunk.data.len();
            }
        }
        let mut rest = &segment[HEAD..];
        while rest.len() >= CHUNK_HEAD {
            let seq = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]);
            let last = rest[4] != 0;
            let len = u16::from_be_bytes([rest[5], rest[6]]) as usize;
            let Some(data) = rest.get(CHUNK_HEAD..CHUNK_HEAD + len) else {
                return;
            };
            rest = &rest[CHUNK_HEAD + len..];
            // An old chunk again means our acknowledgement was lost.
            self.ack_owed = true;
            if seq.wrapping_sub(self.expected) < WINDOW && len <= CHUNK {
                self.ahead.insert(seq, (last, data.to_vec()));
            }
        }
        while let Some((last, data)) = self.ahead.remove(&self.expected) {
            self.expected = self.expected.wrapping_add(1);
            if self.partial.len() + data.len() > MAX_MESSAGE {
                self.partial.clear();
                continue;
            }
            self.partial.extend_from_slice(&data);
            if last {
                messages.push(std::mem::take(&mut self.partial));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic loss, duplication and reordering.
    #[test]
    fn every_message_arrives_once_in_order_over_a_bad_link() {
        let (mut a, mut b) = (Reliable::default(), Reliable::default());
        let sent: Vec<Vec<u8>> = (0..300usize)
            .map(|i| vec![i as u8; (i * 37) % 2500])
            .collect();
        for message in &sent {
            assert!(a.send(message));
        }
        let mut got = Vec::new();
        let mut seed = 0x2545_F491u64;
        let mut roll = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % 100
        };
        let mut segment = Vec::new();
        let mut now = 0;
        let mut held: Option<Vec<u8>> = None;
        while (got.len() < sent.len() || !a.idle()) && now < 600_000_000 {
            now += 20_000;
            while a.write(now, 1100, &mut segment) {
                if roll() < 20 {
                    continue;
                }
                if roll() < 10 {
                    if let Some(late) = held.replace(segment.clone()) {
                        b.read(&late, &mut got);
                    }
                    continue;
                }
                b.read(&segment, &mut got);
                if roll() < 10 {
                    b.read(&segment, &mut got);
                }
            }
            while b.write(now, 1100, &mut segment) {
                if roll() >= 20 {
                    a.read(&segment, &mut Vec::new());
                }
            }
        }
        assert_eq!(got, sent);
        assert!(a.idle());
    }

    #[test]
    fn garbage_is_ignored_and_oversize_refused() {
        let mut channel = Reliable::default();
        let mut messages = Vec::new();
        for len in 0..40 {
            channel.read(&vec![0xFF; len], &mut messages);
        }
        assert!(messages.is_empty());
        assert!(!channel.send(&vec![0; MAX_MESSAGE + 1]));
    }
}
