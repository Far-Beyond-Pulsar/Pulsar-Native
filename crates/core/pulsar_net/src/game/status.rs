//! What a server says of itself to who has its address and has not joined.
//!
//! ```text
//! C -> S  6: nonce | zeros           ASK bytes
//! S -> C  7: nonce | status          at most MAX_STATUS bytes of status
//! ```
//!
//! The answer is always shorter than the question, so a host is of no use to
//! flood somebody else, and questions are limited by address and in all, apart
//! from handshakes. Nothing is sealed: anyone who can reach the port reads the
//! status, and it is only a hint of what a join would find. A host says nothing
//! until it is given something to say ([`super::Host::set_status`]).

use std::net::SocketAddr;

use ring::rand::{SecureRandom, SystemRandom};

use super::{drain, handshake_datagram, handshake_step};
use crate::secure::SecureError;
use crate::udp::Datagrams;

/// Most bytes of a status.
pub const MAX_STATUS: usize = 256;
/// Bytes of a question, after the step.
pub(super) const ASK: usize = 512;
pub(super) const NONCE: usize = 8;
/// A question with no answer is put again after this.
const AGAIN_US: u64 = 1_000_000;
// The answer is shorter than the question.
const _: () = assert!(NONCE + MAX_STATUS < ASK);

/// What a server answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    /// What it was given to say.
    pub status: Vec<u8>,
    /// Microseconds there and back, from the question last put.
    pub trip_us: u64,
}

/// A question to the server at an address, on its way.
pub struct Question {
    io: Box<dyn Datagrams>,
    server: SocketAddr,
    datagram: Vec<u8>,
    sent_us: Option<u64>,
}

impl Question {
    /// Ask `server` over `io`. [`Question::poll`] sends it and hears.
    pub fn new(io: Box<dyn Datagrams>, server: SocketAddr) -> Result<Self, SecureError> {
        let mut message = [0; ASK];
        SystemRandom::new()
            .fill(&mut message[..NONCE])
            .map_err(|_| SecureError::Entropy)?;
        Ok(Self {
            io,
            server,
            datagram: handshake_datagram(6, &message),
            sent_us: None,
        })
    }

    /// The answer, once it is here. How long to wait is the caller's.
    pub fn poll(&mut self, now_us: u64) -> Option<Answer> {
        if self.sent_us.is_none_or(|at| now_us >= at + AGAIN_US) {
            let _ = self.io.send_to(&self.datagram, self.server);
            self.sent_us = Some(now_us);
        }
        let (server, sent_us) = (self.server, self.sent_us?);
        let nonce = &self.datagram[self.datagram.len() - ASK..][..NONCE];
        let mut answer = None;
        drain(self.io.as_mut(), |_, datagram, from| {
            let Some((7, message)) = handshake_step(datagram) else {
                return;
            };
            if from != server || message.len() > NONCE + MAX_STATUS {
                return;
            }
            if let Some(status) = message.strip_prefix(nonce) {
                answer = Some(Answer {
                    status: status.to_vec(),
                    trip_us: now_us.saturating_sub(sent_us),
                });
            }
        });
        answer
    }
}
