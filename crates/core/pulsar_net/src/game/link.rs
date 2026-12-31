//! One established connection: what its datagrams carry.
//!
//! Datagram, once open: `head (1) | ack (14)? | body`. The head says what the
//! body is, and whether an [`Ack`] is before it.

use crate::clock;
use std::net::SocketAddr;

use super::congestion::Congestion;
use super::path::{Ack, Path, Received};
use super::{Channel, Event, Way, MAX_STATE, SEALED};
use crate::reliable::{Inbox, Outbox, Piece, HEAD};
use crate::secure::Established;
use crate::udp::{Datagrams, UdpLane};

/// Nothing but an answer; it gets none.
const QUIET: u8 = 0;
/// Nothing, but it wants an answer.
const PING: u8 = 1;
/// Pieces of the reliable channels: `(channel (1) | piece)*`.
const RELIABLE: u8 = 2;
const STATE: u8 = 3;
const LOOSE: u8 = 4;
/// Set in the head when an [`Ack`] follows it.
const ANSWERS: u8 = 0x80;

const KEEPALIVE_US: u64 = 500_000;
/// A datagram is not begun with less than this left to send.
const LEAST: usize = 256;

pub(super) struct Link {
    pub lane: UdpLane,
    pub addr: SocketAddr,
    pub binding: [u8; 32],
    outboxes: [Outbox; Channel::ALL.len()],
    inboxes: [Inbox; Channel::ALL.len()],
    path: Path,
    received: Received,
    congestion: Congestion,
    /// What may be sent now but is kept for the reliable channels, until it is
    /// enough for a datagram.
    kept: usize,
    /// What the reliable channels may send when nothing may be sent any more:
    /// half the rate since `floor_us`, one datagram at most. Loose messages
    /// wait for no allowance and can take all of it.
    floor: f64,
    floor_us: u64,
    /// The newest state datagram that came.
    newest_state: u64,
    pub heard_us: u64,
    spoke_us: u64,
    /// Bytes of the datagrams sent, without IP and UDP headers.
    pub sent_bytes: u64,
    /// The datagram being made, to use its memory again.
    datagram: Vec<u8>,
}

impl Link {
    pub fn new(established: &Established, addr: SocketAddr, now_us: u64) -> Self {
        Self {
            lane: UdpLane::with_late(&established.udp),
            addr,
            binding: established.binding,
            outboxes: Default::default(),
            inboxes: Default::default(),
            path: Path::new(),
            received: Received::default(),
            congestion: Congestion::new(now_us),
            kept: 0,
            floor: 0.0,
            floor_us: now_us,
            newest_state: 0,
            heard_us: now_us,
            spoke_us: now_us,
            sent_bytes: 0,
            datagram: Vec::new(),
        }
    }

    pub fn way(&self) -> Way {
        Way {
            trip_us: self.path.trip_us(),
            bytes_per_s: self.congestion.rate() as u64,
        }
    }

    /// How many bytes of state may be sent now.
    pub fn allowance(&mut self, now_us: u64) -> usize {
        self.congestion.allowance(now_us).saturating_sub(self.kept)
    }

    /// There was more state to send than that.
    pub fn held_back(&mut self) {
        self.congestion.held_back();
    }

    /// Bytes of reliable messages on `channel` that have not arrived yet.
    pub fn queued(&self, channel: Channel) -> usize {
        self.outboxes[channel as usize].queued()
    }

    /// Queue a reliable message. `false`: the peer has stopped answering.
    pub fn send(&mut self, channel: Channel, message: &[u8]) -> bool {
        self.outboxes[channel as usize].send(message)
    }

    /// Open one datagram of `peer`; what it carries goes to `events`.
    pub fn open(
        &mut self,
        io: &mut dyn Datagrams,
        datagram: &mut [u8],
        from: SocketAddr,
        now_us: u64,
        peer: u32,
        events: &mut Vec<Event>,
    ) {
        let Ok((number, plain)) = self.lane.unseal(datagram, from, clock::now()) else {
            return;
        };
        self.addr = self.lane.peer.unwrap_or(from);
        self.heard_us = now_us;
        let (head, mut body) = (plain[0], &plain[1..]);
        if head & ANSWERS != 0 {
            let Some((ack, rest)) = body.split_first_chunk() else {
                return;
            };
            body = rest;
            let outboxes = &mut self.outboxes;
            let settled = |piece: Piece, came: bool| settle(outboxes, piece, came);
            let ack = Ack::from_bytes(*ack);
            (self.path).answered(ack, now_us, &mut self.congestion, settled);
        }
        let kind = head & !ANSWERS;
        if kind != QUIET {
            let soon = matches!(kind, PING | RELIABLE);
            self.received.note(number, soon, now_us);
        }
        match kind {
            RELIABLE => {
                while let Some((&channel, piece)) = body.split_first() {
                    let Some(inbox) = self.inboxes.get_mut(usize::from(channel)) else {
                        break;
                    };
                    let message = |message| events.push(Event::Message(peer, message));
                    let Some(rest) = inbox.read(piece, message) else {
                        break;
                    };
                    body = rest;
                }
            }
            STATE if number > self.newest_state => {
                self.newest_state = number;
                events.push(Event::State(peer, body.to_vec()));
            }
            LOOSE => events.push(Event::Loose(peer, body.to_vec())),
            _ => {}
        }
        if self.received.crowded() {
            self.put(io, QUIET, &[], Vec::new(), now_us);
        }
    }

    /// Seal `body` and send it now, with an answer to what came if one is due.
    /// `pieces`: what in it has to arrive.
    fn put(
        &mut self,
        io: &mut dyn Datagrams,
        kind: u8,
        body: &[u8],
        pieces: Vec<Piece>,
        now_us: u64,
    ) {
        let ack = self.received.take(now_us).map(Ack::to_bytes);
        let head = kind | if ack.is_some() { ANSWERS } else { 0 };
        let ack: &[u8] = ack.as_ref().map_or(&[], |ack| ack);
        let mut datagram = std::mem::take(&mut self.datagram);
        let sealed = self.lane.seal_parts(&[&[head], ack, body], &mut datagram);
        if let Some(number) = sealed {
            // One that the system does not take is lost like any other.
            let _ = io.send_to(&datagram, self.addr);
            self.sent_bytes += datagram.len() as u64;
            let bytes = datagram.len() + io.headers();
            self.spoke_us = now_us;
            self.congestion.spend(bytes);
            if kind != QUIET {
                self.path.sent(number, bytes, pieces, now_us);
            }
        }
        self.datagram = datagram;
    }

    /// Send a state datagram (at most [`MAX_STATE`] bytes) now.
    pub fn send_state(&mut self, io: &mut dyn Datagrams, payload: &[u8], now_us: u64) {
        if payload.len() <= MAX_STATE {
            self.put(io, STATE, payload, Vec::new(), now_us);
        }
    }

    /// Send a message (at most [`MAX_STATE`] bytes) now, once.
    pub fn send_loose(&mut self, io: &mut dyn Datagrams, payload: &[u8], now_us: u64) {
        if payload.len() <= MAX_STATE {
            self.put(io, LOOSE, payload, Vec::new(), now_us);
        }
    }

    /// Send what is queued, repeats, answers and a sign of life. Queued
    /// messages take half of what may be sent at most: the rest is for state.
    pub fn flush(&mut self, io: &mut dyn Datagrams, now_us: u64) {
        let passed = now_us.saturating_sub(self.floor_us) as f64 / 1e6;
        self.floor_us = self.floor_us.max(now_us);
        let datagram = (io.room() + io.headers()) as f64;
        self.floor = (self.floor + passed * self.congestion.rate() / 2.0).min(datagram);
        let outboxes = &mut self.outboxes;
        let again = |piece: Piece| settle(outboxes, piece, false);
        self.path.overdue(now_us, &mut self.congestion, again);
        self.kept = if self.outboxes.iter().any(Outbox::waits) {
            self.send_pieces(io, now_us)
        } else {
            0
        };
        if self.received.due(now_us) {
            self.put(io, QUIET, &[], Vec::new(), now_us);
        }
        if now_us >= self.spoke_us + KEEPALIVE_US {
            self.put(io, PING, &[], Vec::new(), now_us);
        }
    }

    /// Returns what is left of their share while more waits.
    fn send_pieces(&mut self, io: &mut dyn Datagrams, now_us: u64) -> usize {
        let overhead = UdpLane::overhead() + io.headers();
        let most = io.room().saturating_sub(SEALED);
        let may = self.congestion.allowance(now_us);
        let mut may = may.min((may + self.kept) / 2).max(self.floor as usize);
        let mut body = Vec::with_capacity(most);
        while self.outboxes.iter().any(Outbox::waits) {
            if may < LEAST {
                self.congestion.held_back();
                return may;
            }
            let room = most.min(may - overhead);
            body.clear();
            let mut pieces = Vec::new();
            for channel in Channel::ALL {
                let outbox = &mut self.outboxes[channel as usize];
                while body.len() + 1 + HEAD < room {
                    body.push(channel as u8);
                    let left = room - body.len();
                    let Some(piece) = outbox.write(channel as u8, left, &mut body) else {
                        body.pop();
                        break;
                    };
                    pieces.push(piece);
                }
            }
            if pieces.is_empty() {
                break;
            }
            may = may.saturating_sub(body.len() + overhead);
            self.floor = (self.floor - (body.len() + overhead) as f64).max(0.0);
            self.put(io, RELIABLE, &body, pieces, now_us);
        }
        0
    }
}

fn settle(outboxes: &mut [Outbox], piece: Piece, came: bool) {
    let outbox = &mut outboxes[usize::from(piece.channel)];
    if came {
        outbox.arrived(piece);
    } else {
        outbox.lost(piece);
    }
}
