//! What a game prints reaches standard output without the game waiting for it,
//! and is still there when a node ends the process. Each case runs in a child
//! process whose output is a real pipe, so a print that waits fails the test
//! instead of hanging it.

use std::io::Read;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

const MODE: &str = "PULSAR_PRINT_TEST_CHILD";
const LIMIT: Duration = Duration::from_secs(30);

/// The program the tests below start; does nothing in an ordinary test run.
#[test]
fn child_program() {
    let Ok(mode) = std::env::var(MODE) else {
        return;
    };
    let lines = if mode.ends_with("unread") {
        50_000
    } else {
        5_000
    };
    let printing = pulsar_std::console::start();
    for n in 0..lines {
        pulsar_std::print_string(&format!("line {n}"));
    }
    match mode.as_str() {
        "exit" | "exit_unread" => pulsar_std::process_exit(7),
        "abort" => pulsar_std::process_abort(),
        _ => {
            drop(printing);
            // Before the test harness prints its own result.
            std::process::exit(0);
        }
    }
}

fn start(mode: &str) -> Child {
    Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "printing::child_program", "--nocapture"])
        .env(MODE, mode)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

/// Waits for the child to end, and stops it rather than wait for ever.
fn end(child: &mut Child) -> ExitStatus {
    let deadline = Instant::now() + LIMIT;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("the game waited for its output to be read");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The child's status and output, read only after the pipe has had time to
/// fill, so what the child did not wait for is lost.
fn read_late(mode: &str) -> (ExitStatus, String) {
    let mut child = start(mode);
    std::thread::sleep(Duration::from_millis(300));
    let mut pipe = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        pipe.read_to_string(&mut text).unwrap();
        text
    });
    let status = end(&mut child);
    (status, reader.join().unwrap())
}

fn assert_all_lines(output: &str) {
    let printed: Vec<&str> = output
        .lines()
        .filter_map(|line| line.find("[DEBUG] line ").map(|at| &line[at..]))
        .collect();
    assert_eq!(printed.len(), 5_000);
    for (n, line) in printed.iter().enumerate() {
        assert_eq!(*line, format!("[DEBUG] line {n}"));
    }
}

#[test]
fn a_game_goes_on_while_nobody_reads_what_it_prints() {
    assert!(end(&mut start("unread")).success());
}

#[test]
fn exit_keeps_what_was_printed() {
    let (status, output) = read_late("exit");
    assert_eq!(status.code(), Some(7));
    assert_all_lines(&output);
}

#[test]
fn exit_does_not_wait_for_ever() {
    assert_eq!(end(&mut start("exit_unread")).code(), Some(7));
}

#[test]
fn abort_keeps_what_was_printed() {
    let (status, output) = read_late("abort");
    assert!(!status.success());
    assert_all_lines(&output);
}
