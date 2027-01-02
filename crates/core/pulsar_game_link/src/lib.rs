//! A connection between the editor and a game it started.
//!
//! The editor listens on this machine only and starts the game with a variable
//! that holds [`Listener::address`]: where to connect, and a token no other
//! program knows. After that one JSON message a line goes both ways. What they
//! say is up to whoever uses it: hot reload (`pulsar_hot_reload`), and the
//! questions plugins ask of a running game
//! (`engine_backend::services::game_line`).

pub mod query;

use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// How often a wait looks whether it is over.
const POLL: Duration = Duration::from_millis(50);
/// How long whoever connects may take to say who it is. A game says it at once.
const PATIENCE: Duration = Duration::from_secs(5);

/// Longest message read. A hot reload's table is the largest: some 40 bytes for
/// each function of the game's crate.
const MAX_MESSAGE: u64 = 64 * 1024 * 1024;

/// The first message of whoever connects.
#[derive(Serialize, Deserialize)]
struct Hello {
    token: String,
}

/// Write one message.
pub fn send(to: &mut impl Write, message: &impl Serialize) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    to.write_all(&line)?;
    to.flush()
}

/// Read one message; `None` when the other end is gone.
pub fn receive<M: DeserializeOwned>(from: &mut impl BufRead) -> std::io::Result<Option<M>> {
    let mut line = Vec::new();
    std::io::Read::take(&mut *from, MAX_MESSAGE).read_until(b'\n', &mut line)?;
    if line.is_empty() {
        return Ok(None);
    }
    Ok(Some(serde_json::from_slice(&line)?))
}

/// One end of a connection.
pub struct Link {
    pub outgoing: TcpStream,
    pub incoming: BufReader<TcpStream>,
}

impl Link {
    fn new(stream: TcpStream) -> std::io::Result<Self> {
        stream.set_nodelay(true)?;
        Ok(Self {
            incoming: BufReader::new(stream.try_clone()?),
            outgoing: stream,
        })
    }

    /// The game's end: connect to the editor that listens at `address`.
    pub fn connect(address: &str) -> std::io::Result<Self> {
        let (address, token) = address
            .split_once(' ')
            .ok_or_else(|| std::io::Error::other("the link is not `address token`"))?;
        let address: SocketAddr = address.parse().map_err(std::io::Error::other)?;
        if !address.ip().is_loopback() {
            return Err(std::io::Error::other("the link leads to another machine"));
        }
        let mut link = Self::new(TcpStream::connect(address)?)?;
        let token = token.to_owned();
        link.say(&Hello { token })?;
        Ok(link)
    }

    pub fn say(&mut self, message: &impl Serialize) -> std::io::Result<()> {
        send(&mut self.outgoing, message)
    }

    /// The next message; `None` when the other end is gone.
    pub fn hear<M: DeserializeOwned>(&mut self) -> std::io::Result<Option<M>> {
        receive(&mut self.incoming)
    }

    /// Longest wait for a message; `None` for as long as it takes.
    pub fn set_patience(&self, patience: Option<Duration>) -> std::io::Result<()> {
        self.outgoing.set_read_timeout(patience)
    }

    /// Whether the other end is gone.
    pub fn is_gone(&self) -> bool {
        let looked = self
            .outgoing
            .set_nonblocking(true)
            .and_then(|()| self.outgoing.peek(&mut [0]));
        let _ = self.outgoing.set_nonblocking(false);
        match looked {
            Ok(read) => read == 0,
            Err(error) => error.kind() != std::io::ErrorKind::WouldBlock,
        }
    }
}

/// The editor's end: waits for games to be started and to say who they are.
pub struct Listener {
    listener: TcpListener,
    token: String,
}

impl Listener {
    /// Listen on this machine only.
    pub fn new() -> std::io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            token: token(),
        })
    }

    /// What to give a game that is to connect: [`Link::connect`] takes it.
    pub fn address(&self) -> std::io::Result<String> {
        Ok(format!("{} {}", self.listener.local_addr()?, self.token))
    }

    /// The next game that connects; `None` when `stop` says to give up. Another
    /// program that connects does not know the token and is dropped.
    pub fn wait(&self, stop: &dyn Fn() -> bool) -> Option<Link> {
        while !stop() {
            match self.listener.accept() {
                Ok((stream, _)) => match self.greet(stream) {
                    Ok(Some(link)) => return Some(link),
                    Ok(None) => tracing::warn!("A stranger connected to the editor"),
                    Err(error) => tracing::warn!("A game's connection failed: {error}"),
                },
                Err(_) => std::thread::sleep(POLL),
            }
        }
        None
    }

    fn greet(&self, stream: TcpStream) -> std::io::Result<Option<Link>> {
        stream.set_nonblocking(false)?;
        let mut link = Link::new(stream)?;
        link.set_patience(Some(PATIENCE))?;
        let hello = link.hear::<Hello>()?;
        link.set_patience(None)?;
        Ok(hello
            .is_some_and(|hello| hello.token == self.token)
            .then_some(link))
    }
}

/// Hard to guess: what keeps another program of this machine from being taken
/// for the game.
fn token() -> String {
    use std::hash::{BuildHasher as _, RandomState};
    let part = || RandomState::new().hash_one(std::process::id());
    format!("{:016x}{:016x}", part(), part())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_game_that_knows_the_token_is_heard_until_it_ends() {
        let listener = Listener::new().unwrap();
        let address = listener.address().unwrap();
        let (place, _) = address.split_once(' ').unwrap();
        let mut stranger = Link::connect(&format!("{place} guess")).unwrap();
        let mut game = Link::connect(&address).unwrap();
        let mut editor = listener.wait(&|| false).unwrap();
        assert!(matches!(stranger.hear::<u32>(), Ok(None) | Err(_)));

        editor.say(&"one").unwrap();
        editor.say(&"two").unwrap();
        assert_eq!(game.hear::<String>().unwrap().unwrap(), "one");
        assert_eq!(game.hear::<String>().unwrap().unwrap(), "two");
        assert!(!editor.is_gone());
        drop(game);
        assert_eq!(editor.hear::<String>().unwrap(), None);
        assert!(editor.is_gone());
    }

    #[test]
    fn nobody_waits_forever_and_no_link_leaves_the_machine() {
        assert!(Listener::new().unwrap().wait(&|| true).is_none());
        for address in ["192.0.2.1:80 token", "127.0.0.1:1", "here token"] {
            assert!(Link::connect(address).is_err());
        }
    }

    #[test]
    fn a_broken_message_is_an_error() {
        assert!(receive::<String>(&mut "\"Quit\n".as_bytes()).is_err());
    }
}
