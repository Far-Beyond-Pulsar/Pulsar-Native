//! A program that crashes is caught with the place it crashed at, and still
//! ends as a crash. In a process of its own (`examples/crash.rs`).

#![cfg(any(windows, target_os = "linux", target_os = "macos"))]

use std::process::{Command, Output};

/// Cargo builds a package's examples before it runs its tests, beside them.
fn crash(args: &[&str]) -> (Output, String) {
    let mut program = std::env::current_exe().expect("this test");
    program.pop();
    program.pop();
    program.push("examples");
    program.push(format!("crash{}", std::env::consts::EXE_SUFFIX));
    let output = Command::new(&program)
        .args(args)
        .output()
        .unwrap_or_else(|error| panic!("{}: {error}", program.display()));
    let said = String::from_utf8_lossy(&output.stdout).into_owned();
    (output, said)
}

fn assert_caught(how: &str, what: &str) -> String {
    let (output, said) = crash(&[how]);
    assert!(said.contains(what), "{output:?}");
    assert!(said.contains("told"), "{output:?}");
    assert!(!said.contains("still here"), "the program went on: {said}");
    assert!(!output.status.success(), "it still ends as a crash");
    said
}

#[test]
fn a_bad_read_is_caught_with_its_stack() {
    let what = if cfg!(windows) {
        "access violation (0xC0000005) reading 0x10"
    } else {
        "segmentation fault (SIGSEGV) at 0x10"
    };
    let said = assert_caught("read", what);
    assert!(said.contains("thread: wheel"), "{said}");
    let program = format!("crash{}+0x", std::env::consts::EXE_SUFFIX);
    // `read`, `outer` and the thread's start at the least.
    assert!(said.matches(&program).count() >= 3, "{said}");
    assert!(
        said.contains("  0: crash"),
        "it starts where it crashed: {said}"
    );
}

#[test]
fn a_stack_overflow_is_caught() {
    assert_caught("overflow", "stack overflow");
}

#[test]
#[cfg(unix)]
fn a_caught_crash_still_ends_the_program_by_its_signal() {
    use std::os::unix::process::ExitStatusExt;
    for (how, signal) in [("read", libc::SIGSEGV), ("abort", libc::SIGABRT)] {
        let (output, said) = crash(&[how]);
        assert!(said.contains("told"), "{output:?}");
        assert_eq!(output.status.signal(), Some(signal), "{output:?}");
    }
}

/// A signal that was sent does not come again by itself, as a fault does: the
/// handler has to send it again, both to leave its own stack and to end the
/// program.
#[test]
#[cfg(target_os = "linux")]
fn a_sent_signal_is_caught_and_ends_the_program() {
    use std::os::unix::process::ExitStatusExt;
    for (how, what, signal) in [
        ("ill", "illegal instruction (SIGILL)", libc::SIGILL),
        ("fpe", "arithmetic error (SIGFPE)", libc::SIGFPE),
        ("trap", "breakpoint (SIGTRAP)", libc::SIGTRAP),
    ] {
        let said = assert_caught(how, what);
        assert!(said.contains("thread: wheel"), "{said}");
        let (output, _) = crash(&[how]);
        assert_eq!(output.status.signal(), Some(signal), "{output:?}");
    }
}

#[test]
fn a_crash_nobody_waits_for_goes_on_as_if_unwatched() {
    let (output, said) = crash(&["unwatched"]);
    assert!(!said.contains("what:"), "{said}");
    assert!(!said.contains("still here"), "the program went on: {said}");
    assert!(!output.status.success(), "{output:?}");
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(output.status.signal(), Some(libc::SIGSEGV), "{output:?}");
    }
}

/// Windows ends a program that aborts without asking its filter.
#[test]
#[cfg(unix)]
fn an_abort_is_caught() {
    assert_caught("abort", "SIGABRT");
}

#[test]
#[cfg(windows)]
#[expect(clippy::disallowed_methods, reason = "a file outside any project")]
fn a_dump_can_be_written() {
    let folder = tempfile::tempdir().expect("a temporary folder");
    let path = folder.path().join("crash.dmp");
    for how in ["read", "overflow"] {
        let (output, said) = crash(&[how, &path.to_string_lossy()]);
        assert!(said.contains("dump: Ok(())"), "{output:?}");
        let dump = std::fs::read(&path).expect("the dump");
        assert!(dump.starts_with(b"MDMP") && dump.len() > 10_000);
    }
}
