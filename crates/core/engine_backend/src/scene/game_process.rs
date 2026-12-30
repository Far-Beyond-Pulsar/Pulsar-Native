//! What a plugin does around a whole standalone game, and with the files it
//! saves: a store's client starts before the game has a window and stops when
//! everything is saved ([`GameProcessRegistration`]), and takes the saved
//! games to the player's other computers ([`SaveFilesRegistration`]).
//!
//! A session's own hooks are in [`super::game_hooks`]. These do not run for
//! Play in the editor, whose process is the editor's, nor for a headless run
//! or a dedicated server, which have no player.

use std::path::Path;

/// The game that is starting.
#[derive(Clone, Copy, Debug)]
pub struct GameProcess<'a> {
    /// Where it keeps its saved games. The folder may not exist yet.
    pub saves: &'a Path,
    /// A shipped game, not one run from its project.
    pub packaged: bool,
}

/// Whether the game goes on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GameStart {
    Continue,
    /// Something else starts the game in its place: this process ends.
    Leave,
}

/// A plugin's part in the process of a game with a window.
///
/// How others do it: another engine's online subsystems load as modules in the
/// engine's `PreInit`, before the renderer; Bevy's plugins `build` before the
/// window exists.
pub struct GameProcessRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Its stable id in the plugin catalog (`<kind>.<what>`); hooks run in
    /// name order.
    pub name: &'static str,
    /// The project's settings are loaded; there is no window, GPU device or
    /// tick loop, and nothing has read a saved game.
    pub start: fn(game: &GameProcess<'_>) -> GameStart,
    /// The window is closed, the session is over and every save is written.
    /// Runs only after its own `start`, whatever that answered.
    pub stop: fn(),
}

impl pulsar_plugins::Contribution for GameProcessRegistration {
    const CATEGORY: &'static str = "game.process";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(GameProcessRegistration);

/// The hooks that started; dropped, they stop in reverse order.
#[must_use = "the hooks stop when this is dropped"]
pub struct GameProcessHooks(Vec<&'static GameProcessRegistration>);

impl GameProcessHooks {
    /// Start every enabled hook for `game`. `None`: one of them starts the
    /// game elsewhere, and this process is to end.
    pub fn start(game: &GameProcess<'_>) -> Option<Self> {
        let mut hooks: Vec<_> = pulsar_plugins::registered::<GameProcessRegistration>().collect();
        hooks.sort_by_key(|hook| hook.name);
        let mut started = Self(Vec::with_capacity(hooks.len()));
        for hook in hooks {
            started.0.push(hook);
            if (hook.start)(game) == GameStart::Leave {
                tracing::info!(hook = hook.name, "The game is started elsewhere");
                return None;
            }
        }
        Some(started)
    }
}

impl Drop for GameProcessHooks {
    fn drop(&mut self) {
        for hook in self.0.drain(..).rev() {
            (hook.stop)();
        }
    }
}

/// What a plugin does with a saved game once it is on the disk: a copy of it
/// goes to the player's other computers. Only the game's own slots; what a
/// host saves elsewhere for itself is not the player's.
///
/// Both run on the thread that writes the saves, before `GameSaved` is
/// published, so they may wait for the disk and not for a network.
pub struct SaveFilesRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Its stable id in the plugin catalog (`<kind>.<what>`).
    pub name: &'static str,
    /// The file `name` in the folder of the saves was written.
    pub written: fn(saves: &Path, name: &str),
    /// The player deleted the save in the file `name`.
    pub deleted: fn(saves: &Path, name: &str),
}

impl pulsar_plugins::Contribution for SaveFilesRegistration {
    const CATEGORY: &'static str = "game.save_files";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(SaveFilesRegistration);

/// Tell every enabled [`SaveFilesRegistration`] that `name` was written.
pub fn save_written(saves: &Path, name: &str) {
    for hook in pulsar_plugins::registered::<SaveFilesRegistration>() {
        (hook.written)(saves, name);
    }
}

/// Tell every enabled [`SaveFilesRegistration`] that `name` was deleted.
pub fn save_deleted(saves: &Path, name: &str) {
    for hook in pulsar_plugins::registered::<SaveFilesRegistration>() {
        (hook.deleted)(saves, name);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    static LOG: Mutex<Vec<&str>> = Mutex::new(Vec::new());

    fn log(what: &'static str) {
        LOG.lock().unwrap().push(what);
    }

    inventory::submit! {
        GameProcessRegistration {
            origin: pulsar_plugins::engine_origin!(),
            name: "test.b",
            start: |game| {
                log("start b");
                match game.packaged {
                    true => GameStart::Leave,
                    false => GameStart::Continue,
                }
            },
            stop: || log("stop b"),
        }
    }
    inventory::submit! {
        GameProcessRegistration {
            origin: pulsar_plugins::engine_origin!(),
            name: "test.a",
            start: |_| {
                log("start a");
                GameStart::Continue
            },
            stop: || log("stop a"),
        }
    }

    /// One test, since both games write to the one log.
    #[test]
    fn what_started_stops_in_reverse_and_a_hook_may_end_the_game() {
        let game = |packaged| GameProcess {
            saves: Path::new("saves"),
            packaged,
        };
        let expected = ["start a", "start b", "stop b", "stop a"];
        let hooks = GameProcessHooks::start(&game(false));
        assert_eq!(*LOG.lock().unwrap(), expected[..2]);
        assert!(hooks.is_some());
        drop(hooks);
        assert_eq!(std::mem::take(&mut *LOG.lock().unwrap()), expected);

        assert!(GameProcessHooks::start(&game(true)).is_none());
        assert_eq!(*LOG.lock().unwrap(), expected);
    }
}
