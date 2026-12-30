//! Every player ends up with what a component's log has, whenever they join.

use std::time::{Duration, Instant};

use pulsar_content::ContentRoot;

use super::tests::{game, run_until, write_level};
use crate::logs::diary::{lines, write};
use crate::tick::TickLoop;

/// Who writes on the server.
const ME: u32 = 7;

#[test]
fn who_joins_late_has_all_of_a_log_and_of_this_level_only() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = tempfile::tempdir().expect("a folder");
    write_level(project.path(), "a.level", 10.0);
    write_level(project.path(), "b.level", 20.0);
    let before = pulsar_content::current();
    pulsar_content::set_current(Some(ContentRoot::project(project.path())));

    let mut server = game();
    server.request_level("a.level");
    server.tick_once();
    write(&server, "door", ME, 0..3);
    let address = server
        .host(([127, 0, 0, 1], 0).into(), None)
        .expect("listens")
        .to_string();
    let join = || {
        let mut client = game();
        client.connect(&address, None).expect("connects");
        client
    };
    let in_level = |level: &'static str| {
        move |g: &[TickLoop]| g.iter().all(|game| game.current_level() == Some(level))
    };
    let mut games = vec![server, join()];
    run_until(
        &mut games,
        "the player loads the level",
        in_level("a.level"),
    );

    // What comes before the component is here waits for it, in order.
    write(&games[0], "door", ME, 3..5);
    let until = Instant::now() + Duration::from_millis(300);
    run_until(&mut games, "a while", |_| Instant::now() > until);
    write(&games[1], "door", ME, []);
    write(&games[0], "lamp", ME, [7]);
    run_until(&mut games, "the player has the log", |g| {
        lines(&g[1], "door") == [0, 1, 2, 3, 4]
    });

    // Far more than one message holds, or than is sent at once.
    write(&games[0], "door", ME, 5..400_000);
    games.push(join());
    run_until(&mut games, "someone joins late", in_level("a.level"));
    write(&games[2], "door", ME, []);
    write(&games[2], "lamp", ME, []);
    run_until(&mut games, "everyone has all of it", |g| {
        g[1..]
            .iter()
            .all(|player| lines(player, "door").len() >= 400_000)
    });
    assert!(lines(&games[1], "door").into_iter().eq(0..400_000));
    assert!(lines(&games[2], "door").into_iter().eq(0..400_000));
    assert_eq!(lines(&games[2], "lamp"), [7], "each object has its own");

    // Another level has other logs.
    games[0].request_level("b.level");
    games[0].tick_once();
    write(&games[0], "door", ME, [1]);
    run_until(
        &mut games,
        "everyone is in the next level",
        in_level("b.level"),
    );
    for player in &games[1..] {
        write(player, "door", ME, []);
    }
    run_until(&mut games, "they have the log of that one", |g| {
        g[1..]
            .iter()
            .all(|player| !lines(player, "door").is_empty())
    });
    assert!(games[1..].iter().all(|g| lines(g, "door") == [1]));
    pulsar_content::set_current(before);
}

/// Loading an older save takes entries back, for who stayed in the level and
/// for who comes after.
#[test]
fn an_older_save_takes_a_log_back() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = tempfile::tempdir().expect("a folder");
    let saves = tempfile::tempdir().expect("a folder");
    write_level(project.path(), "a.level", 10.0);
    let before = pulsar_content::current();
    pulsar_content::set_current(Some(ContentRoot::project(project.path())));

    let mut server = game();
    server.set_save_dir(saves.path());
    server.request_level("a.level");
    server.tick_once();
    write(&server, "door", ME, []);
    write(&server, "lamp", ME, [7]);
    let address = server
        .host(([127, 0, 0, 1], 0).into(), None)
        .expect("listens")
        .to_string();
    let join = |games: &mut Vec<TickLoop>| {
        let mut client = game();
        client.connect(&address, None).expect("connects");
        games.push(client);
        run_until(games, "a player loads the level", |g| {
            g.last().unwrap().current_level() == Some("a.level")
        });
        let player = games.last().unwrap();
        write(player, "door", ME, []);
        write(player, "lamp", ME, []);
    };
    let mut games = vec![server];
    join(&mut games);
    let all_have = |games: &mut Vec<TickLoop>, wanted: &[u32]| {
        run_until(games, "all have the same", |g| {
            g.iter()
                .all(|game| lines(game, "door") == wanted && lines(game, "lamp") == [7])
        });
    };
    let save = |games: &mut Vec<TickLoop>, slot: &str| {
        games[0].save_game(slot);
        run_until(games, "it is saved", |g| {
            g[0].save_store().unwrap().info(slot).is_ok()
        });
    };
    save(&mut games, "empty");
    write(&games[0], "door", ME, 0..3);
    all_have(&mut games, &[0, 1, 2]);
    save(&mut games, "three");
    write(&games[0], "door", ME, 3..5);
    all_have(&mut games, &[0, 1, 2, 3, 4]);

    games[0].load_game("three");
    all_have(&mut games, &[0, 1, 2]);
    // Who goes on from there is another author.
    write(&games[0], "door", ME + 1, [9]);
    join(&mut games);
    all_have(&mut games, &[0, 1, 2, 9]);

    // Back to before anything was written, and on at once.
    games[0].load_game("empty");
    all_have(&mut games, &[]);
    write(&games[0], "door", ME + 2, [1]);
    join(&mut games);
    all_have(&mut games, &[1]);
    pulsar_content::set_current(before);
}

/// The level that is played starts over, as it does for a game that begins to
/// host in it: its players hear that what was written in it is gone.
#[test]
fn a_level_that_starts_over_has_new_logs() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = tempfile::tempdir().expect("a folder");
    write_level(project.path(), "a.level", 10.0);
    let before = pulsar_content::current();
    pulsar_content::set_current(Some(ContentRoot::project(project.path())));
    let port = std::net::UdpSocket::bind("127.0.0.1:0")
        .and_then(|socket| socket.local_addr())
        .expect("a port")
        .port();

    // Alone at first, it hosts in the level that it plays.
    let mut server = game();
    server.request_level("a.level");
    server.tick_once();
    write(&server, "door", ME, 0..3);
    server.host_session(port, "", "");
    let mut player = game();
    player
        .connect(&format!("127.0.0.1:{port}"), None)
        .expect("connects");
    let mut games = vec![server, player];
    run_until(&mut games, "both play the level that began again", |g| {
        g[1].current_level() == Some("a.level") && lines(&g[0], "door").is_empty()
    });
    write(&games[1], "door", ME, []);
    let both_have = |games: &mut Vec<TickLoop>, wanted: &[u32]| {
        run_until(games, "both have the same", |g| {
            g.iter().all(|game| lines(game, "door") == wanted)
        });
    };
    write(&games[0], "door", ME + 1, [10, 11]);
    both_have(&mut games, &[10, 11]);

    // With a player in it, and as many new entries as there were, or none.
    let start_over = |games: &mut Vec<TickLoop>| {
        games[0].request_level("a.level");
        games[0].tick_once();
        assert!(lines(&games[0], "door").is_empty());
    };
    start_over(&mut games);
    write(&games[0], "door", ME + 2, [20, 21]);
    both_have(&mut games, &[20, 21]);
    start_over(&mut games);
    write(&games[0], "door", ME, []);
    both_have(&mut games, &[]);
    pulsar_content::set_current(before);
}
