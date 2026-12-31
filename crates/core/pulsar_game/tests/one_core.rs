//! A device with one core to spare: a game with one task worker and a compute
//! pool of one thread runs, ends, and leaves no thread or open handle behind. Its own test
//! binary: the compute pool is one per process.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use pulsar_core::TickMode;
use pulsar_game::tick::TickLoop;

fn run_a_game(ran: &std::sync::Arc<AtomicUsize>) {
    let step = TickMode::Fixed {
        dt: Duration::from_millis(20),
    };
    let mut game = TickLoop::new(step, 1);
    // A background task and parallel work both finish on the single threads.
    let (send, done) = mpsc::channel();
    let ran = std::sync::Arc::clone(ran);
    game.tasks.fire(async move {
        ran.fetch_add(1, Ordering::SeqCst);
        let (left, right) = rayon::join(|| 1, || 2);
        send.send(left + right).unwrap();
    });
    for _ in 0..10 {
        game.tick_once();
    }
    assert_eq!(done.recv_timeout(Duration::from_secs(20)), Ok(3));

    // A task that never finishes is cancelled with the game, not left running.
    let held = std::sync::Arc::new(());
    let kept = std::sync::Arc::clone(&held);
    game.tasks.fire(async move {
        let _kept = kept;
        std::future::pending::<()>().await;
    });
    game.end_session();
    drop(game);
    assert_eq!(std::sync::Arc::strong_count(&held), 1, "cancelled");
}

/// How many threads (`task`) or open files and sockets (`fd`) the process has.
// Real machine: the process's own lists, not project files.
#[cfg(target_os = "linux")]
#[expect(clippy::disallowed_methods)]
fn held(what: &str) -> usize {
    std::fs::read_dir(format!("/proc/self/{what}"))
        .unwrap()
        .count()
}

#[test]
fn a_game_runs_on_one_worker_and_leaves_nothing_behind() {
    editor_task_queue::pools::install_rayon_global(Some(1)).expect("the first use of rayon");
    let ran = std::sync::Arc::new(AtomicUsize::new(0));
    // The first run starts what lives as long as the process does.
    run_a_game(&ran);
    #[cfg(target_os = "linux")]
    let before = {
        std::thread::sleep(Duration::from_millis(500));
        (held("task"), held("fd"))
    };
    for _ in 0..3 {
        run_a_game(&ran);
    }
    assert_eq!(ran.load(Ordering::SeqCst), 4);
    #[cfg(target_os = "linux")]
    {
        // A joined thread leaves the list a moment after its join returns.
        let settled = (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(50));
            held("task") <= before.0 && held("fd") <= before.1
        });
        assert!(
            settled,
            "{} threads and {} handles, {before:?} after the first game",
            held("task"),
            held("fd")
        );
    }
}
