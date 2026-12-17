//! TCP for a shared editing session: length-prefixed frames on non-blocking
//! sockets, polled from the editor's tick (no thread, no async).
//!
//! A frame is `u32` length, one lane byte, then the protocol bytes. A peer
//! that declares a frame over [`MAX_FRAME`] is dropped. The stream is not
//! encrypted: use it on a trusted network or inside a VPN; the join token
//! keeps strangers out, nothing more.

use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::time::Duration;

use collab::host::ConnId;
use collab::Lane;

use super::{ClientWire, HostWire};

/// Largest payload accepted from a peer.
pub const MAX_FRAME: usize = 4 << 20;
/// Most unsent bytes kept for a peer that does not read.
const MAX_OUTBOX: usize = 32 << 20;

struct Conn {
    stream: TcpStream,
    inbox: Vec<u8>,
    outbox: VecDeque<u8>,
    open: bool,
}

impl Conn {
    fn new(stream: TcpStream) -> io::Result<Self> {
        stream.set_nonblocking(true)?;
        let _ = stream.set_nodelay(true);
        Ok(Conn { stream, inbox: Vec::new(), outbox: VecDeque::new(), open: true })
    }

    fn queue(&mut self, lane: Lane, bytes: &[u8]) {
        if !self.open || bytes.len() > MAX_FRAME {
            return;
        }
        if self.outbox.len() + bytes.len() > MAX_OUTBOX {
            // A peer that does not read is dropped, not buffered without end.
            self.open = false;
            return;
        }
        self.outbox.extend((bytes.len() as u32).to_le_bytes());
        self.outbox.push_back(if lane == Lane::Reliable { 0 } else { 1 });
        self.outbox.extend(bytes);
        self.flush();
    }

    fn flush(&mut self) {
        while !self.outbox.is_empty() && self.open {
            let (a, _) = self.outbox.as_slices();
            match self.stream.write(a) {
                Ok(0) => self.open = false,
                Ok(n) => {
                    self.outbox.drain(..n);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => self.open = false,
            }
        }
    }

    /// Read what is there and split it into frames.
    fn read_frames(&mut self, out: &mut Vec<Vec<u8>>) {
        self.flush();
        let mut buf = [0u8; 16 * 1024];
        while self.open {
            match self.stream.read(&mut buf) {
                Ok(0) => self.open = false,
                Ok(n) => {
                    self.inbox.extend_from_slice(&buf[..n]);
                    if self.inbox.len() > MAX_FRAME * 2 {
                        // Bounded by the loop below draining whole frames; this
                        // only trips when a peer floods faster than we parse.
                        self.parse(out);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => self.open = false,
            }
        }
        self.parse(out);
    }

    fn parse(&mut self, out: &mut Vec<Vec<u8>>) {
        let mut at = 0;
        while self.inbox.len() - at >= 5 {
            let len = u32::from_le_bytes(self.inbox[at..at + 4].try_into().expect("four bytes")) as usize;
            if len > MAX_FRAME {
                self.open = false;
                self.inbox.clear();
                return;
            }
            if self.inbox.len() - at - 5 < len {
                break;
            }
            out.push(self.inbox[at + 5..at + 5 + len].to_vec());
            at += 5 + len;
        }
        self.inbox.drain(..at);
    }
}

/// A guest's connection to the host.
pub struct TcpClientWire {
    conn: Conn,
}

/// Connect to a host. Fails after `timeout`.
pub fn connect(addr: &str, timeout: Duration) -> io::Result<TcpClientWire> {
    let sock: SocketAddr = addr
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no address"))?;
    let stream = TcpStream::connect_timeout(&sock, timeout)?;
    Ok(TcpClientWire { conn: Conn::new(stream)? })
}

impl ClientWire for TcpClientWire {
    fn send(&mut self, lane: Lane, bytes: &[u8]) {
        self.conn.queue(lane, bytes);
    }
    fn recv(&mut self, out: &mut Vec<Vec<u8>>) {
        self.conn.read_frames(out);
    }
    fn is_open(&self) -> bool {
        self.conn.open
    }
}

/// The host's listening socket and its connections.
pub struct TcpHostWire {
    listener: TcpListener,
    conns: HashMap<ConnId, Conn>,
    next: ConnId,
    closed: Vec<ConnId>,
    max_conns: usize,
}

/// Listen on `addr` (`"0.0.0.0:7777"`). At most `max_conns` at once.
pub fn listen(addr: &str, max_conns: usize) -> io::Result<TcpHostWire> {
    let listener = TcpListener::bind(addr)?;
    listener.set_nonblocking(true)?;
    Ok(TcpHostWire { listener, conns: HashMap::new(), next: 1, closed: Vec::new(), max_conns })
}

impl TcpHostWire {
    /// The address actually bound (useful with port 0).
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }
}

impl HostWire for TcpHostWire {
    fn accept(&mut self) -> Vec<ConnId> {
        let mut new = Vec::new();
        loop {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if self.conns.len() >= self.max_conns {
                        continue; // dropped: the stream closes
                    }
                    if let Ok(conn) = Conn::new(stream) {
                        let id = self.next;
                        self.next += 1;
                        self.conns.insert(id, conn);
                        new.push(id);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        new
    }

    fn recv(&mut self, conn: ConnId, out: &mut Vec<Vec<u8>>) {
        if let Some(c) = self.conns.get_mut(&conn) {
            c.read_frames(out);
            if !c.open {
                self.closed.push(conn);
            }
        }
    }

    fn send(&mut self, conn: ConnId, lane: Lane, bytes: &[u8]) {
        if let Some(c) = self.conns.get_mut(&conn) {
            c.queue(lane, bytes);
            if !c.open && !self.closed.contains(&conn) {
                self.closed.push(conn);
            }
        }
    }

    fn closed(&mut self) -> Vec<ConnId> {
        let gone: Vec<ConnId> = std::mem::take(&mut self.closed);
        for c in &gone {
            self.conns.remove(c);
        }
        gone
    }

    fn kick(&mut self, conn: ConnId) {
        if let Some(c) = self.conns.get_mut(&conn) {
            c.open = false;
            if !self.closed.contains(&conn) {
                self.closed.push(conn);
            }
        }
    }
}
