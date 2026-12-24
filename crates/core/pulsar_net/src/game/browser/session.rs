//! One browser: its QUIC connection, and as much of HTTP/3 as a WebTransport
//! session needs.
//!
//! The browser opens a stream and asks for a session on it (`CONNECT`). From
//! then on a datagram is the session's when it begins with the session's
//! number. Nothing else of HTTP/3 is answered, and what comes on other streams
//! is thrown away.

use std::borrow::Cow;
use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use bytes::Bytes;
use quinn_proto::{Connection, Dir, Event, ReadError, StreamEvent, StreamId, VarInt};
use wtransport_proto::bytes::{BufferReader, BytesWriter};
use wtransport_proto::frame::{Frame, FrameKind};
use wtransport_proto::headers::Headers;
use wtransport_proto::session::SessionResponse;
use wtransport_proto::stream_header::StreamHeader;
use wtransport_proto::varint::VarInt as Number;

use super::Handle;
use crate::game::halves::Halves;
use crate::udp::{Datagrams, MAX_DATAGRAM};

/// What a stream may send before its request is whole.
const MAX_REQUEST: usize = 8 * 1024;
/// HTTP/3's codes for a request that is not taken, and for an end without an
/// error.
const REJECTED: VarInt = VarInt::from_u32(0x10b);
const NO_ERROR: VarInt = VarInt::from_u32(0x100);
/// What QUIC puts around a datagram at most: a byte, the browser's id for the
/// connection, the packet's number, the seal, the frame's head; and the byte
/// of [`Halves`].
const AROUND: usize = 1 + 8 + 4 + 16 + 3 + 1;

/// What this server can do, by HTTP/3's numbers. Browsers go by drafts of
/// WebTransport; these are what the ones that have it understand.
const SETTINGS: [(u32, u32); 6] = [
    (0x08, 1),        // CONNECT for other protocols
    (0x33, 1),        // datagrams
    (0x00ff_d277, 1), // the same, as of an earlier draft
    (0x2b60_3742, 1), // WebTransport, as of draft 2
    (0x2b60_3743, 1), // sessions at once, as of draft 2
    (0xc671_706a, 1), // sessions at once, as of draft 7
];

/// See the module doc.
pub(in crate::game) struct Session {
    pub(super) quic: Connection,
    pub(in crate::game) handle: Handle,
    /// Where it was when it came.
    pub(super) from: SocketAddr,
    pub(super) since_us: u64,
    /// Whose it is, once they joined.
    pub(in crate::game) peer: Option<u32>,
    epoch: Instant,
    /// The time of the last step, for what is sent until the next.
    now: Instant,
    /// What came on streams that asked for nothing whole yet.
    asking: HashMap<StreamId, Vec<u8>>,
    /// The stream that asked for the session, once there is one.
    stream: Option<StreamId>,
    /// What the session's datagrams begin with.
    number: Vec<u8>,
    /// Bytes that fit behind it.
    room: usize,
    halves: Halves,
    ended: bool,
    packet: Vec<u8>,
}

/// What the bytes of a stream ask.
enum Asks {
    /// Not said yet.
    Unclear,
    Session,
    /// Nothing there is here.
    Else,
}

fn read_request(bytes: &[u8]) -> Asks {
    let frame = match Frame::read_from_buffer(&mut BufferReader::new(bytes)) {
        Ok(Some(frame)) => frame,
        Ok(None) if bytes.len() < MAX_REQUEST => return Asks::Unclear,
        _ => return Asks::Else,
    };
    if !matches!(frame.kind(), FrameKind::Headers) {
        return Asks::Else;
    }
    let Ok(headers) = Headers::with_frame(&frame) else {
        return Asks::Else;
    };
    let protocol = headers.get(":protocol");
    let session = headers.get(":method") == Some("CONNECT")
        && matches!(protocol, Some("webtransport" | "webtransport-h3"));
    if session {
        Asks::Session
    } else {
        Asks::Else
    }
}

/// Append `value` as QUIC writes numbers.
fn put_number(out: &mut Vec<u8>, value: Number) {
    // A Vec has no end to run into.
    let _ = out.put_varint(value);
}

impl Session {
    pub fn new(
        quic: Connection,
        handle: Handle,
        from: SocketAddr,
        epoch: Instant,
        now_us: u64,
    ) -> Self {
        Self {
            quic,
            handle,
            from,
            since_us: now_us,
            peer: None,
            epoch,
            now: epoch + Duration::from_micros(now_us),
            asking: HashMap::new(),
            stream: None,
            number: Vec::new(),
            room: 0,
            halves: Halves::default(),
            ended: false,
            packet: Vec::new(),
        }
    }

    /// What goes through here in one piece.
    pub fn room(&self) -> usize {
        self.room.saturating_sub(1).min(MAX_DATAGRAM)
    }

    /// Bytes that come around a datagram on the way.
    pub fn around(&self) -> usize {
        AROUND + self.number.len()
    }

    /// Whether the browser is gone.
    pub fn over(&self) -> bool {
        self.ended || self.quic.is_closed()
    }

    pub fn close(&mut self, now: Instant) {
        self.ended = true;
        if !self.quic.is_closed() {
            self.quic.close(now, NO_ERROR, Bytes::new());
        }
    }

    /// Say goodbye now.
    pub fn end(&mut self, io: &mut dyn Datagrams, now_us: u64) {
        self.peer = None;
        let now = self.epoch + Duration::from_micros(now_us);
        self.close(now);
        self.transmit(io, now);
    }

    /// Let time pass and see to the streams.
    pub fn step(&mut self, now: Instant) {
        self.now = now;
        if self.quic.poll_timeout().is_some_and(|at| at <= now) {
            self.quic.handle_timeout(now);
        }
        while let Some(event) = self.quic.poll() {
            match event {
                Event::Connected => self.greet(),
                Event::ConnectionLost { .. } => self.ended = true,
                Event::Stream(StreamEvent::Opened { dir }) => {
                    while let Some(stream) = self.quic.streams().accept(dir) {
                        if dir == Dir::Bi {
                            self.asking.insert(stream, Vec::new());
                        }
                        self.read(stream);
                    }
                }
                Event::Stream(StreamEvent::Readable { id }) => self.read(id),
                _ => {}
            }
        }
        let most = self.quic.datagrams().max_size().unwrap_or(0);
        self.room = most.saturating_sub(self.number.len());
    }

    /// Say what this server can do, as HTTP/3 begins.
    fn greet(&mut self) {
        let mut settings = Vec::new();
        for (id, value) in SETTINGS {
            put_number(&mut settings, Number::from_u32(id));
            put_number(&mut settings, Number::from_u32(value));
        }
        let mut bytes = Vec::new();
        let _ = StreamHeader::new_control().write(&mut bytes);
        let _ = Frame::new_settings(Cow::Owned(settings)).write(&mut bytes);
        match self.quic.streams().open(Dir::Uni) {
            Some(control) => self.write(control, &bytes),
            None => self.ended = true,
        }
    }

    /// Write a few bytes. A browser that has no room for them is not one.
    fn write(&mut self, stream: StreamId, bytes: &[u8]) {
        let written = self.quic.send_stream(stream).write(bytes);
        self.ended |= !written.is_ok_and(|count| count == bytes.len());
    }

    /// Read what waits on `stream`.
    fn read(&mut self, stream: StreamId) {
        let mut asked = self.asking.remove(&stream);
        let mut ends = false;
        if let Ok(mut chunks) = self.quic.recv_stream(stream).read(true) {
            loop {
                match chunks.next(usize::MAX) {
                    Ok(Some(chunk)) => {
                        if let Some(asked) = &mut asked {
                            asked.extend_from_slice(&chunk.bytes);
                        }
                    }
                    Err(ReadError::Blocked) => break,
                    Ok(None) | Err(ReadError::Reset(_)) => {
                        ends = true;
                        break;
                    }
                }
            }
            // What this gives leave to send is sent with the next packet.
            let _ = chunks.finalize();
        }
        if self.stream == Some(stream) {
            self.ended |= ends;
            return;
        }
        let Some(asked) = asked else {
            return;
        };
        match read_request(&asked) {
            Asks::Session if self.stream.is_none() => self.begin(stream),
            Asks::Unclear if !ends => {
                self.asking.insert(stream, asked);
            }
            _ => {
                let _ = self.quic.send_stream(stream).reset(REJECTED);
                let _ = self.quic.recv_stream(stream).stop(REJECTED);
            }
        }
    }

    /// Take the session that `stream` asks for.
    fn begin(&mut self, stream: StreamId) {
        let mut response = SessionResponse::ok();
        response.add("sec-webtransport-http3-draft", "draft02");
        let mut bytes = Vec::new();
        let _ = response.headers().generate_frame().write(&mut bytes);
        self.write(stream, &bytes);
        self.stream = Some(stream);
        // A session's number is a quarter of its stream's.
        match u32::try_from(stream.index()) {
            Ok(number) => put_number(&mut self.number, Number::from_u32(number)),
            Err(_) => self.ended = true,
        }
    }

    /// The next datagram of the session.
    pub fn receive(&mut self) -> Option<Vec<u8>> {
        loop {
            let datagram = self.quic.datagrams().recv()?;
            if self.stream.is_some() && datagram.starts_with(&self.number) {
                let whole = self.halves.receive(datagram[self.number.len()..].to_vec());
                if whole.is_some() {
                    return whole;
                }
            }
        }
    }

    /// Send one datagram through the session.
    pub fn send(&mut self, io: &mut dyn Datagrams, bytes: &[u8]) -> io::Result<usize> {
        if self.stream.is_none() || self.over() {
            return Err(io::ErrorKind::NotConnected.into());
        }
        let (quic, number) = (&mut self.quic, &self.number);
        let sent = self.halves.send(bytes, self.room, |head, rest| {
            let datagram = Bytes::from([&number[..], &[head], rest].concat());
            quic.datagrams().send(datagram, true)
        });
        sent.map_err(io::Error::other)?;
        self.transmit(io, self.now);
        Ok(bytes.len())
    }

    /// Send what QUIC has to send.
    pub fn transmit(&mut self, io: &mut dyn Datagrams, now: Instant) {
        self.packet.clear();
        while let Some(packet) = self.quic.poll_transmit(now, 1, &mut self.packet) {
            let _ = io.send_to(&self.packet[..packet.size], packet.destination);
            self.packet.clear();
        }
    }
}
