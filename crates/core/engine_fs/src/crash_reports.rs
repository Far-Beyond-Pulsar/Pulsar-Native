//! Crash reports, kept on this machine. Nothing here sends anything anywhere.
//!
//! A run that is recorded ([`start`]) holds a lock on a marker file in
//! `<appdata>/sessions/` and removes the file when it closes ([`finish`]). A
//! marker nothing holds any more belongs to a run that crashed, was killed or
//! lost power, and the next [`start`] turns it into a report folder below
//! `<appdata>/crash-reports/`: a summary, the end of that run's log and what
//! the program wrote of a native crash ([`crash_files`]).
//!
//! A report names the GPU, backend and driver the run used, once the program
//! says which ([`set_gpu`]).
//! People attach a report's files to a public issue, so the log and the
//! summary leave out the person's home folder ([`Private`]).
//!
//! A failure the program lives through, such as a lost GPU device, gets a
//! report at once ([`record_incident`]).
//!
//! Everything is a no-op until [`start`] is called, so only a program that
//! wants reports (the editor) gets them.

// The per-user app data, outside any project, and locks and seeks that
// `virtual_fs` has no calls for.
#![allow(clippy::disallowed_methods)]

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::private_paths::Private;

/// The summary in a report folder.
pub const REPORT_FILE: &str = "report.txt";
/// The end of the run's log in a report folder.
const LOG_FILE: &str = "engine.log";
/// The native crash dump in a report folder, when there is one.
pub const DUMP_FILE: &str = "editor.dmp";
/// How much of the end of a log a report keeps.
const LOG_TAIL_BYTES: u64 = 512 * 1024;
/// A marker with nothing written in it is being made right now, unless it has
/// been like that for this long.
const EMPTY_MARKER_AGE: Duration = Duration::from_secs(60);

/// Panics one run reports: what panics over and over, each time with another
/// number in its message, must not push out the reports of other runs.
const MAX_SURVIVED_PANICS: usize = 8;

/// What a report is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReportKind {
    /// An earlier run ended without closing.
    UncleanExit,
    /// This run hit a failure and went on.
    Incident,
    /// Something in this run panicked, and the run went on without it.
    SurvivedPanic,
}

/// A report written during this run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub folder: PathBuf,
    pub kind: ReportKind,
    /// One line: what happened, in English.
    pub summary: String,
}

/// What a run says about itself.
#[derive(Clone, Debug)]
pub struct Run {
    /// Names the run in file names: a readable start time.
    pub stamp: String,
    pub version: String,
    /// The run's log file.
    pub log: PathBuf,
}

/// The GPU a run draws with, as its reports name it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gpu {
    /// The adapter's name.
    pub name: String,
    /// The graphics API: Vulkan, Direct3D 12, Metal.
    pub backend: String,
    /// The driver's name and version, or "unknown" when the system says neither.
    pub driver: String,
}

impl Gpu {
    /// `driver` and `driver_info` are what wgpu calls them; either may be empty.
    pub fn new(name: &str, backend: &str, driver: &str, driver_info: &str) -> Self {
        // One line each: the marker file and the report are read by line.
        let line = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        let known = |text: String| {
            if text.is_empty() {
                "unknown".to_owned()
            } else {
                text
            }
        };
        Self {
            name: known(line(name)),
            backend: known(line(backend)),
            driver: known(line(&format!("{driver} {driver_info}"))),
        }
    }
}

/// The record of one run.
struct Recorder {
    appdata: PathBuf,
    run: Run,
    gpu: Option<Gpu>,
    id: String,
    /// The locked marker; `None` once finished, or when it could not be made.
    marker: Option<File>,
    incidents: BTreeSet<String>,
    reports: Vec<Report>,
    unannounced: bool,
    survived_panics: usize,
    unannounced_panic: bool,
}

impl Recorder {
    /// Start recording `run` below `appdata`, and report the earlier runs
    /// that did not close.
    fn start(appdata: &Path, run: Run) -> Self {
        let id = format!("{}_{}", run.stamp, std::process::id());
        let mut recorder = Recorder {
            appdata: appdata.to_path_buf(),
            run,
            gpu: None,
            id,
            marker: None,
            incidents: BTreeSet::new(),
            reports: Vec::new(),
            unannounced: false,
            survived_panics: 0,
            unannounced_panic: false,
        };
        recorder.harvest();
        match recorder.make_marker() {
            Ok(marker) => recorder.marker = Some(marker),
            Err(error) => tracing::warn!("crash reports: could not record this run: {error}"),
        }
        recorder
    }

    fn sessions(&self) -> PathBuf {
        self.appdata.join("sessions")
    }

    fn marker_path(&self) -> PathBuf {
        self.sessions().join(format!("{}.run", self.id))
    }

    fn make_marker(&self) -> io::Result<File> {
        fs::create_dir_all(self.sessions())?;
        let mut marker = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(self.marker_path())?;
        marker.try_lock().map_err(io::Error::from)?;
        write!(
            marker,
            "stamp={}\nversion={}\nlog={}\n",
            self.run.stamp,
            self.run.version,
            self.run.log.display()
        )?;
        marker.flush()?;
        Ok(marker)
    }

    /// Keep `gpu` for this run's reports, the one a later run writes included.
    fn set_gpu(&mut self, gpu: Gpu) {
        if self.gpu.as_ref() == Some(&gpu) {
            return;
        }
        if let Some(marker) = self.marker.as_mut() {
            // A later line wins: a lost device can come back on another GPU.
            let written = write!(
                marker,
                "gpu={}\nbackend={}\ndriver={}\n",
                gpu.name, gpu.backend, gpu.driver
            )
            .and_then(|()| marker.flush());
            if let Err(error) = written {
                tracing::warn!("crash reports: could not record the GPU: {error}");
            }
        }
        self.gpu = Some(gpu);
    }

    /// Turn every marker nothing holds into a report.
    fn harvest(&mut self) {
        let Ok(entries) = fs::read_dir(self.sessions()) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|ext| ext != "run") {
                continue;
            }
            if let Some(report) = self.harvest_marker(&path) {
                tracing::warn!(
                    "An earlier run did not close: its report is in {}",
                    report.folder.display()
                );
                self.reports.push(report);
                self.unannounced = true;
            }
        }
    }

    fn harvest_marker(&self, path: &Path) -> Option<Report> {
        let mut marker = OpenOptions::new().read(true).write(true).open(path).ok()?;
        // Held: that run is still going.
        marker.try_lock().ok()?;
        let mut text = String::new();
        marker.read_to_string(&mut text).ok()?;
        if text.is_empty() {
            let old = marker
                .metadata()
                .and_then(|data| data.modified())
                .ok()
                .and_then(|at| at.elapsed().ok())
                .is_some_and(|age| age >= EMPTY_MARKER_AGE);
            drop(marker);
            if old {
                let _ = fs::remove_file(path);
            }
            return None;
        }
        let last = |name: &str| {
            text.lines()
                .rev()
                .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
        };
        let field = |name: &str| last(name).unwrap_or("unknown").to_owned();
        let run = Run {
            stamp: field("stamp"),
            version: field("version"),
            log: PathBuf::from(field("log")),
        };
        let gpu = last("gpu").map(|name| Gpu {
            name: name.to_owned(),
            backend: field("backend"),
            driver: field("driver"),
        });
        let id = path.file_stem()?.to_string_lossy().into_owned();
        let crash = CrashFiles::beside(path);
        let report = write_report(
            &self.appdata.join("crash-reports").join(&id),
            &run,
            gpu.as_ref(),
            ReportKind::UncleanExit,
            "The editor ended without closing",
            Some(&crash),
        );
        drop(marker);
        match report {
            Ok(report) => {
                let _ = fs::remove_file(path);
                let _ = fs::remove_file(crash.text);
                Some(report)
            }
            // The marker stays, so the next run tries again.
            Err(error) => {
                tracing::warn!("crash reports: could not write a report: {error}");
                None
            }
        }
    }

    fn finish(&mut self) {
        if let Some(marker) = self.marker.take() {
            drop(marker);
            if let Err(error) = fs::remove_file(self.marker_path()) {
                tracing::warn!("crash reports: could not close this run's record: {error}");
            }
        }
    }

    /// Where the report of the incident `what` goes, the first time only.
    fn claim_incident(&mut self, what: &str, kind: ReportKind) -> Option<PathBuf> {
        let panicked = kind == ReportKind::SurvivedPanic;
        if self.incidents.contains(what)
            || (panicked && self.survived_panics == MAX_SURVIVED_PANICS)
        {
            return None;
        }
        self.survived_panics += usize::from(panicked);
        self.incidents.insert(what.to_owned());
        let number = self.incidents.len();
        Some(
            self.appdata
                .join("crash-reports")
                .join(format!("{}_incident{number}", self.id)),
        )
    }
}

/// What a run leaves of its own native crash, for the next one to report.
#[derive(Clone, Debug)]
pub struct CrashFiles {
    text: PathBuf,
    dump: PathBuf,
}

impl CrashFiles {
    fn beside(marker: &Path) -> Self {
        Self {
            text: marker.with_extension("crash"),
            dump: marker.with_extension("dmp"),
        }
    }

    /// Write what the report's summary says of the crash.
    pub fn write_text(&self, text: &str) -> io::Result<()> {
        fs::write(&self.text, text)
    }

    /// Make the file for a dump.
    pub fn create_dump(&self) -> io::Result<File> {
        File::create(&self.dump)
    }
}

/// Write the report of `run` into `folder`, with what it left of a `crash`.
fn write_report(
    folder: &Path,
    run: &Run,
    gpu: Option<&Gpu>,
    kind: ReportKind,
    what: &str,
    crash: Option<&CrashFiles>,
) -> io::Result<Report> {
    fs::create_dir_all(folder)?;
    let private = Private::of_this_user();
    let tail = tail_of(&run.log, LOG_TAIL_BYTES).unwrap_or_default();
    let tail = private.without(&tail);
    fs::write(folder.join(LOG_FILE), &tail)?;
    let dumped = crash.is_some_and(|crash| {
        fs::metadata(&crash.dump).is_ok_and(|data| data.len() > 0)
            && fs::rename(&crash.dump, folder.join(DUMP_FILE)).is_ok()
    });
    let crash = crash
        .and_then(|crash| fs::read(&crash.text).ok())
        .filter(|text| !text.is_empty())
        .map(|text| format!("\n{}", String::from_utf8_lossy(&text)));
    let tail = String::from_utf8_lossy(&tail);
    let panic = last_panic(&tail);
    let device_lost = tail.contains("GPU device lost");

    let summary = if dumped || crash.is_some() {
        format!("{what}: it crashed")
    } else if panic.is_some() && kind == ReportKind::UncleanExit {
        format!("{what}, after a panic")
    } else if device_lost && kind == ReportKind::UncleanExit {
        format!("{what}, after the GPU device was lost")
    } else {
        what.to_owned()
    };
    let text = format!(
        "Pulsar Engine report\n\n\
         What happened: {summary}\n\
         Run started: {stamp}\n\
         Engine version: {version}\n\
         System: {os} {arch}\n\
         GPU: {gpu_name}\n\
         Graphics backend: {backend}\n\
         GPU driver: {driver}\n\
         Native crash dump: {dump}\n\
         GPU device lost: {lost}\n\
         Last panic logged: {panic}\n\n\
         This report is on your computer only: nothing was sent. In this file and the log, your \
         home folder is written as ~. The log can still hold other paths and data from your \
         project, and the dump holds what was in memory, so look before you share them.\n\
         {crash}",
        stamp = run.stamp,
        version = run.version,
        os = std::env::consts::OS,
        arch = std::env::consts::ARCH,
        gpu_name = gpu.map_or("unknown", |gpu| &gpu.name),
        backend = gpu.map_or("unknown", |gpu| &gpu.backend),
        driver = gpu.map_or("unknown", |gpu| &gpu.driver),
        dump = if dumped { DUMP_FILE } else { "none" },
        lost = if device_lost { "yes" } else { "no" },
        panic = panic.as_deref().unwrap_or("none"),
        crash = crash.unwrap_or_default(),
    );
    fs::write(folder.join(REPORT_FILE), private.without_in(&text))?;
    Ok(Report {
        folder: folder.to_path_buf(),
        kind,
        summary,
    })
}

/// The last `bytes` of the file at `path`.
fn tail_of(path: &Path, bytes: u64) -> io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    let length = file.metadata()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(bytes)))?;
    let mut tail = Vec::new();
    file.take(bytes).read_to_end(&mut tail)?;
    // A cut can fall inside a path, which would then be left in: start at a
    // whole line.
    if length > bytes {
        let whole = tail.iter().position(|byte| *byte == b'\n');
        tail.drain(..whole.map_or(tail.len(), |end| end + 1));
    }
    Ok(tail)
}

/// The place and message of the last panic in a log.
fn last_panic(log: &str) -> Option<String> {
    let at = log.rfind("panicked at ")?;
    let mut lines = log[at..].lines();
    let place = lines.next()?;
    Some(match lines.next() {
        Some(message) => format!("{place} {message}"),
        None => place.to_owned(),
    })
}

fn recorder() -> MutexGuard<'static, Option<Recorder>> {
    static RECORDER: Mutex<Option<Recorder>> = Mutex::new(None);
    RECORDER.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Record this process's run below `appdata`, and write the reports of earlier
/// runs that did not close. Reads and writes files: call once, at startup.
pub fn start(appdata: &Path, run: Run) {
    let mut started = Recorder::start(appdata, run);
    let mut slot = recorder();
    if let Some(gpu) = gpu() {
        started.set_gpu(gpu);
    }
    *slot = Some(started);
    drop(slot);
    CHANGED.announce();
}

static CHANGED: pulsar_plugins::Listeners = pulsar_plugins::Listeners::new();

/// Call `listener` after every change of [`reports`], until the returned
/// subscription drops.
#[must_use = "the listener is removed when the subscription drops"]
pub fn subscribe_changes(listener: impl Fn() + Send + 'static) -> pulsar_plugins::Subscription {
    CHANGED.subscribe(listener)
}

fn current_gpu() -> MutexGuard<'static, Option<Gpu>> {
    static GPU: Mutex<Option<Gpu>> = Mutex::new(None);
    GPU.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Say which GPU this process draws with. Kept whether or not the run is
/// recorded ([`start`]), so a program with reports of its own can read it
/// ([`gpu`]).
pub fn set_gpu(gpu: Gpu) {
    *current_gpu() = Some(gpu.clone());
    if let Some(recorder) = recorder().as_mut() {
        recorder.set_gpu(gpu);
    }
}

/// The GPU last given to [`set_gpu`].
pub fn gpu() -> Option<Gpu> {
    current_gpu().clone()
}

/// The run closed as it should: it gets no report.
pub fn finish() {
    if let Some(recorder) = recorder().as_mut() {
        recorder.finish();
    }
}

/// Where a native crash handler of this run writes what it caught.
pub fn crash_files() -> Option<CrashFiles> {
    recorder()
        .as_ref()
        .map(|recorder| CrashFiles::beside(&recorder.marker_path()))
}

/// Report a failure this run goes on after, once for each `what` (one line, in
/// English). The files are written on a thread of their own, so this is safe to
/// call from the render thread.
pub fn record_incident(what: &str) {
    record(what, ReportKind::Incident);
}

/// [`record_incident`] for a panic this run goes on after: at most
/// [`MAX_SURVIVED_PANICS`] of a run, and the person is told
/// ([`take_panic_announcement`]).
pub fn record_survived_panic(what: &str) {
    record(what, ReportKind::SurvivedPanic);
}

fn record(what: &str, kind: ReportKind) {
    let (folder, run, gpu) = {
        let mut guard = recorder();
        let Some(recorder) = guard.as_mut() else {
            return;
        };
        let Some(folder) = recorder.claim_incident(what, kind) else {
            return;
        };
        (folder, recorder.run.clone(), recorder.gpu.clone())
    };
    let what = what.to_owned();
    editor_task_queue::spawn_named(
        editor_task_queue::ThreadSpec::new(
            "engine: write a crash report",
            editor_task_queue::ThreadRole::Io,
        )
        .owner("engine"),
        move || match write_report(&folder, &run, gpu.as_ref(), kind, &what, None) {
            Ok(report) => {
                if let Some(recorder) = recorder().as_mut() {
                    recorder.reports.push(report);
                    recorder.unannounced_panic |= kind == ReportKind::SurvivedPanic;
                }
                CHANGED.announce();
            }
            Err(error) => tracing::warn!("crash reports: could not write a report: {error}"),
        },
    );
}

/// The reports written during this run.
pub fn reports() -> Vec<Report> {
    recorder()
        .as_ref()
        .map(|recorder| recorder.reports.clone())
        .unwrap_or_default()
}

/// True once, when an earlier run left a report nobody has been told of.
pub fn take_announcement() -> bool {
    recorder()
        .as_mut()
        .is_some_and(|recorder| std::mem::take(&mut recorder.unannounced))
}

/// True once after each report of a panic this run went on after.
pub fn take_panic_announcement() -> bool {
    recorder()
        .as_mut()
        .is_some_and(|recorder| std::mem::take(&mut recorder.unannounced_panic))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(appdata: &Path, stamp: &str, log: &str) -> Run {
        let path = appdata.join(format!("{stamp}.log"));
        fs::write(&path, log).expect("the log is written");
        Run {
            stamp: stamp.to_owned(),
            version: "1.2.3".to_owned(),
            log: path,
        }
    }

    #[test]
    fn the_start_of_a_record_and_a_new_report_are_announced() {
        let appdata = tempfile::tempdir().expect("a temporary folder");
        let (told, hears) = std::sync::mpsc::channel();
        let _subscription = subscribe_changes(move || {
            let _ = told.send(());
        });
        start(appdata.path(), run(appdata.path(), "announced", ""));
        assert!(hears.try_recv().is_ok(), "the reports of earlier runs");
        record_incident("something was lost");
        hears
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the report is written on its own thread");
        assert_eq!(reports().len(), 1);
        finish();
    }

    #[test]
    fn a_run_that_closes_gets_no_report() {
        let appdata = tempfile::tempdir().expect("a temporary folder");
        let mut first = Recorder::start(appdata.path(), run(appdata.path(), "first", ""));
        first.finish();
        let second = Recorder::start(appdata.path(), run(appdata.path(), "second", ""));
        assert!(second.reports.is_empty(), "{:?}", second.reports);
    }

    #[test]
    fn a_running_editor_is_not_reported_and_a_dead_one_is_once() {
        let appdata = tempfile::tempdir().expect("a temporary folder");
        let log = "a line\nERROR panic: thread 'main' panicked at src/a.rs:1:2:\nwheel off\n";
        let first = Recorder::start(appdata.path(), run(appdata.path(), "first", log));
        let second = Recorder::start(appdata.path(), run(appdata.path(), "second", ""));
        assert!(second.reports.is_empty(), "the first is still running");
        // Ends without closing: the lock goes, the marker stays.
        drop(first);
        let third = Recorder::start(appdata.path(), run(appdata.path(), "third", ""));
        assert_eq!(third.reports.len(), 1, "{:?}", third.reports);
        assert!(third.unannounced);
        let report = &third.reports[0];
        assert_eq!(
            report.summary,
            "The editor ended without closing, after a panic"
        );
        let text = fs::read_to_string(report.folder.join(REPORT_FILE)).expect("a summary");
        assert!(
            text.contains("panicked at src/a.rs:1:2: wheel off"),
            "{text}"
        );
        assert!(text.contains("Engine version: 1.2.3"), "{text}");
        let kept = fs::read_to_string(report.folder.join(LOG_FILE)).expect("the log");
        assert_eq!(kept, log);
        let fourth = Recorder::start(appdata.path(), run(appdata.path(), "fourth", ""));
        assert!(fourth.reports.is_empty(), "{:?}", fourth.reports);
    }

    #[test]
    fn a_report_names_the_gpu_of_the_run_that_ended() {
        let appdata = tempfile::tempdir().expect("a temporary folder");
        let mut first = Recorder::start(appdata.path(), run(appdata.path(), "first", ""));
        first.set_gpu(Gpu::new("Old Card", "Vulkan", "vendor", "1.0"));
        // The device was made again on another one.
        first.set_gpu(Gpu::new("GeForce", "Direct3D 12", "", "560.94"));
        drop(first);
        let second = Recorder::start(appdata.path(), run(appdata.path(), "second", ""));
        let report = second.reports[0].folder.join(REPORT_FILE);
        let text = fs::read_to_string(report).expect("a summary");
        assert!(
            text.contains("GPU: GeForce\nGraphics backend: Direct3D 12\nGPU driver: 560.94\n"),
            "{text}"
        );
        assert!(text.contains("Engine version: 1.2.3"), "{text}");
    }

    #[test]
    fn what_a_driver_does_not_say_is_unknown() {
        let gpu = Gpu::new("Card\nx", "Metal", "", "");
        assert_eq!(gpu.name, "Card x");
        assert_eq!(gpu.driver, "unknown");
    }

    #[test]
    fn a_report_leaves_out_the_home_folder() {
        let appdata = tempfile::tempdir().expect("a temporary folder");
        let home = directories::BaseDirs::new()
            .expect("a home folder")
            .home_dir()
            .display()
            .to_string();
        let log = format!("thread 'main' panicked at src/a.rs:1:2:\ncannot read {home}/a.level\n");
        let first = Recorder::start(appdata.path(), run(appdata.path(), "first", &log));
        drop(first);
        let second = Recorder::start(appdata.path(), run(appdata.path(), "second", ""));
        let folder = &second.reports[0].folder;
        for file in [REPORT_FILE, LOG_FILE] {
            let text = fs::read_to_string(folder.join(file)).expect("the file");
            assert!(!text.contains(&home), "{text}");
            assert!(text.contains("cannot read ~/a.level"), "{text}");
        }
    }

    #[test]
    fn a_long_log_is_cut_at_a_whole_line() {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let path = folder.path().join("a.log");
        fs::write(&path, "first line\nsecond\nthird\n").expect("the log is written");
        assert_eq!(tail_of(&path, 10).expect("the tail"), b"third\n");
        assert_eq!(tail_of(&path, 100).expect("all").len(), 24);
    }

    #[test]
    fn a_dump_moves_into_the_report() {
        let appdata = tempfile::tempdir().expect("a temporary folder");
        let first = Recorder::start(appdata.path(), run(appdata.path(), "first", ""));
        let dump = first.marker_path().with_extension("dmp");
        fs::write(&dump, b"MDMP").expect("a dump");
        drop(first);
        let second = Recorder::start(appdata.path(), run(appdata.path(), "second", ""));
        let report = &second.reports[0];
        assert_eq!(
            report.summary,
            "The editor ended without closing: it crashed"
        );
        assert!(report.folder.join(DUMP_FILE).exists());
        assert!(!dump.exists());
    }

    #[test]
    fn what_a_crash_wrote_is_in_the_summary() {
        let appdata = tempfile::tempdir().expect("a temporary folder");
        let first = Recorder::start(appdata.path(), run(appdata.path(), "first", ""));
        let crash = CrashFiles::beside(&first.marker_path());
        crash
            .write_text("Crash: SIGSEGV\n  0: editor+0x10\n")
            .expect("the crash");
        drop(first);
        let second = Recorder::start(appdata.path(), run(appdata.path(), "second", ""));
        let report = &second.reports[0];
        assert_eq!(
            report.summary,
            "The editor ended without closing: it crashed"
        );
        let text = fs::read_to_string(report.folder.join(REPORT_FILE)).expect("a summary");
        assert!(
            text.ends_with("\n\nCrash: SIGSEGV\n  0: editor+0x10\n"),
            "{text}"
        );
        assert!(!crash.text.exists());
    }

    #[test]
    fn an_incident_is_claimed_once() {
        let appdata = tempfile::tempdir().expect("a temporary folder");
        let mut recorder = Recorder::start(appdata.path(), run(appdata.path(), "first", ""));
        assert!(recorder
            .claim_incident("GPU device lost", ReportKind::Incident)
            .is_some());
        assert!(recorder
            .claim_incident("GPU device lost", ReportKind::Incident)
            .is_none());
    }

    #[test]
    fn a_job_that_panics_over_and_over_makes_few_reports() {
        let appdata = tempfile::tempdir().expect("a temporary folder");
        let mut recorder = Recorder::start(appdata.path(), run(appdata.path(), "now", ""));
        let mut claim = |what: &str, kind| recorder.claim_incident(what, kind).is_some();
        let claimed = (0..100)
            .filter(|index| claim(&format!("index {index}"), ReportKind::SurvivedPanic))
            .count();
        assert_eq!(claimed, MAX_SURVIVED_PANICS);
        assert!(claim("GPU device lost", ReportKind::Incident));
    }
}
