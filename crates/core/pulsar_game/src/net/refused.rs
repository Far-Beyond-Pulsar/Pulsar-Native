//! The players a server does not let in, by who they are
//! (`pulsar_net::player`): a file that servers of one game share, and that a
//! person may edit while they run.

use std::collections::BTreeMap;
use std::path::PathBuf;

use engine_fs::virtual_fs;
use parking_lot::Mutex;

/// The file, in the folder of the game's saves.
pub(crate) const FILE: &str = "refused_players.json";
/// What a player is told when nobody gave a reason.
const NO_REASON: &str = "This server does not let you in";

/// Who is refused, by identity, and what they are told.
type Players = BTreeMap<String, String>;

#[derive(Default)]
struct Known {
    players: Players,
    /// The file as it was read or written last; `None`: there was none.
    text: Option<Vec<u8>>,
    /// The last thing wrong with the file, which is said once.
    trouble: String,
}

/// See the module doc.
#[derive(Default)]
pub struct RefusedPlayers {
    /// `None`: for as long as the server runs.
    file: Option<PathBuf>,
    known: Mutex<Known>,
}

impl RefusedPlayers {
    /// Those in `file`, which need not be there. One that cannot be read is an
    /// error: a server that went on would let everyone in.
    pub fn open(file: impl Into<PathBuf>) -> Result<Self, String> {
        let list = Self {
            file: Some(file.into()),
            known: Mutex::default(),
        };
        list.read(&mut list.known.lock())?;
        Ok(list)
    }

    /// Read the file again if it is another one than before.
    fn read(&self, known: &mut Known) -> Result<(), String> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        let failed = |error: String| format!("The refused players in {}: {error}", file.display());
        let is_there = virtual_fs::exists(file).map_err(|e| failed(format!("{e:#}")))?;
        let text = is_there.then(|| virtual_fs::read_file(file)).transpose();
        let text = text.map_err(|e| failed(format!("{e:#}")))?;
        if text == known.text {
            return Ok(());
        }
        known.players = match &text {
            Some(text) => serde_json::from_slice(text).map_err(|e| failed(e.to_string()))?,
            None => Players::new(),
        };
        known.text = text;
        Ok(())
    }

    /// Follow what others wrote. A file that cannot be read now changes
    /// nothing, and an error in the log says so.
    pub(super) fn follow(&self) {
        let mut known = self.known.lock();
        let trouble = self.read(&mut known).err().unwrap_or_default();
        if known.trouble != trouble {
            if !trouble.is_empty() {
                tracing::error!("{trouble}. Those refused before still are.");
            }
            known.trouble = trouble;
        }
    }

    /// Why the player `identity` is refused, if so.
    pub fn reason(&self, identity: &str) -> Option<String> {
        self.known.lock().players.get(identity).cloned()
    }

    /// Everyone who is refused, and why.
    pub fn all(&self) -> BTreeMap<String, String> {
        self.known.lock().players.clone()
    }

    /// Do not let the player `identity` in any more. If the file cannot be read or
    /// written, which is the error, they are refused until it can be read again
    /// or this server ends.
    pub fn refuse(&self, identity: &str, reason: &str) -> Result<(), String> {
        let reason = match reason.trim() {
            "" => NO_REASON,
            reason => reason,
        };
        self.change(|players| {
            players.insert(identity.to_owned(), reason.to_owned());
        })
    }

    /// Let the player `identity` in again. `false`: they were not refused.
    pub fn allow(&self, identity: &str) -> Result<bool, String> {
        let mut was = false;
        self.change(|players| was = players.remove(identity).is_some())?;
        Ok(was)
    }

    fn change(&self, change: impl FnOnce(&mut Players)) -> Result<(), String> {
        let mut known = self.known.lock();
        // What another server wrote is not lost; nor is a file somebody is
        // still correcting.
        let read = self.read(&mut known);
        change(&mut known.players);
        read?;
        let Some(file) = &self.file else {
            return Ok(());
        };
        let failed = |error: String| format!("Cannot write {}: {error}", file.display());
        let text = serde_json::to_vec_pretty(&known.players).map_err(|e| failed(e.to_string()))?;
        if let Some(folder) = file.parent() {
            virtual_fs::create_dir_all(folder).map_err(|e| failed(format!("{e:#}")))?;
        }
        virtual_fs::write_file_atomically(file, &text).map_err(|e| failed(format!("{e:#}")))?;
        known.text = Some(text);
        Ok(())
    }
}

/// Whether `text` is an identity, and not the number of a player.
pub fn is_identity(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANN: &str = "0123456789abcdef0123456789abcdef";
    const BOB: &str = "fedcba9876543210fedcba9876543210";

    #[test]
    fn the_list_is_kept_and_shared() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("saves").join(FILE);
        let one = RefusedPlayers::open(&file).unwrap();
        let other = RefusedPlayers::open(&file).unwrap();
        one.refuse(ANN, "Cheating").unwrap();
        // What the other one did not hear of yet is not lost by its own.
        other.refuse(BOB, " ").unwrap();
        one.follow();
        for list in [&one, &other, &RefusedPlayers::open(&file).unwrap()] {
            assert_eq!(list.reason(ANN).as_deref(), Some("Cheating"));
            assert_eq!(list.reason(BOB).as_deref(), Some(NO_REASON));
        }
        assert_eq!(other.allow(ANN), Ok(true));
        assert_eq!(other.allow(ANN), Ok(false));
        one.follow();
        assert_eq!(one.reason(ANN), None);
        std::fs::remove_file(&file).unwrap();
        one.follow();
        assert!(one.all().is_empty(), "a person took the file away");
    }

    #[test]
    fn a_file_that_cannot_be_read_lets_nobody_in_and_stays() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        let list = RefusedPlayers::open(&file).unwrap();
        list.refuse(ANN, "Cheating").unwrap();
        std::fs::write(&file, "{ \"half").unwrap();
        list.follow();
        assert!(list.reason(ANN).is_some());
        assert!(list.refuse(BOB, "Spam").is_err());
        assert!(list.reason(BOB).is_some(), "while the server runs");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ \"half");
        assert!(RefusedPlayers::open(&file).is_err());
    }

    #[test]
    fn an_identity_is_no_number() {
        assert!(is_identity(ANN));
        assert!(!is_identity("12") && !is_identity("") && !is_identity(&ANN[1..]));
    }
}
