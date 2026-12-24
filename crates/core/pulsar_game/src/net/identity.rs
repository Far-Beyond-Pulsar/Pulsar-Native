//! The key that makes the player at this machine the same one next time
//! (`pulsar_net::player`), a file beside the game's saves.

use std::fs::File;
use std::path::Path;
use std::sync::Arc;

#[cfg(not(target_arch = "wasm32"))]
use engine_fs::{providers::try_lock_file, virtual_fs};
use pulsar_net::player::PlayerKey;
use pulsar_net::secure::SecureError;

use crate::tick::TickLoop;

/// The key of the first game at this machine, of the second one that runs at
/// the same time, and so on. The ending keeps it out of a synchronised project
/// (`engine_fs::sync::rules`): whoever has the file is this player.
#[cfg(not(target_arch = "wasm32"))]
fn file_name(nth: usize, ending: &str) -> String {
    match nth {
        1 => format!("player.{ending}"),
        nth => format!("player {nth}.{ending}"),
    }
}

/// Games of one project at one machine that are players of their own.
#[cfg(not(target_arch = "wasm32"))]
const MAX_PLAYERS: usize = 64;

/// Who plays in this game, for as long as it runs.
pub(crate) struct HeldKey {
    key: Arc<PlayerKey>,
    /// No other game at this machine is this player while it is held.
    _held: Option<File>,
}

impl TickLoop {
    /// Who plays in this game.
    pub(super) fn player_key(&mut self) -> Result<Arc<PlayerKey>, String> {
        let held = match self.player.take() {
            Some(held) => held,
            None => {
                let store = self.save_store();
                key_in(store.as_ref().map(|store| store.dir()))
                    .map_err(|error| error.to_string())?
            }
        };
        let key = Arc::clone(&held.key);
        self.player = Some(held);
        Ok(key)
    }
}

/// The first key in `dir` that no other game holds, made when there is none.
/// One that cannot be read or kept is no reason not to play: the player is a
/// new one then, this once.
fn key_in(dir: Option<&Path>) -> Result<HeldKey, SecureError> {
    let kept = match dir {
        Some(dir) => kept_in(dir),
        None => Err("the game has no content yet".to_owned()),
    };
    match kept {
        Ok(held) => Ok(held),
        Err(why) => {
            tracing::warn!("The player is a new one to every server, this session only: {why}");
            let key = Arc::new(PlayerKey::new()?.0);
            Ok(HeldKey { key, _held: None })
        }
    }
}

/// The page's storage: a browser has no disk to give. Every page of the site
/// has the same player, and of two that play the server takes the later one.
#[cfg(target_arch = "wasm32")]
mod storage {
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen(js_namespace = localStorage)]
    extern "C" {
        #[wasm_bindgen(js_name = getItem, catch)]
        fn get_item(key: &str) -> Result<Option<String>, JsValue>;
        #[wasm_bindgen(js_name = setItem, catch)]
        fn set_item(key: &str, value: &str) -> Result<(), JsValue>;
    }

    const KEY: &str = "pulsar.player";

    pub fn read() -> Result<Option<Vec<u8>>, String> {
        let kept = get_item(KEY).map_err(|error| format!("{error:?}"))?;
        let Some(kept) = kept else {
            return Ok(None);
        };
        let pairs = kept.as_bytes().chunks(2);
        let bytes = pairs.map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok());
        let bytes: Option<Vec<u8>> = bytes.collect();
        bytes.map(Some).ok_or_else(|| format!("{KEY} is damaged"))
    }

    pub fn write(bytes: &[u8]) -> Result<(), String> {
        let text: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        set_item(KEY, &text).map_err(|error| format!("{error:?}"))
    }
}

#[cfg(target_arch = "wasm32")]
fn kept_in(_: &Path) -> Result<HeldKey, String> {
    let key = match storage::read()? {
        Some(kept) => PlayerKey::read(&kept).map_err(|error| error.to_string())?,
        None => {
            let (key, bytes) = PlayerKey::new().map_err(|error| error.to_string())?;
            storage::write(&bytes)?;
            key
        }
    };
    Ok(HeldKey {
        key: Arc::new(key),
        _held: None,
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn kept_in(dir: &Path) -> Result<HeldKey, String> {
    let failed = |file: &Path, error: String| format!("{}: {error}", file.display());
    virtual_fs::create_dir_all(dir).map_err(|error| failed(dir, format!("{error:#}")))?;
    for nth in 1..=MAX_PLAYERS {
        let lock = dir.join(file_name(nth, "lock"));
        let Some(held) = try_lock_file(&lock).map_err(|error| failed(&lock, error.to_string()))?
        else {
            continue;
        };
        let file = dir.join(file_name(nth, "key"));
        let key = if virtual_fs::is_file(&file) {
            // One that cannot be read stays as it is: it may be readable again.
            let kept = virtual_fs::read_file(&file);
            let kept = kept.map_err(|error| failed(&file, format!("{error:#}")))?;
            PlayerKey::read(&kept).map_err(|error| failed(&file, error.to_string()))?
        } else {
            let (key, bytes) = PlayerKey::new().map_err(|error| error.to_string())?;
            virtual_fs::write_file_atomically(&file, &bytes)
                .map_err(|error| failed(&file, format!("{error:#}")))?;
            key
        };
        return Ok(HeldKey {
            key: Arc::new(key),
            _held: Some(held),
        });
    }
    Err(format!("{MAX_PLAYERS} games run at this machine already"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_player_keeps_their_key() {
        let place = tempfile::tempdir().expect("a folder");
        let dir = place.path().join("saves");
        let identity = |dir: Option<&Path>| key_in(dir).expect("entropy").key.identity();
        let first = identity(Some(&dir));
        assert_eq!(identity(Some(&dir)), first);
        assert_ne!(identity(Some(&place.path().join("another"))), first);
        assert_ne!(identity(None), identity(None));
    }

    #[test]
    fn games_at_one_machine_are_different_players() {
        let place = tempfile::tempdir().expect("a folder");
        let open = || key_in(Some(place.path())).expect("entropy");
        let (first, second) = (open(), open());
        let known = [first.key.identity(), second.key.identity()];
        assert_ne!(known[0], known[1]);
        drop((first, second));
        // The same ones the next time.
        let (first, second) = (open(), open());
        assert_eq!([first.key.identity(), second.key.identity()], known);
    }

    #[test]
    fn a_broken_key_is_left_alone() {
        let place = tempfile::tempdir().expect("a folder");
        let file = place.path().join(file_name(1, "key"));
        virtual_fs::write_file(&file, b"not a key").expect("writes");
        key_in(Some(place.path())).expect("they play anyway");
        assert_eq!(virtual_fs::read_file(&file).expect("reads"), b"not a key");
    }
}
