//! The key that makes the player at this machine the same one next time
//! (`pulsar_net::player`), a file beside the game's saves.

use std::path::Path;

use engine_fs::virtual_fs;
use pulsar_net::player::PlayerKey;

use crate::tick::TickLoop;

/// Its ending keeps it out of a synchronised project
/// (`engine_fs::sync::rules`): whoever has the file is this player.
const FILE: &str = "player.key";

impl TickLoop {
    /// Who plays at this machine.
    pub(super) fn player_key(&self) -> Result<PlayerKey, String> {
        let store = self.save_store();
        key_in(store.as_ref().map(|store| store.dir())).map_err(|error| error.to_string())
    }
}

/// The key kept in `dir`, made when there is none. One that cannot be read or
/// kept is no reason not to play: the player is a new one then, this once.
fn key_in(dir: Option<&Path>) -> Result<PlayerKey, pulsar_net::secure::SecureError> {
    let once = |why: String| {
        tracing::warn!("The player is a new one to every server, this session only: {why}");
    };
    let Some(dir) = dir else {
        once("the game has no content yet".to_owned());
        return Ok(PlayerKey::new()?.0);
    };
    let file = dir.join(FILE);
    if virtual_fs::is_file(&file) {
        let kept = virtual_fs::read_file(&file).map_err(|error| format!("{error:#}"));
        let key = kept.and_then(|kept| PlayerKey::read(&kept).map_err(|error| error.to_string()));
        match key {
            Ok(key) => return Ok(key),
            // It stays as it is: it may be readable again.
            Err(error) => {
                once(format!("{} cannot be read: {error}", file.display()));
                return Ok(PlayerKey::new()?.0);
            }
        }
    }
    let (key, bytes) = PlayerKey::new()?;
    let written = virtual_fs::create_dir_all(dir)
        .and_then(|()| virtual_fs::write_file_atomically(&file, &bytes));
    if let Err(error) = written {
        once(format!("{} cannot be written: {error:#}", file.display()));
    }
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_player_keeps_their_key() {
        let place = tempfile::tempdir().expect("a folder");
        let dir = place.path().join("saves");
        let identity = |dir: Option<&Path>| key_in(dir).expect("entropy").identity();
        let first = identity(Some(&dir));
        assert_eq!(identity(Some(&dir)), first);
        assert_ne!(identity(Some(&place.path().join("another"))), first);
        assert_ne!(identity(None), identity(None));
    }

    #[test]
    fn a_broken_key_is_left_alone() {
        let place = tempfile::tempdir().expect("a folder");
        let file = place.path().join(FILE);
        virtual_fs::write_file(&file, b"not a key").expect("writes");
        key_in(Some(place.path())).expect("they play anyway");
        assert_eq!(virtual_fs::read_file(&file).expect("reads"), b"not a key");
    }
}
