//! The match as the players of a session see it.

use std::time::{Duration, Instant};

use engine_backend::scene::lock::SceneLockExt as _;

use crate::scripting::driver::match_state::MatchClock;
use crate::scripting::test_fixtures as fixtures;
use crate::tick::TickLoop;

fn start(root: &std::path::Path) -> TickLoop {
    pulsar_settings::register_all_settings(engine_state::settings::global_config());
    let level = fixtures::level(root, &[]);
    let (mut game, _) = fixtures::standalone(root, &level);
    game.set_world_roles(fixtures::all_roles());
    game
}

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

/// The phase and result `game` has.
fn state(game: &TickLoop) -> Option<(String, Option<bool>)> {
    let store = game.scene_store.read_traced();
    let (_, clock) = store.world.query::<&MatchClock>().next()?;
    Some((clock.phase.clone(), clock.ended.map(|(_, won)| won)))
}

fn is(game: &TickLoop, phase: &str, won: Option<bool>) -> bool {
    state(game) == Some((phase.to_owned(), won))
}

fn set_phase(game: &TickLoop, phase: &str) {
    let mut store = game.scene_store.write_traced();
    let mut driver = game.scripts.as_ref().expect("scripts").lock().expect("ok");
    driver.set_match_phase(&mut store.world, phase.to_owned());
}

fn join(games: &mut Vec<TickLoop>, root: &std::path::Path, address: &str) {
    let mut client = start(root);
    client.connect(address, None).expect("connects");
    games.push(client);
}

#[test]
fn players_hear_the_phase_the_clock_and_the_result() {
    let project = fixtures::role_project();
    let root = project.path();
    let mut server = start(root);
    let address = server
        .host(([127, 0, 0, 1], 0).into(), None)
        .expect("listens")
        .to_string();
    let mut games = vec![server];
    join(&mut games, root, &address);
    run_until(&mut games, "the first phase", |g| {
        is(&g[1], "playing", None)
    });

    set_phase(&games[0], "overtime");
    run_until(&mut games, "the next phase", |g| {
        is(&g[1], "overtime", None)
    });
    // Only the server decides.
    set_phase(&games[1], "cheating");
    assert!(is(&games[1], "overtime", None));

    {
        let game = &games[0];
        let mut store = game.scene_store.write_traced();
        let mut driver = game.scripts.as_ref().expect("scripts").lock().expect("ok");
        driver.end_match(&mut store.world, true);
    }
    run_until(&mut games, "the result", |g| is(&g[1], "over", Some(true)));

    join(&mut games, root, &address);
    run_until(&mut games, "a late joiner", |g| {
        is(&g[2], "over", Some(true))
    });
}
