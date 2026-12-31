//! A game on a disk that has no room for the next save. A limit on how large a
//! file may grow stands in for the disk: a write past it fails in its middle, as
//! on a full disk. The limit is a whole process's, so the game is another run of
//! this program.

use std::sync::{Arc, Mutex};

use pulsar_events::builtin::GameSaved;

use super::{play, project, save, vaults};
use crate::tick::TickLoop;

const GAME: &str = "save::tests::disk_full::the_game_on_a_full_disk";

#[test]
fn a_full_disk_costs_no_saved_game() {
    // In blocks of 512 or 1024 bytes, by the shell. The signal of the limit
    // would end the program where a full disk only fails the write.
    let output = std::process::Command::new("sh")
        .args(["-c", "trap '' XFSZ; ulimit -f 64; exec \"$0\" \"$@\""])
        .arg(std::env::current_exe().unwrap())
        .args([GAME, "--exact", "--ignored", "--nocapture"])
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stdout);
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{said}\n{errors}");
    assert!(said.contains("1 passed"), "{said}");
}

/// Text that no compression makes much smaller.
fn noise(length: usize) -> String {
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let letters = std::iter::repeat_with(|| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        char::from(b' ' + (state >> 32) as u8 % 90)
    });
    letters.take(length).collect()
}

fn set_vault(game: &TickLoop, coins: i32, label: String) {
    let mut store = game.scene_store.write();
    let (instance, _) = vaults(&store.world, "crate")[0];
    let mut vault = store
        .world
        .get_mut::<super::VaultComponent>(instance)
        .unwrap();
    (vault.coins, vault.label) = (coins, label);
}

#[test]
#[ignore = "run by a_full_disk_costs_no_saved_game, with a limit on the size of files"]
fn the_game_on_a_full_disk() {
    let dir = project();
    let mut game = play(dir.path());
    let heard = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&heard);
    let _saved = game.events.bus().subscribe(move |e: &GameSaved| {
        log.lock().unwrap().push(e.error.clone());
    });
    for coins in [1, 2] {
        set_vault(&game, coins, "small".into());
        save(&mut game, "s");
    }
    let store = game.save_store().unwrap();
    let files = |extension: &str| std::fs::read(store.dir().join(extension)).unwrap();
    let before = [files("s.save"), files("s.save.old")];

    set_vault(&game, 3, noise(400_000));
    game.save_game("s");
    for _ in 0..3 {
        game.tick_once();
    }
    let heard_first = std::mem::take(&mut *heard.lock().unwrap());
    let errors: Vec<bool> = heard_first.iter().map(|error| !error.is_empty()).collect();
    assert_eq!(errors, [false, false, true], "{heard_first:?}");
    assert_eq!(before, [files("s.save"), files("s.save.old")]);
    assert_eq!(std::fs::read_dir(store.dir()).unwrap().count(), 2);

    // There is room again.
    set_vault(&game, 4, "small".into());
    save(&mut game, "s");
    assert_eq!(before[0], files("s.save.old"));
    let mut again = super::load(dir.path(), "s");
    again.tick_once();
    let world = &again.scene_store.read().world;
    assert_eq!(vaults(world, "crate")[0].1.coins, 4);
}
