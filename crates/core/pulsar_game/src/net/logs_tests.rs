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
