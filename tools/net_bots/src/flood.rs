//! Somebody who does not want the others to play: joins that are not meant,
//! as many as the server is sent.

use pulsar_net::game::{bind, OPEN_SECRET};
use pulsar_net::secure::{ClientHandshake, Secret};
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use crate::scenario::Every;
use crate::Result;

const SOURCES: usize = 64;
const BEAT: Duration = Duration::from_millis(1);
/// The transport's handshake: its mark, and the step.
const HELLO: &[u8] = b"PSH1\x01";
const COOKIE: &[u8] = b"PSH1\x05";

/// One address they come from.
struct Source {
    socket: UdpSocket,
    /// The hello sent last without a cookie.
    asked: usize,
    /// One the server gave a cookie for, and both.
    welcome: Vec<u8>,
}

impl Source {
    /// Read the cookie for the hello sent last.
    fn listen(&mut self, hellos: &[Vec<u8>]) {
        let mut buffer = [0; 256];
        while let Ok(length) = self.socket.recv(&mut buffer) {
            if let Some(cookie) = buffer[..length].strip_prefix(COOKIE) {
                self.welcome = [&hellos[self.asked], cookie].concat();
            }
        }
    }
}

/// Send `per_s` datagrams a second to `server` until the tool ends. A third of
/// them are hellos as from made-up addresses, a third have a cookie nobody
/// gave, and a third are of a client that is where it says, brings its cookie
/// back and then says nothing more.
pub fn run(per_s: u32, server: &str) -> Result<()> {
    let server: SocketAddr = server.parse()?;
    let source = |i: usize| -> Result<Source> {
        // Not where the players are: an address may not begin too often.
        let address = [127, 0, 1, 1 + (i % 8) as u8];
        Ok(Source {
            socket: bind((address, 0).into())?,
            asked: 0,
            welcome: Vec::new(),
        })
    };
    let mut sources = (0..SOURCES).map(source).collect::<Result<Vec<_>>>()?;
    // Making one costs more than turning it down.
    let hello = |_| Ok(ClientHandshake::start(Secret::parse(OPEN_SECRET))?.1);
    let hellos = (0..1024).map(hello).collect::<Result<Vec<_>>>()?;
    let mut rate = Every::new(f64::from(per_s));
    let mut last = Instant::now();
    let mut sent = 0;
    loop {
        std::thread::sleep(BEAT);
        let passed = last.elapsed();
        last += passed;
        for _ in 0..rate.due(passed.as_secs_f64()) {
            let source = &mut sources[sent / 3 % SOURCES];
            let hello = sent / 3 % hellos.len();
            let datagram = match sent % 3 {
                0 => {
                    source.listen(&hellos);
                    source.asked = hello;
                    [HELLO, &hellos[hello]].concat()
                }
                1 => [HELLO, &hellos[hello], &[0; 16]].concat(),
                _ => [HELLO, &source.welcome].concat(),
            };
            // What the system does not take is not sent.
            let _ = source.socket.send_to(&datagram, server);
            sent += 1;
        }
    }
}
