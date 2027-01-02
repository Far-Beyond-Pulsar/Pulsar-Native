//! A process is watched once. In a test program of its own: watching cannot be
//! undone.

#![cfg(any(windows, target_os = "linux", target_os = "macos"))]

#[test]
fn a_second_watch_is_refused() {
    assert!(pulsar_crash::watch().is_some());
    assert!(pulsar_crash::watch().is_none());
}
