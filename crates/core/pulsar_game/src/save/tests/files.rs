//! What a plugin hears of the files of saved games.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use engine_backend::scene::game_process::SaveFilesRegistration;
use engine_fs::virtual_fs;

use super::{play, project, save};

/// What was said, by every test of this binary: each has a folder of its own.
static HEARD: Mutex<Vec<(PathBuf, String)>> = Mutex::new(Vec::new());

fn heard(saves: &Path, what: String) {
    HEARD.lock().unwrap().push((saves.to_owned(), what));
}

inventory::submit! {
    SaveFilesRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "test.save_files",
        written: |saves, name| {
            heard(saves, format!("{name}, {}", virtual_fs::is_file(&saves.join(name))));
        },
        deleted: |saves, name| {
            heard(saves, format!("no {name}, {}", virtual_fs::is_file(&saves.join(name))));
        },
    }
}

#[test]
fn a_plugin_hears_of_the_players_saves_only() {
    let dir = project();
    let elsewhere = tempfile::tempdir().unwrap();
    let mut game = play(dir.path());
    save(&mut game, "one");
    let answer = game.save_game_in(crate::save::SaveStore::at(elsewhere.path()), "host");
    game.tick_once();
    let waited = std::time::Duration::from_secs(10);
    assert_eq!(answer.recv_timeout(waited), Ok(Ok(())));
    game.delete_save("one");
    let saves = game.save_store().unwrap().dir().to_owned();
    // The end of the session waits for the saves.
    drop(game);
    let heard = HEARD.lock().unwrap();
    let of = |folder: &Path| -> Vec<&str> {
        let of = heard.iter().filter(|(saves, _)| saves == folder);
        of.map(|(_, what)| what.as_str()).collect()
    };
    assert_eq!(of(&saves), ["one.save, true", "no one.save, false"]);
    assert!(of(elsewhere.path()).is_empty());
}
