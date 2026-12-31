//! What play changed in the scenery of a streaming level, for the players of a
//! session.

use std::time::{Duration, Instant};

use super::streaming::{despawn, go_to, present, streaming_project};
use super::*;

fn run_until(games: &mut [TickLoop], what: &str, done: impl Fn(&[TickLoop]) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done(games) {
        assert!(Instant::now() < deadline, "timed out: {what}");
        for game in games.iter_mut() {
            game.tick_once();
        }
        std::thread::sleep(Duration::from_millis(3));
    }
}

fn height(game: &TickLoop, id: &str) -> Option<f64> {
    let store = game.scene_store.read();
    let object = store.world.entity_for(id)?;
    Some(store.world.get::<Transform>(object)?.load().position[1])
}

/// `None` while it is on its way in.
fn coins(game: &TickLoop, id: &str) -> Option<i32> {
    let store = game.scene_store.read();
    store.world.entity_for(id)?;
    vaults(&store.world, id)
        .first()
        .map(|(_, vault)| vault.coins)
}

fn give(game: &TickLoop, id: &str, coins: i32) {
    let mut store = game.scene_store.write();
    let (vault, _) = vaults(&store.world, id)[0];
    store.world.get_mut::<VaultComponent>(vault).unwrap().coins = coins;
}

/// Also what was changed in the game that the server goes on from, which the
/// players' copy of the level does not have.
#[test]
fn players_see_the_scenery_as_play_left_it() {
    let project = streaming_project();
    let mut before = play(project.path());
    give(&before, "n3", 30);
    despawn(&before, "n4");
    save(&mut before, "before");
    drop(before);

    let mut server = load(project.path(), "before");
    let address = server.host(([127, 0, 0, 1], 0).into(), None).unwrap();
    let address = address.to_string();
    let join = || {
        let mut player = new_game(project.path());
        player.connect(&address, None).unwrap();
        player
    };
    let mut games = vec![server, join()];
    let is_as_saved = |game: &TickLoop| coins(game, "n3") == Some(30) && !present(game, "n4");
    run_until(&mut games, "a player has what was saved", |g| {
        is_as_saved(&g[1])
    });
    assert_eq!(coins(&games[1], "n5"), Some(1), "as in the level");

    {
        let store = games[0].scene_store.read();
        move_to(&store.world, "n1", [10.0, 2.0, 0.0]);
    }
    give(&games[0], "n2", 20);
    despawn(&games[0], "n5");
    run_until(&mut games, "and what is changed now", |g| {
        height(&g[1], "n1") == Some(2.0) && coins(&g[1], "n2") == Some(20) && !present(&g[1], "n5")
    });

    // Who joins late has it too, also when nothing of it is in the server's
    // world any more.
    go_to(&mut games[0], 900.0);
    run_until(&mut games[..1], "the server's view is elsewhere", |g| {
        !present(&g[0], "n1")
    });
    games.push(join());
    run_until(&mut games, "a late player", |g| {
        is_as_saved(&g[2])
            && height(&g[2], "n1") == Some(2.0)
            && coins(&g[2], "n2") == Some(20)
            && !present(&g[2], "n5")
    });
}
