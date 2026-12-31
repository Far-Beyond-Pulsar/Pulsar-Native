//! A server is asked what it is by its address, without joining.

use std::sync::{Arc, Mutex};

use pulsar_events::builtin::ServerAnswered;

use super::status::ServerStatus;
use super::tests::{game, run_until, write_level};

#[test]
fn a_status_reads_back_and_nothing_else_does() {
    let status = ServerStatus::here(8, true);
    let bytes = status.bytes();
    assert_eq!(ServerStatus::read(&bytes), Some(status));
    assert_eq!(ServerStatus::read(&[]), None);
    assert_eq!(ServerStatus::read(&[9, 0, 0]), None, "another form");
    assert_eq!(ServerStatus::read(&[&bytes[..], &[0]].concat()), None);
}

#[test]
fn a_server_is_asked_by_its_address() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let before = pulsar_content::current();
    let project = tempfile::tempdir().expect("a folder");
    write_level(project.path(), "a.level", 0.0);
    pulsar_content::set_current(Some(pulsar_content::ContentRoot::project(project.path())));
    let mut server = game();
    server.request_level("a.level");
    server.tick_once();
    let address = server
        .serve(([127, 0, 0, 1], 0).into(), Some("secret"), Some(5))
        .expect("listens")
        .to_string();

    let mut games = vec![server, game()];
    let answers = Arc::new(Mutex::new(Vec::new()));
    let heard = answers.clone();
    std::mem::forget(
        games[1]
            .events
            .bus()
            .subscribe(move |event: &ServerAnswered| heard.lock().unwrap().push(event.clone())),
    );
    games[1].ask_server(&address);
    run_until(&mut games, "an answer", |_| {
        !answers.lock().unwrap().is_empty()
    });

    let answer = answers.lock().unwrap().remove(0);
    assert_eq!(answer.address, address);
    assert_eq!(answer.error, "");
    assert!(answer.compatible);
    assert!(answer.password);
    assert_eq!((answer.players, answer.max_players), (0, 5));

    // Somebody joins, and the number goes up.
    let mut joiner = game();
    joiner.connect(&address, Some("secret")).expect("sets out");
    games.push(joiner);
    run_until(&mut games, "a player is in", |games| {
        games[0].server_player_loads().len() == 1
    });
    games[1].ask_server(&address);
    run_until(&mut games, "an answer", |_| {
        !answers.lock().unwrap().is_empty()
    });
    assert_eq!(answers.lock().unwrap().remove(0).players, 1);

    games[1].ask_server("no-such-host.invalid:7777");
    games[1].tick_once();
    let answer = answers.lock().unwrap().remove(0);
    assert!(!answer.error.is_empty());
    assert!(!answer.compatible);
    pulsar_content::set_current(before);
}
