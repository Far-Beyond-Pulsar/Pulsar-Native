//! Every way a session can fail says which kind it is, and neither what a game
//! is told nor what is logged holds a password.
//!
//! The sessions run in a process of their own
//! ([`the_sessions_that_fail`]), so that all of its log can be read.

use std::process::Command;
use std::sync::{Arc, Mutex};

use pulsar_events::builtin::{SessionEnded, SessionStarted};

use super::tests::{game, run_until, write_level};
use super::{FailureKind, SessionState};
use crate::tick::TickLoop;

/// Passwords that must appear nowhere.
const RIGHT: &str = "right-4f1d9c-secret";
const WRONG: &str = "wrong-8b72aa-secret";
/// Set in the process that runs the sessions.
const RUN: &str = "PULSAR_FAILING_SESSIONS";

#[test]
fn a_refusal_has_its_kind() {
    use super::failure::{FULL, NO_PROOF, OTHER_VERSION};
    assert_eq!(FailureKind::of_refusal(FULL), FailureKind::Full);
    assert_eq!(FailureKind::of_refusal(OTHER_VERSION), FailureKind::Version);
    assert_eq!(FailureKind::of_refusal(NO_PROOF), FailureKind::Identity);
    // What a game or its moderator says in their own words.
    assert_eq!(FailureKind::of_refusal("Be nice"), FailureKind::TurnedAway);
}

/// The kind and the words of every `SessionStarted` and `SessionEnded`.
type Heard = Arc<Mutex<Vec<(String, String)>>>;

fn listen(game: &TickLoop) -> Heard {
    let heard = Heard::default();
    let (started, ended) = (heard.clone(), heard.clone());
    // It listens as long as the test runs.
    std::mem::forget(game.events.bus().subscribe(move |event: &SessionStarted| {
        let said = (event.kind.clone(), event.error.clone());
        started.lock().unwrap().push(said);
    }));
    std::mem::forget(game.events.bus().subscribe(move |event: &SessionEnded| {
        let said = (event.kind.clone(), event.reason.clone());
        ended.lock().unwrap().push(said);
    }));
    heard
}

fn kinds(heard: &Heard) -> Vec<String> {
    let heard = heard.lock().unwrap();
    heard.iter().map(|(kind, _)| kind.clone()).collect()
}

#[test]
#[ignore = "started by the test that reads its log"]
fn the_sessions_that_fail() {
    if std::env::var_os(RUN).is_none() {
        return;
    }
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .try_init();
    let project = tempfile::tempdir().expect("a folder");
    write_level(project.path(), "a.level", 0.0);
    pulsar_content::set_current(Some(pulsar_content::ContentRoot::project(project.path())));
    let start = |level: bool| {
        let mut game = game();
        if level {
            game.request_level("a.level");
            game.tick_once();
        }
        game
    };

    let mut server = start(true);
    let address = server
        .serve(([127, 0, 0, 1], 0).into(), Some(RIGHT), Some(1))
        .expect("listens")
        .to_string();
    let mut games = vec![server];
    for _ in 0..3 {
        games.push(start(false));
    }
    let heard: Vec<Heard> = games.iter().map(listen).collect();

    games[1].join_session("no-such-host.invalid:7777", RIGHT, None);
    games[1].tick_once();
    assert_eq!(kinds(&heard[1]), ["address"]);
    games[1].join_session(&address, WRONG, None);
    run_until(&mut games, "the wrong password gets no answer", |_| {
        kinds(&heard[1]).len() == 2
    });
    assert_eq!(kinds(&heard[1])[1], "no_answer");

    games[2].join_session(&address, RIGHT, None);
    games[2].join_session(&address, RIGHT, None);
    games[2].tick_once();
    assert_eq!(kinds(&heard[2]), ["busy"]);
    run_until(&mut games, "the first player is in", |g| {
        super::standing(&g[2].scene_store.read().world).state == SessionState::Joined
    });
    games[3].join_session(&address, RIGHT, None);
    run_until(&mut games, "there is no room for the next", |_| {
        !kinds(&heard[3]).is_empty()
    });
    assert_eq!(kinds(&heard[3]), ["full"]);

    // The server ends the session.
    games[0].leave_session("a.level");
    run_until(&mut games, "the player hears of it", |_| {
        kinds(&heard[2]).last().is_some_and(|kind| kind == "closed")
    });
    for heard in heard {
        for (kind, words) in heard.lock().unwrap().iter() {
            println!("told: {kind}: {words}");
        }
    }
}

#[test]
fn neither_events_nor_the_log_hold_a_password() {
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["net::failure_tests::the_sessions_that_fail", "--exact"])
        .args(["--ignored", "--nocapture"])
        .env(RUN, "1")
        .output()
        .unwrap();
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.status.success(), "{said}");
    // There is a log, and it is the one of these sessions.
    assert!(
        said.contains("Joining") && said.contains("told: full"),
        "{said}"
    );
    for password in [RIGHT, WRONG] {
        assert!(!said.contains(password), "a password was written: {said}");
    }
}
