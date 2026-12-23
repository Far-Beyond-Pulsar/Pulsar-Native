//! The running game, as the editor talks to it.

use std::io::BufReader;
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::Path;
use std::time::{Duration, Instant};

use pulsar_hot_reload::{receive, send, FromGame, JumpTable, ToGame};

/// How often a wait looks whether it is over.
const POLL: Duration = Duration::from_millis(50);
/// Longest wait for a game to load a patch or to save. It does both between two
/// ticks, so a game that takes longer is stuck, or stopped in a debugger.
const ANSWER: Duration = Duration::from_secs(30);

/// Waits for a game to be started and to say who it is.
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

    /// The value of [`pulsar_hot_reload::LINK`] to start the game with.
    pub fn link(&self) -> std::io::Result<String> {
        Ok(format!("{} {}", self.listener.local_addr()?, self.token))
    }

    /// The game, once it is up; `None` when `stop` says to give up. Another
    /// program that connects does not know the token and is dropped.
    pub fn wait(&self, stop: &dyn Fn() -> bool) -> Option<Game> {
        while !stop() {
            match self.listener.accept() {
                Ok((stream, _)) => match self.greet(stream) {
                    Ok(Some(game)) => return Some(game),
                    Ok(None) => tracing::warn!("Hot reload: a stranger connected"),
                    Err(error) => tracing::warn!("Hot reload: a connection failed: {error}"),
                },
                Err(_) => std::thread::sleep(POLL),
            }
        }
        None
    }

    fn greet(&self, stream: TcpStream) -> std::io::Result<Option<Game>> {
        stream.set_nonblocking(false)?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(ANSWER))?;
        let mut incoming = BufReader::new(stream.try_clone()?);
        let Some(FromGame::Hello { token, main }) = receive(&mut incoming)? else {
            return Ok(None);
        };
        Ok((token == self.token).then_some(Game {
            stream,
            incoming,
            main,
        }))
    }
}

/// Hard to guess: what keeps another program of this machine from being taken
/// for the game.
fn token() -> String {
    use std::hash::{BuildHasher as _, RandomState};
    let part = || RandomState::new().hash_one(std::process::id());
    format!("{:016x}{:016x}", part(), part())
}

/// A running game that takes patches.
pub struct Game {
    stream: TcpStream,
    incoming: BufReader<TcpStream>,
    main: u64,
}

impl Game {
    /// Where its `main` is in its memory.
    pub fn main(&self) -> u64 {
        self.main
    }

    /// Have it load a patch.
    pub fn patch(&mut self, table: JumpTable) -> Result<(), String> {
        match self.ask(&ToGame::Patch(table))? {
            FromGame::Patched(result) => result,
            other => Err(format!("the game answered {other:?}")),
        }
    }

    /// Have it save where it is into `folder`.
    pub fn save(&mut self, folder: &Path) -> Result<(), String> {
        match self.ask(&ToGame::Save(folder.to_owned()))? {
            FromGame::Saved(result) => result,
            other => Err(format!("the game answered {other:?}")),
        }
    }

    /// Have it end, and wait until it is gone or `patience` is over.
    pub fn quit(mut self, patience: Duration) -> bool {
        if send(&mut self.stream, &ToGame::Quit).is_err() {
            return true;
        }
        let asked = Instant::now();
        while asked.elapsed() < patience {
            if self.is_gone() {
                return true;
            }
            std::thread::sleep(POLL);
        }
        false
    }

    /// Whether it ended.
    pub fn is_gone(&self) -> bool {
        let looked = self
            .stream
            .set_nonblocking(true)
            .and_then(|()| self.stream.peek(&mut [0]));
        let _ = self.stream.set_nonblocking(false);
        match looked {
            Ok(read) => read == 0,
            Err(error) => error.kind() != std::io::ErrorKind::WouldBlock,
        }
    }

    fn ask(&mut self, message: &ToGame) -> Result<FromGame, String> {
        send(&mut self.stream, message).map_err(|error| format!("the game is gone: {error}"))?;
        receive(&mut self.incoming)
            .map_err(|error| format!("the game did not answer: {error}"))?
            .ok_or_else(|| "the game ended".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A game that says `token`, answers one save and ends when told.
    fn game(link: &str, token: Option<&str>) -> std::thread::JoinHandle<()> {
        let (address, right) = link.split_once(' ').unwrap();
        let mut stream = TcpStream::connect(address).unwrap();
        let hello = FromGame::Hello {
            token: token.unwrap_or(right).to_owned(),
            main: 0x1000,
        };
        send(&mut stream, &hello).unwrap();
        std::thread::spawn(move || {
            let mut incoming = BufReader::new(stream.try_clone().unwrap());
            while let Ok(Some(message)) = receive(&mut incoming) {
                match message {
                    ToGame::Save(_) => send(&mut stream, &FromGame::Saved(Ok(()))).unwrap(),
                    ToGame::Patch(_) => {
                        send(&mut stream, &FromGame::Patched(Err("no".into()))).unwrap();
                    }
                    ToGame::Quit => return,
                }
            }
        })
    }

    #[test]
    fn a_game_that_knows_the_token_is_followed_until_it_ends() {
        let listener = Listener::new().unwrap();
        let link = listener.link().unwrap();
        let stranger = game(&link, Some("guess"));
        let started = game(&link, None);
        let mut game = listener.wait(&|| false).unwrap();
        stranger.join().unwrap();
        assert_eq!(game.main(), 0x1000);
        assert_eq!(game.save(Path::new("there")), Ok(()));
        assert!(!game.is_gone());
        assert!(game.quit(ANSWER));
        started.join().unwrap();
    }

    #[test]
    fn nobody_waits_forever() {
        assert!(Listener::new().unwrap().wait(&|| true).is_none());
    }
}
