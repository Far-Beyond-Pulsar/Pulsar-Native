//! What a native crash (an access violation and the like) leaves for the next
//! run's crash report (`engine_fs::crash_reports`): what happened and where in
//! the code, and on Windows a minidump too. A panic is not a native crash:
//! `panic_log` has it.
//!
//! `pulsar_crash` catches the crash and hands it to the thread made here,
//! which has a whole stack even when the crash is a stack overflow.

use engine_fs::crash_reports::CrashFiles;
use pulsar_crash::Crash;

/// Write to `files` if this process crashes.
pub(crate) fn install(files: CrashFiles) {
    let Some(watch) = pulsar_crash::watch() else {
        return;
    };
    editor_task_queue::spawn_named(
        editor_task_queue::ThreadSpec::new(
            "engine: crash report writer",
            editor_task_queue::ThreadRole::Io,
        )
        .owner("engine"),
        move || {
            let crash = watch.wait();
            #[cfg(windows)]
            told(files.create_dump().and_then(|file| crash.write_dump(&file)));
            told(files.write_text(&text(&crash)));
            crash.end();
        },
    );
}

fn told(written: std::io::Result<()>) {
    if let Err(error) = written {
        tracing::error!(target: crate::panic_log::TARGET, "could not write what crashed: {error}");
    }
}

fn text(crash: &Crash) -> String {
    let thread = crash.thread.as_deref().unwrap_or("unknown");
    let stack = crash.stack.report();
    format!("Crash: {}\nThread: {thread}\n\n{stack}", crash.what)
}

#[cfg(all(test, any(windows, target_os = "linux", target_os = "macos")))]
mod tests {
    use engine_fs::crash_reports::{self, Run, REPORT_FILE};
    use std::path::Path;
    use std::process::{Command, Output};
    use std::time::Duration;

    /// Set in the copies of this test: their app data, and whether to crash.
    const APPDATA: &str = "PULSAR_TEST_CRASH_APPDATA";
    const CRASH: &str = "PULSAR_TEST_CRASH";

    fn run(appdata: &Path, crash: bool) {
        let run = Run {
            stamp: if crash { "crashes" } else { "after" }.into(),
            version: "test".into(),
            log: appdata.join("engine.log"),
        };
        crash_reports::start(appdata, run);
        if !crash {
            return crash_reports::finish();
        }
        super::install(crash_reports::crash_files().expect("it is recorded"));
        // The watcher has to be waiting.
        std::thread::sleep(Duration::from_millis(300));
        // SAFETY: none: the address is no memory, which is the point.
        unsafe { (std::hint::black_box(16_usize) as *const u32).read_volatile() };
    }

    /// In processes of their own: one crashes, and a process has one record.
    fn copy(appdata: &Path, crash: &str) -> Output {
        Command::new(std::env::current_exe().expect("this test"))
            .args(["a_report_says_where_an_earlier_run_crashed", "--nocapture"])
            .env(APPDATA, appdata)
            .env(CRASH, crash)
            .output()
            .expect("the copy runs")
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "a file outside any project")]
    fn a_report_says_where_an_earlier_run_crashed() {
        if let Some(appdata) = std::env::var_os(APPDATA) {
            let crash = std::env::var_os(CRASH).is_some_and(|crash| crash == "yes");
            return run(Path::new(&appdata), crash);
        }
        let appdata = tempfile::tempdir().expect("a temporary folder");
        let crashed = copy(appdata.path(), "yes");
        assert!(!crashed.status.success(), "{crashed:?}");
        let after = copy(appdata.path(), "no");
        assert!(after.status.success(), "{after:?}");

        let mut reports = std::fs::read_dir(appdata.path().join("crash-reports")).expect("reports");
        let report = reports.next().expect("a report").expect("a report").path();
        let text = std::fs::read_to_string(report.join(REPORT_FILE)).expect("a summary");
        let program = pulsar_crash::program().expect("this test");
        for part in [
            "it crashed\n".to_owned(),
            "\nCrash: ".to_owned(),
            format!("  0: {}+0x", program.name),
            format!("\n{}: {}\n", program.name, program.build_name()),
        ] {
            assert!(text.contains(&part), "no {part:?} in {text}");
        }
        println!("{text}");
    }
}
