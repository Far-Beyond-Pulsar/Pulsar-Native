//! What a released game leaves behind when it ends badly, in a process of its
//! own (`examples/crashing_game.rs`).

#![cfg(any(windows, target_os = "linux", target_os = "macos"))]
#![expect(clippy::disallowed_methods, reason = "files outside any project")]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

/// One run of the game, and what it left.
struct Left {
    output: Output,
    logs: Vec<String>,
    reports: Vec<String>,
}

/// Run a game that ends as `crash` says, with `settings` as its saved crash
/// report settings.
fn play(crash: &str, settings: &str) -> Left {
    let game = tempfile::tempdir().unwrap();
    let folder = game.path().join("left");
    let content = game.path().join("content");
    fs::create_dir_all(content.join("Pulsar")).unwrap();
    fs::write(
        content.join("Pulsar/project.json"),
        r#"{"name": "Star Fall", "startup_level": ""}"#,
    )
    .unwrap();
    fs::create_dir_all(content.join(".pulsar/project")).unwrap();
    fs::write(content.join(".pulsar/project/crash_reports.toml"), settings).unwrap();
    let output = run(crash, &["--content", &content.to_string_lossy()], &folder);
    Left {
        output,
        logs: files(&folder.join("logs")),
        reports: files(&folder.join("crash-reports")),
    }
}

fn run(crash: &str, args: &[&str], folder: &Path) -> Output {
    // Cargo builds a package's examples before it runs its tests, beside them.
    let mut program = std::env::current_exe().unwrap();
    program.pop();
    program.pop();
    program.push("examples");
    program.push(format!("crashing_game{}", std::env::consts::EXE_SUFFIX));
    Command::new(&program)
        .args(["--headless", "--frames", "3"])
        .args(args)
        .env("CRASH", crash)
        .env("PULSAR_CRASH_REPORTS_DIR", folder)
        .env_remove("RUST_LOG")
        .output()
        .unwrap_or_else(|error| panic!("{}: {error}", program.display()))
}

fn files(folder: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    entries
        .map(|entry| fs::read_to_string(entry.unwrap().path()).unwrap())
        .collect()
}

/// The one report, which has to have all that every report has.
fn report(left: &Left) -> &str {
    assert!(!left.output.status.success(), "{:?}", left.output);
    let [report] = left.reports.as_slice() else {
        panic!("{} reports: {:?}", left.reports.len(), left.output);
    };
    assert!(report.starts_with("Star Fall crash report\n"), "{report}");
    assert!(report.contains("Game version: 4.5.6"), "{report}");
    assert!(report.contains("Engine: 1.2.3 (abcdef)"), "{report}");
    let build = report
        .lines()
        .find_map(|line| line.strip_prefix("Game build: "))
        .unwrap();
    assert!(build.len() >= 16, "{report}");
    if report.contains("+0x") {
        let program = format!("crashing_game{}: {build}", std::env::consts::EXE_SUFFIX);
        assert!(report.lines().any(|line| line == program), "{report}");
    }
    assert!(report.contains("nothing was sent"), "{report}");
    let home = std::env::home_dir().unwrap();
    assert!(!report.contains(&*home.to_string_lossy()), "{report}");
    report
}

#[test]
fn a_panic_leaves_a_report_with_its_place_and_the_log() {
    let left = play("panic", "send_to = \"help@example.com\"\n");
    let report = report(&left);
    assert!(report.contains("What happened: the left wheel came off (at "));
    assert!(report.contains("crashing_game.rs:"), "{report}");
    assert!(report.contains("Thread: wheels"), "{report}");
    assert!(report.contains("crashing_game"), "{report}");
    assert!(report.contains("+0x"), "{report}");
    assert!(report.contains("send this file to help@example.com."));
    assert!(report.contains("a line of the log, about ~"), "{report}");
    assert!(report.contains("a line a script printed"), "{report}");
    let [log] = left.logs.as_slice() else {
        panic!("{} logs", left.logs.len());
    };
    assert!(log.contains("a line of the log, about ~"), "{log}");
    assert!(log.contains("The game crashed: the left wheel"), "{log}");
}

#[test]
fn a_native_crash_leaves_a_report() {
    let left = play("native", "");
    let report = report(&left);
    let line = report
        .lines()
        .find(|line| line.starts_with("What happened: "))
        .unwrap();
    assert!(line.contains("0x10"), "{line}");
    assert!(report.contains("  0: crashing_game"), "{report}");
    assert!(report.contains("a line of the log"), "{report}");
}

#[test]
fn a_game_that_cannot_start_says_why() {
    let left = play("error", "");
    assert!(report(&left).contains("there are no wheels"));

    // Without content there is neither a name nor settings.
    let folder = tempfile::tempdir().unwrap();
    let left = folder.path().join("left");
    let missing = folder.path().join("missing");
    let output = run("", &["--content", &missing.to_string_lossy()], &left);
    assert!(!output.status.success());
    let reports = files(&left.join("crash-reports"));
    assert_eq!(reports.len(), 1, "{output:?}");
    assert!(reports[0].contains("What happened: --content"));
}

#[test]
fn a_game_that_ends_well_leaves_its_log_alone() {
    for crash in ["", "caught"] {
        let left = play(crash, "");
        assert!(left.output.status.success(), "{:?}", left.output);
        assert_eq!((left.logs.len(), left.reports.len()), (1, 0));
    }
}

#[test]
fn a_job_that_panics_does_not_end_the_game() {
    let left = play("job", "");
    assert!(left.output.status.success(), "{:?}", left.output);
    assert_eq!((left.logs.len(), left.reports.len()), (1, 0));
    let log = &left.logs[0];
    assert!(log.contains("A job of the compute pool panicked"), "{log}");
}

#[test]
fn a_developer_can_turn_both_off() {
    let left = play("panic", "write_log = false\n");
    assert!(left.logs.is_empty());
    assert!(report(&left).contains("a line of the log"));

    let left = play("panic", "write_reports = false\n");
    assert_eq!((left.logs.len(), left.reports.len()), (1, 0));
    assert!(!left.output.status.success());

    let left = play("native", "write_log = false\nwrite_reports = false\n");
    assert_eq!((left.logs.len(), left.reports.len()), (0, 0));
    assert!(!left.output.status.success());
}

/// The copy of the game that tells the player why there is nothing to see.
#[test]
#[cfg(target_os = "linux")]
fn a_game_without_a_graphics_card_says_why_and_what_to_do() {
    let mut program = std::env::current_exe().unwrap();
    program.pop();
    program.pop();
    program.push("examples");
    program.push(format!("crashing_game{}", std::env::consts::EXE_SUFFIX));
    let output = Command::new(&program)
        .args(["--tell-of-no-gpu", "Star Fall", "Old Card lacks a feature"])
        // Printed only: no window waits for an answer here.
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let said = String::from_utf8_lossy(&output.stderr);
    for part in [
        "Star Fall",
        "Old Card lacks a feature",
        "Install the newest",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
}
