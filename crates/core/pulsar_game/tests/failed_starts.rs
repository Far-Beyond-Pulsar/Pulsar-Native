//! A start that fails, again and again, leaves nothing that spoils the next one.
//! Alone in its program: it counts the threads of the process.

#![expect(clippy::disallowed_methods)]

use pulsar_core::TickMode;
use pulsar_game::standalone::{install_content, run_headless, LaunchOptions};
use pulsar_game::tick::TickLoop;
use std::net::{SocketAddr, UdpSocket};

fn game() -> TickLoop {
    let dt = std::time::Duration::from_millis(20);
    TickLoop::new(TickMode::Fixed { dt }, 1)
}

/// The threads of this process, where the system says.
fn threads() -> Option<usize> {
    std::fs::read_dir("/proc/self/task")
        .ok()
        .map(Iterator::count)
}

#[test]
fn many_failed_starts_leave_the_next_one_working() {
    let dir = tempfile::tempdir().unwrap();
    let missing = LaunchOptions {
        content: Some(dir.path().join("gone")),
        ..Default::default()
    };
    // Held to the end, so every server asked for on it fails.
    let held = UdpSocket::bind("127.0.0.1:0").unwrap();
    let taken = held.local_addr().unwrap();
    let content = pulsar_content::ContentRoot::project(dir.path().to_path_buf());
    content.install();

    let fail = || {
        assert!(install_content(&missing).is_err());
        assert!(game().serve(taken, None, None).is_err());
    };
    // Whatever starts once per process starts in these.
    fail();
    let before = threads();
    for _ in 0..50 {
        fail();
    }
    if let (Some(before), Some(after)) = (before, threads()) {
        // A few of the pools may still be growing; fifty leaks would show.
        assert!(after < before + 25, "threads went from {before} to {after}");
    }

    let mut game = game();
    game.serve(SocketAddr::from(([127, 0, 0, 1], 0)), None, None)
        .unwrap();
    run_headless(&mut game, &content, 3).unwrap();
}
