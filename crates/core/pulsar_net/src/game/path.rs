//! What is known of the way to the other end: which datagrams arrived there,
//! and how long a round trip takes.
//!
//! Every datagram has a number. The other end says which came ([`Ack`]), with
//! what it sends anyway or, when it sends nothing, by itself. A datagram is
//! lost when three later ones came, or when a later one did and it had more
//! than enough time; one with nothing after it, when no answer comes at all.

use std::collections::VecDeque;

use super::congestion::Congestion;
use crate::reliable::Piece;

/// A datagram is lost when this many later ones arrived.
const OVERTAKEN: u64 = 3;
/// Round trip before one was measured.
const TRIP_US: f64 = 100_000.0;
/// How long the other end may take to answer what has to arrive.
const ANSWER_US: f64 = 50_000.0;
/// Datagrams remembered at most.
const MOST: usize = 4096;
/// The other end answers what may be lost this late at most.
pub(super) const LAZY_US: u64 = 100_000;
/// It answers at once after so many datagrams, before an [`Ack`] has no room
/// for them.
const MANY: u32 = 32;

/// Which datagrams came: the newest, one bit for it and each of the 63 before
/// it, and how long ago the newest came.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Ack {
    newest: u32,
    received: u64,
    waited_us: u32,
}

impl Ack {
    pub const BYTES: usize = 14;
    /// The unit in which it says how long the newest waited.
    const TICK_US: u32 = 100;

    pub fn to_bytes(self) -> [u8; Self::BYTES] {
        let mut bytes = [0; Self::BYTES];
        bytes[..4].copy_from_slice(&self.newest.to_be_bytes());
        bytes[4..12].copy_from_slice(&self.received.to_be_bytes());
        let waited = (self.waited_us / Self::TICK_US).min(u32::from(u16::MAX)) as u16;
        bytes[12..].copy_from_slice(&waited.to_be_bytes());
        bytes
    }

    pub fn from_bytes(bytes: [u8; Self::BYTES]) -> Self {
        let [a, b, c, d, received @ .., e, f] = bytes;
        Self {
            newest: u32::from_be_bytes([a, b, c, d]),
            received: u64::from_be_bytes(received),
            waited_us: u32::from(u16::from_be_bytes([e, f])) * Self::TICK_US,
        }
    }
}

/// What came, to tell the other end.
#[derive(Default)]
pub(super) struct Received {
    newest: u64,
    received: u64,
    newest_us: u64,
    /// When to say so at the latest; `None`: it was said.
    due_us: Option<u64>,
    unsaid: u32,
}

impl Received {
    /// Datagram `number` came. `soon`: the other end waits for the answer.
    pub fn note(&mut self, number: u64, soon: bool, now_us: u64) {
        if number > self.newest {
            let ahead = u32::try_from(number - self.newest).unwrap_or(u32::MAX);
            self.received = self.received.checked_shl(ahead).unwrap_or(0) | 1;
            self.newest = number;
            self.newest_us = now_us;
        } else if self.newest - number < 64 {
            self.received |= 1 << (self.newest - number);
        }
        self.unsaid += 1;
        let due = if soon || self.crowded() {
            now_us
        } else {
            now_us + LAZY_US
        };
        self.due_us = Some(self.due_us.map_or(due, |at| at.min(due)));
    }

    /// The answer, once it is due.
    pub fn take(&mut self, now_us: u64) -> Option<Ack> {
        self.due_us.take_if(|due| *due <= now_us)?;
        self.unsaid = 0;
        let waited = now_us.saturating_sub(self.newest_us);
        Some(Ack {
            newest: self.newest as u32,
            received: self.received,
            waited_us: u32::try_from(waited).unwrap_or(u32::MAX),
        })
    }

    /// Whether the answer cannot wait for the next flush.
    pub fn crowded(&self) -> bool {
        self.unsaid >= MANY
    }

    /// Whether [`Self::take`] has something to say.
    pub fn due(&self, now_us: u64) -> bool {
        self.due_us.is_some_and(|due| due <= now_us)
    }
}

/// A datagram on its way.
struct Flight {
    number: u64,
    at_us: u64,
    bytes: u16,
    /// What in it has to arrive.
    pieces: Vec<Piece>,
}

/// The datagrams on their way, and what became of the others.
pub(super) struct Path {
    flights: VecDeque<Flight>,
    /// Average round trip, and how much it varies.
    trip_us: Option<f64>,
    varies_us: f64,
    /// Times in a row that no answer came at all.
    silences: u32,
}

impl Path {
    pub fn new() -> Self {
        Self {
            flights: VecDeque::new(),
            trip_us: None,
            varies_us: TRIP_US / 2.0,
            silences: 0,
        }
    }

    /// How long a round trip takes.
    pub fn trip_us(&self) -> u64 {
        self.trip_us.unwrap_or(TRIP_US) as u64
    }

    pub fn sent(&mut self, number: u64, bytes: usize, pieces: Vec<Piece>, now_us: u64) {
        if self.flights.len() >= MOST {
            // Never one with something that has to arrive.
            if let Some(at) = self.flights.iter().position(|f| f.pieces.is_empty()) {
                self.flights.remove(at);
            }
        }
        self.flights.push_back(Flight {
            number,
            at_us: now_us,
            bytes: bytes as u16,
            pieces,
        });
    }

    /// The other end said what came. `settled` is told what became of each
    /// piece: it arrived, or it has to go again.
    pub fn answered(
        &mut self,
        ack: Ack,
        now_us: u64,
        congestion: &mut Congestion,
        mut settled: impl FnMut(Piece, bool),
    ) {
        let Some(last) = self.flights.back() else {
            return;
        };
        // The number in full: it is one that was sent, and not long ago.
        let behind = (last.number as u32).wrapping_sub(ack.newest);
        let Some(newest) = last.number.checked_sub(u64::from(behind)) else {
            return;
        };
        if let Ok(at) = self.flights.binary_search_by_key(&newest, |f| f.number) {
            let took = now_us.saturating_sub(self.flights[at].at_us);
            let took = took.saturating_sub(u64::from(ack.waited_us)).max(1);
            self.measured(took as f64);
            congestion.trip(took);
            self.silences = 0;
        }
        let patience = self.trip_us.unwrap_or(TRIP_US).max(20_000.0) * 1.25;
        self.flights.retain_mut(|flight| {
            let Some(age) = newest.checked_sub(flight.number) else {
                return true;
            };
            let came = age < 64 && ack.received >> age & 1 == 1;
            let waited = now_us.saturating_sub(flight.at_us + u64::from(ack.waited_us)) as f64;
            if !came && age < OVERTAKEN && waited < patience {
                return true;
            }
            if came {
                congestion.arrived(flight.bytes.into());
            } else {
                congestion.lost();
            }
            for piece in flight.pieces.drain(..) {
                settled(piece, came);
            }
            false
        });
        congestion.decide(now_us, self.trip_us());
    }

    fn measured(&mut self, took: f64) {
        match &mut self.trip_us {
            None => {
                self.trip_us = Some(took);
                self.varies_us = took / 2.0;
            }
            Some(trip) => {
                self.varies_us += ((*trip - took).abs() - self.varies_us) / 4.0;
                *trip += (took - *trip) / 8.0;
            }
        }
    }

    /// Give up what had no answer for too long. `again` is told what has to
    /// go again.
    pub fn overdue(
        &mut self,
        now_us: u64,
        congestion: &mut Congestion,
        mut again: impl FnMut(Piece),
    ) {
        let trip = self.trip_us.unwrap_or(TRIP_US);
        let wait = trip + (self.varies_us * 4.0).max(10_000.0) + ANSWER_US;
        let wait = (wait * f64::from(1u32 << self.silences.min(5))) as u64;
        let late = |flight: &Flight, wait| now_us >= flight.at_us + wait;
        let waits = |flight: &Flight| !flight.pieces.is_empty() && late(flight, wait);
        if self.flights.iter().any(waits) {
            self.silences += 1;
            for flight in self.flights.iter_mut().filter(|f| late(f, wait)) {
                flight.pieces.drain(..).for_each(&mut again);
            }
        }
        // The others count as lost once even a lazy answer would be here.
        let lazy = wait + LAZY_US;
        while self
            .flights
            .pop_front_if(|f| f.pieces.is_empty() && late(f, lazy))
            .is_some()
        {
            congestion.lost();
        }
        congestion.decide(now_us, self.trip_us());
    }
}
