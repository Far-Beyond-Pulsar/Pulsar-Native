//! Panics in the engine's log.
//!
//! Many panics are caught (a frame, a script, a plugin) and reported only as
//! "... panicked". The hook here logs what the code that catches them cannot
//! know: the message, the place and the backtrace.

use std::backtrace::Backtrace;
use std::collections::BTreeSet;
use std::panic::PanicHookInfo;
use std::sync::{Mutex, PoisonError};

/// The target panics are logged under. `logging` writes its events to the file
/// before the logging call returns, whatever `RUST_LOG` filters.
pub(crate) const TARGET: &str = "panic";

/// Backtraces logged in a run, and for one place. A script that panics every
/// frame must neither push everything else out of the log nor stall each frame
/// on resolving symbols.
const MAX_BACKTRACES: usize = 64;
const MAX_BACKTRACES_PER_PLACE: usize = 4;

/// Log every panic of the code that shares this `std` from here on, after what the hook before it
/// does (the standard one prints to stderr).
pub(crate) fn install() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        previous(panic);
        log(panic);
    }));
}

fn log(panic: &PanicHookInfo<'_>) {
    static SEEN: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    let thread = std::thread::current();
    let thread = thread.name().unwrap_or("<unnamed>");
    let panic = named(
        panic.to_string(),
        wgpu::wgt::allocation_owner::current().as_deref(),
    );
    let wanted = wants_backtrace(
        &mut SEEN.lock().unwrap_or_else(PoisonError::into_inner),
        &panic,
    );
    if wanted {
        let backtrace = Backtrace::force_capture();
        tracing::error!(target: TARGET, "thread '{thread}' {panic}\nstack backtrace:\n{backtrace}");
    } else {
        tracing::error!(target: TARGET, "thread '{thread}' {panic}");
    }
}

/// A panic raised while a thread worked for one owner of the frame (a render
/// graph node or a scene derivation, as in the video memory report) names it:
/// a rejected binding panics in the device's one error handler, which does not
/// know whose it was.
fn named(panic: String, owner: Option<&str>) -> String {
    match owner {
        Some(owner) => format!("{panic}\nwhile working for {owner}"),
        None => panic,
    }
}

/// Whether `panic` (its place on the first line, then its message) says
/// something new. The place alone does not tell: every GPU error panics in the
/// one handler of its device.
fn wants_backtrace(seen: &mut BTreeSet<String>, panic: &str) -> bool {
    let place = panic.lines().next();
    let of_place = seen.iter().filter(|text| text.lines().next() == place);
    of_place.count() < MAX_BACKTRACES_PER_PLACE
        && seen.len() < MAX_BACKTRACES
        && seen.insert(panic.to_owned())
}

#[cfg(test)]
mod tests {
    use super::{named, wants_backtrace, MAX_BACKTRACES, MAX_BACKTRACES_PER_PLACE};
    use engine_fs::disk_budget::CappedLog;
    use std::collections::BTreeSet;
    use std::path::Path;
    use tracing::level_filters::LevelFilter;

    /// Set to a log's path in the process that panics.
    const CHILD_LOG: &str = "PULSAR_PANIC_LOG_TEST";

    #[test]
    fn a_panic_under_an_owner_names_it() {
        let _owner = wgpu::wgt::allocation_owner::root_scope("Helio/helio.pass.sky");
        let owner = wgpu::wgt::allocation_owner::current();
        let panic = named("panicked at x:\nwgpu error".into(), owner.as_deref());
        assert!(
            panic.ends_with("while working for Helio/helio.pass.sky"),
            "{panic}"
        );
        assert_eq!(named("as it was".into(), None), "as it was");
    }

    fn fail(wheel: &str) {
        panic!("the {wheel} wheel came off");
    }

    /// Panics on a named thread and exits at once, as a crash does: nothing
    /// flushes the log's writer thread.
    fn panic_and_exit(log: &Path) -> ! {
        let log = CappedLog::open(log, 1024 * 1024).expect("the log opens");
        let _guard = crate::logging::subscribe(log, false);
        // The logging macros still skip what the filter turns off.
        assert_eq!(LevelFilter::current(), LevelFilter::ERROR);
        let _ = std::thread::Builder::new()
            .name("wheel".into())
            .spawn(|| {
                for wheel in ["left", "left", "right"] {
                    let _ = std::panic::catch_unwind(|| fail(wheel));
                }
                std::process::exit(0);
            })
            .expect("the thread starts")
            .join();
        unreachable!("the thread ends the process");
    }

    /// In a process of its own: the hook and the subscriber are per process.
    #[test]
    fn a_panic_is_in_the_log_with_its_place_and_backtrace() {
        if let Some(log) = std::env::var_os(CHILD_LOG) {
            panic_and_exit(Path::new(&log));
        }
        let folder = tempfile::tempdir().expect("a temporary folder");
        let path = folder.path().join("engine.log");
        let this_test = std::thread::current().name().map(str::to_owned);
        let output = std::process::Command::new(std::env::current_exe().expect("this test"))
            .args(["--exact", "--nocapture"])
            .arg(this_test.expect("the test's name"))
            .env(CHILD_LOG, &path)
            // Whatever the user filters, a panic is logged.
            .env("RUST_LOG", "off")
            .env_remove("RUST_BACKTRACE")
            .output()
            .expect("the test runs itself");
        assert!(output.status.success(), "{output:?}");

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("the left wheel came off"), "{stderr}");

        let log = std::fs::read_to_string(&path).expect("the log is readable");
        let count = |text: &str| log.matches(text).count();
        assert_eq!(count("the left wheel came off"), 2, "{log}");
        assert_eq!(count("the right wheel came off"), 1);
        assert_eq!(count("ERROR"), 3);
        let places = log
            .lines()
            .filter(|line| line.contains("thread 'wheel' panicked at "))
            .filter(|line| line.contains("panic_log.rs:"));
        assert_eq!(places.count(), 3);
        // The same panic again: its first backtrace says it all.
        assert_eq!(count("stack backtrace:"), 2);
        assert_eq!(count("  0: "), 2, "{log}");
    }

    #[test]
    fn backtraces_are_limited_per_place_and_per_run() {
        let mut seen = BTreeSet::new();
        let mut wanted = |place: usize, message: usize| {
            let panic = format!("panicked at src/a.rs:{place}:1:\nindex {message}");
            wants_backtrace(&mut seen, &panic)
        };
        assert!(wanted(0, 0));
        assert!(!wanted(0, 0), "the same panic again");
        let of_place = (0..100).filter(|message| wanted(0, *message)).count();
        assert_eq!(1 + of_place, MAX_BACKTRACES_PER_PLACE);
        let others = (1..=100).filter(|place| wanted(*place, 0)).count();
        assert_eq!(1 + of_place + others, MAX_BACKTRACES);
    }
}
