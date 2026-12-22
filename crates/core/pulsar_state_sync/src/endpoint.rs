//! One link: a sender and a receiver whose acknowledgements ride each
//! other's frames.

use std::sync::Arc;

use crate::sender::Select;
use crate::wire::{DecodeError, StateKey};
use crate::{Header, Schema, StateReceiver, StateSender};

pub struct Endpoint<K: StateKey> {
    pub tx: StateSender<K>,
    pub rx: StateReceiver<K>,
    ack_owed: bool,
}

impl<K: StateKey> Endpoint<K> {
    pub fn new(schema: Arc<Schema>) -> Self {
        Endpoint {
            tx: StateSender::new(schema.clone()),
            rx: StateReceiver::new(schema),
            ack_owed: false,
        }
    }

    /// Whether there is something to say at `now_us`: states due, or an acknowledgement owed.
    pub fn due(&self, now_us: u64) -> bool {
        self.ack_owed || self.tx.has_due(now_us)
    }

    /// An acknowledgement is owed to the peer.
    pub fn ack_owed(&self) -> bool {
        self.ack_owed
    }

    /// The next datagram, if there is something to say: pending states, or an
    /// acknowledgement owed for a frame that carried states.
    pub fn build(
        &mut self,
        ts_us: u64,
        max_bytes: usize,
        out: &mut Vec<u8>,
        allow: impl FnMut(&K) -> bool,
    ) -> bool {
        let ack = self.rx.ack();
        let sent = self
            .tx
            .build(ts_us, ack, self.ack_owed, max_bytes, out, allow);
        if sent {
            self.ack_owed = false;
        }
        sent
    }

    /// [`build`](Self::build) with interest and priority from a [`Select`].
    pub fn build_with(
        &mut self,
        ts_us: u64,
        max_bytes: usize,
        out: &mut Vec<u8>,
        sel: &mut dyn Select<K>,
    ) -> bool {
        let ack = self.rx.ack();
        let sent = self
            .tx
            .build_with(ts_us, ack, self.ack_owed, max_bytes, out, sel);
        if sent {
            self.ack_owed = false;
        }
        sent
    }

    /// Feed a received datagram: the peer's acknowledgement goes to the
    /// sender, its states to `sink`.
    pub fn receive(
        &mut self,
        bytes: &[u8],
        now_us: u64,
        sink: impl FnMut(&K, u64, &[f64]),
    ) -> Result<Header, DecodeError> {
        let h = self.rx.receive(bytes, now_us, sink)?;
        self.after(h);
        Ok(h)
    }

    /// [`receive`](Self::receive) with the server tick of each state.
    pub fn receive_ticked(
        &mut self,
        bytes: &[u8],
        now_us: u64,
        sink: impl FnMut(&K, u64, u32, &[f64]),
    ) -> Result<Header, DecodeError> {
        let h = self.rx.receive_ticked(bytes, now_us, sink)?;
        self.after(h);
        Ok(h)
    }

    fn after(&mut self, h: Header) {
        self.tx.on_ack(h.ack, h.ack_bits);
        if h.fresh && h.entries > 0 {
            self.ack_owed = true;
        }
    }
}
