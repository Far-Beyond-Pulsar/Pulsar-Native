//! The running game's side of hot reload (feature `hot-reload`, which a build
//! made to ship never has): between two ticks it loads the code the editor
//! sends, or saves for the build that takes over from it.
//! `docs/public/docs/engine-dev/building/hot-reload.md` has the whole of it.

use std::sync::mpsc::{Receiver, TryRecvError};

use pulsar_hot_reload::game::{apply, Editor};
use pulsar_hot_reload::{FromGame, ToGame, RESTORE, RESTORE_SLOT};

use crate::save::SaveStore;
use crate::tick::TickLoop;

/// The editor a game follows, and what it still owes it.
pub(crate) struct HotReload {
    editor: Editor,
    saving: Option<Receiver<Result<(), String>>>,
}

/// Follow the editor that started this game, and go on from where the build
/// before this one was, when it says so.
pub(crate) fn go_on(game: &mut TickLoop) {
    game.hot_reload = Editor::connect().map(|editor| HotReload {
        editor,
        saving: None,
    });
    if let Some(folder) = std::env::var_os(RESTORE) {
        std::env::remove_var(RESTORE);
        game.load_game_from(SaveStore::at(folder), RESTORE_SLOT);
    }
}

impl TickLoop {
    /// Do what the editor asked for since the last tick.
    pub(crate) fn follow_editor(&mut self) {
        let Some(mut link) = self.hot_reload.take() else {
            return;
        };
        while let Some(message) = link.editor.next() {
            match message {
                ToGame::Patch(table) => {
                    let patched = apply(table);
                    if let Err(error) = &patched {
                        tracing::error!("Hot reload: the changed code was not loaded: {error}");
                    }
                    link.editor.say(&FromGame::Patched(patched));
                }
                ToGame::Save(folder) => {
                    link.saving = Some(self.save_game_in(SaveStore::at(folder), RESTORE_SLOT));
                    // A paused game runs no tick, and the save is made in one.
                    if self.is_paused() {
                        self.step(2);
                    }
                }
                ToGame::Quit => self.control().request_quit(),
            }
        }
        if let Some(saving) = &link.saving {
            let saved = match saving.try_recv() {
                Ok(saved) => Some(saved),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err("the save was dropped".to_owned())),
            };
            if let Some(saved) = saved {
                link.saving = None;
                link.editor.say(&FromGame::Saved(saved));
            }
        }
        self.hot_reload = Some(link);
    }
}
