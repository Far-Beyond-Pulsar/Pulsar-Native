//! What players say, from one game to the others.

use std::time::{Duration, Instant};

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::SceneWorldExt as _;
use pulsar_scene_model::talk::{self, Heard, Speaker};
use pulsar_scene_model::Transform;
use pulsar_scenedb::Entity;
use pulsar_traits::builtin::PLAYER_CHARACTER_ROLE;

use crate::tick::TickLoop;

#[path = "../scripting/test_fixtures.rs"]
mod fixtures;

fn run_until(games: &mut [TickLoop], what: &str, mut done: impl FnMut(&[TickLoop]) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done(games) {
        assert!(Instant::now() < deadline, "timed out: {what}");
        for game in games.iter_mut() {
            game.tick_once();
        }
        std::thread::sleep(Duration::from_millis(3));
    }
}

/// The character of `player` on the server.
fn character(server: &TickLoop, player: i64) -> Option<Entity> {
    let driver = server.scripts.as_ref()?.lock().ok()?;
    driver.role_of(PLAYER_CHARACTER_ROLE, Some(player))
}

/// Have the characters stand at `x`, and be heard as `speaker` says.
fn stand(server: &TickLoop, player: i64, x: f64, speaker: Speaker) {
    let character = character(server, player).expect("spawned");
    let mut store = server.scene_store.write_traced();
    let mut transform = store.world.get_mut::<Transform>(character).expect("alive");
    transform.get_mut().position = [x, 0.0, 0.0];
    drop(transform);
    store.world.insert(character, speaker);
}

/// What each game hears of `packet`, which `from` says until somebody does.
fn hear(games: &mut [TickLoop], from: usize, packet: u8) -> Vec<Option<Heard>> {
    let mut heard = vec![None; games.len()];
    let mut settled = None;
    run_until(games, "somebody hears it", |games| {
        let mut store = games[from].scene_store.write_traced();
        assert!(talk::say(&mut store.world, vec![packet, from as u8]));
        drop(store);
        for (heard, game) in heard.iter_mut().zip(games) {
            let new = talk::take_heard(&mut game.scene_store.write_traced().world);
            if let Some(new) = new.into_iter().find(|new| new.packet[0] == packet) {
                *heard = Some(new);
            }
        }
        // A moment more, for one who should not.
        let anybody = heard.iter().any(Option::is_some);
        let since = anybody.then(|| *settled.get_or_insert_with(Instant::now));
        since.is_some_and(|since| since.elapsed() > Duration::from_millis(300))
    });
    heard
}

#[test]
fn players_hear_who_is_near_and_who_is_on_their_channel() {
    let project = fixtures::role_project();
    let start = || {
        pulsar_settings::register_all_settings(engine_state::settings::global_config());
        let level = fixtures::level(project.path(), &[]);
        let (mut game, _) = fixtures::standalone(project.path(), &level);
        game.set_world_roles(fixtures::all_roles());
        game
    };
    let mut server = start();
    assert!(!talk::is_connected(&server.scene_store.read_traced().world));
    let address = server
        .host(([127, 0, 0, 1], 0).into(), None)
        .expect("listens")
        .to_string();
    let mut games = vec![server];
    for player in 1..4 {
        let mut client = start();
        client.connect(&address, None).expect("connects");
        games.push(client);
        run_until(&mut games, "a player joins", |games| {
            let world = &games[player].scene_store.read_traced().world;
            character(&games[0], player as i64).is_some() && talk::is_connected(world)
        });
    }
    let near = |channel: &str| Speaker {
        reach: 20.0,
        channel: channel.to_owned(),
    };
    // The one who hosts, one beside them, and two far away.
    stand(&games[0], 0, 0.0, near("red"));
    stand(&games[0], 1, 5.0, near(""));
    stand(&games[0], 2, 400.0, near("red"));
    stand(&games[0], 3, 9_000.0, near(""));

    let id = |game: &TickLoop, entity: Option<Entity>| {
        let store = game.scene_store.read_traced();
        store.world.stable_id_of(entity?).map(str::to_owned)
    };
    let heard = hear(&mut games, 1, 1);
    let by_host = heard[0].as_ref().expect("they stand beside them");
    assert_eq!((by_host.player, by_host.by_channel), (1, false));
    assert_eq!(by_host.packet, [1, 1]);
    assert_eq!(by_host.character, character(&games[0], 1));
    assert_eq!(heard[1..], [None, None, None]);

    let heard = hear(&mut games, 0, 2);
    let beside = heard[1].as_ref().expect("beside");
    assert_eq!((beside.player, beside.by_channel), (0, false));
    let theirs = id(&games[1], beside.character);
    assert!(theirs.is_some(), "the character is there too");
    assert_eq!(theirs, id(&games[0], character(&games[0], 0)));
    let far = heard[2].as_ref().expect("on their channel");
    assert_eq!((far.player, far.by_channel), (0, true));
    assert_eq!((&heard[0], &heard[3]), (&None, &None));

    // A character that is no speaker, though its machine sends.
    let quiet = character(&games[0], 1).expect("spawned");
    let mut store = games[0].scene_store.write_traced();
    store.world.remove::<Speaker>(quiet);
    drop(store);
    let mut late = 0;
    let until = Instant::now() + Duration::from_millis(600);
    run_until(&mut games, "a moment", |games| {
        talk::say(&mut games[1].scene_store.write_traced().world, vec![3]);
        let new = talk::take_heard(&mut games[0].scene_store.write_traced().world);
        // What was on its way.
        late += usize::from(until - Instant::now() < Duration::from_millis(300)) * new.len();
        Instant::now() > until
    });
    assert_eq!(late, 0);
}
