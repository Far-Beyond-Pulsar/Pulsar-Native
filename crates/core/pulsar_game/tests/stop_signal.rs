//! A standalone game that is told to stop ends its session and returns.
//! Alone in its program: a signal reaches the whole process.

#![cfg(unix)]
#![expect(clippy::disallowed_methods)]

use pulsar_game::standalone::{run_with, LaunchOptions};

#[test]
fn a_terminate_signal_ends_the_game_cleanly() {
    let project = tempfile::tempdir().unwrap();
    let options = LaunchOptions {
        content: Some(project.path().to_path_buf()),
        headless: true,
        frames: Some(u64::MAX),
        ..Default::default()
    };
    let report = run_with(options, |_game| {
        signal_hook::low_level::raise(signal_hook::consts::SIGTERM).map_err(|e| e.to_string())
    })
    .expect("it ends")
    .expect("a headless report");
    assert!(report.quit);
    assert_eq!(report.frames, 0);
}
