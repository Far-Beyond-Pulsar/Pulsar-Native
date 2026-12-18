//! Networking shared by the editor's shared-editing session and by games.
//!
//! * [`secure`]: the pre-shared-key handshake and the AEAD record layer.
//! * [`udp`]: authenticated datagrams with replay protection, and the
//!   [`udp::Datagrams`] socket seam.
//! * [`stream`]: framed TCP with a UDP lane and TCP fallback (the editor
//!   session's transport).
//!
//! Nothing here starts a thread or uses async: every type is polled by its
//! owner.

#![warn(missing_docs)]

pub mod secure;
pub mod stream;
pub mod udp;
