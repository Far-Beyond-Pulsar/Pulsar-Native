//! A program that crashes is caught with the place it crashed at, and still
//! ends as a crash. In a process of its own (`examples/crash.rs`).

#![cfg(any(windows, target_os = "linux", target_os = "macos"))]

use std::process::{Command, Output};

/// Cargo builds a package's examples before it runs its tests, beside them.
fn crash(how: &str) -> (Output, String) {
    let mut program = std::env::current_exe().expect("this test");
    program.pop();
    program.pop();
    program.push("examples");
    program.push(format!("crash{}", std::env::consts::EXE_SUFFIX));
    let output = Command::new(&program)
        .arg(how)
        .output()
        .unwrap_or_else(|error| panic!("{}: {error}", program.display()));
    let said = String::from_utf8_lossy(&output.stdout).into_owned();
    (output, said)
}

fn assert_caught(how: &str, what: &str) -> String {
    let (output, said) = crash(how);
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
    } else if cfg!(target_os = "linux") {
        "segmentation fault (SIGSEGV) at 0x10"
    } else {
        "at 0x10"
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

/// Windows ends a program that aborts without asking its filter.
#[test]
#[cfg(unix)]
fn an_abort_is_caught() {
    assert_caught("abort", "SIGABRT");
}
