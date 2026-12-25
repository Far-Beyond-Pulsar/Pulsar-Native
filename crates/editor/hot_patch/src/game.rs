//! The running game, as the editor talks to it.

use std::path::Path;
use std::time::{Duration, Instant};

use pulsar_game_link::Link;
use pulsar_hot_reload::{FromGame, JumpTable, ToGame};

/// How often a wait looks whether it is over.
const POLL: Duration = Duration::from_millis(50);
/// Longest wait for a game to load a patch or to save. It does both between two
/// ticks, so a game that takes longer is stuck, or stopped in a debugger.
const ANSWER: Duration = Duration::from_secs(30);

/// Waits for a game to be started and to say where it is loaded.
pub struct Listener(pulsar_game_link::Listener);

impl Listener {
    pub fn new() -> std::io::Result<Self> {
        pulsar_game_link::Listener::new().map(Self)
    }

    /// The value of [`pulsar_hot_reload::LINK`] to start the game with.
    pub fn link(&self) -> std::io::Result<String> {
        self.0.address()
    }

    /// The game, once it is up; `None` when `stop` says to give up.
    pub fn wait(&self, stop: &dyn Fn() -> bool) -> Option<Game> {
        loop {
            match Game::greet(self.0.wait(stop)?) {
                Ok(game) => return Some(game),
                Err(error) => tracing::warn!("Hot reload: a connection failed: {error}"),
            }
        }
    }
}

/// A running game that takes patches.
pub struct Game {
    link: Link,
    main: u64,
}

impl Game {
    fn greet(mut link: Link) -> std::io::Result<Self> {
        link.set_patience(Some(ANSWER))?;
        match link.hear()? {
            Some(FromGame::Hello { main }) => Ok(Self { link, main }),
            other => Err(std::io::Error::other(format!("it began with {other:?}"))),
        }
    }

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
        if self.link.say(&ToGame::Quit).is_err() {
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
        self.link.is_gone()
    }

    fn ask(&mut self, message: &ToGame) -> Result<FromGame, String> {
        self.link
            .say(message)
            .map_err(|error| format!("the game is gone: {error}"))?;
        self.link
            .hear()
            .map_err(|error| format!("the game did not answer: {error}"))?
            .ok_or_else(|| "the game ended".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A game that answers one save and ends when told.
    fn game(address: &str) -> std::thread::JoinHandle<()> {
        let mut link = Link::connect(address).unwrap();
        link.say(&FromGame::Hello { main: 0x1000 }).unwrap();
        std::thread::spawn(move || {
            while let Ok(Some(message)) = link.hear() {
                match message {
                    ToGame::Save(_) => link.say(&FromGame::Saved(Ok(()))).unwrap(),
                    ToGame::Patch(_) => link.say(&FromGame::Patched(Err("no".into()))).unwrap(),
                    ToGame::Quit => return,
                }
            }
        })
    }

    #[test]
    fn a_game_is_followed_until_it_ends() {
        let listener = Listener::new().unwrap();
        let started = game(&listener.link().unwrap());
        let mut game = listener.wait(&|| false).unwrap();
        assert_eq!(game.main(), 0x1000);
        assert_eq!(game.save(Path::new("there")), Ok(()));
        assert!(!game.is_gone());
        assert!(game.quit(ANSWER));
        started.join().unwrap();
    }
}
