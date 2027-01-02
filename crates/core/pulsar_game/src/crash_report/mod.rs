//! What a released game leaves on the player's computer when it goes wrong: a
//! log of each run, and a report of a crash that the player can read and send.
//! Nothing is sent from here.
//!
//! Both are in the player's data folder for the game, `logs/` and
//! `crash-reports/`, and the project's settings say whether they are written
//! (`pulsar_settings::project::crash_reports`; on unless turned off).
//!
//! A game ends early in three ways, and [`run`] and what it starts see each:
//! a panic nothing caught, a native crash (`pulsar_crash`), or an error the
//! game cannot start with. The report is written at once, while the game ends,
//! since the player may never start it again. It is one text file: what
//! happened, the code it happened in as modules and offsets, and the log. A
//! memory dump would say more, but holds whatever was in memory.
//!
//! A game that is not released leaves nothing: one that runs from its project,
//! or that the editor started (which shows its output and keeps its own
//! report), and one without a window, as tests are. [`FOLDER`] changes that.

mod panics;
pub(crate) mod run_log;
mod text;

use std::ffi::OsStr;
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use editor_task_queue::{ThreadRole, ThreadSpec};
#[cfg(feature = "client")]
use engine_backend::services::device_loss::OUT_OF_GPU_MEMORY;
use engine_fs::disk_budget::{self, Budget};
use engine_fs::private_paths::Private;
use pulsar_content::ContentRoot;
use pulsar_settings::project::crash_reports::CrashReports;

use crate::standalone::{self, LaunchOptions};
use text::{About, Ending};

/// Names a folder to write the log and reports in, whatever kind of run it is
/// and without telling the player: for tests, and to look at them.
const FOLDER: &str = "PULSAR_CRASH_REPORTS_DIR";
/// The command line of the copy of the game that tells the player: this, the
/// report's file, the game's name and where to send it.
const TELL: &str = "--tell-of-crash";
/// The same for a game that has no graphics card to draw with: this, the game's
/// name and the reason.
#[cfg(feature = "client")]
const TELL_NO_GPU: &str = "--tell-of-no-gpu";

/// Reports of one run: a crash while the game ends after another.
const REPORTS_A_RUN: usize = 3;
/// How long a report waits for the last lines of the log.
const LOG_WAIT: Duration = Duration::from_millis(500);
const REPORTS: Budget = Budget {
    max_bytes: 16 * 1024 * 1024,
    max_entries: 20,
    keep_newest: 3,
    min_idle: Duration::ZERO,
};

/// The player was told why the game does not start: not of a crash as well.
static TOLD_WHY: AtomicBool = AtomicBool::new(false);
static VERSION: OnceLock<&'static str> = OnceLock::new();
static ENGINE: OnceLock<&'static str> = OnceLock::new();
static RECORDING: Mutex<Recording> = Mutex::new(Recording::Undecided);
static REPORTED: AtomicUsize = AtomicUsize::new(0);

/// What is kept of this run.
enum Recording {
    /// The game's content says, and is not found yet.
    Undecided,
    Nothing,
    Run(Arc<Run>),
}

/// A run that leaves something behind.
struct Run {
    /// The game's name, and what its files are called.
    name: String,
    file: String,
    folder: PathBuf,
    started: Instant,
    settings: CrashReports,
    /// The player is there to be told.
    tell: bool,
}

pub(crate) fn set_version(version: &'static str) {
    let _ = VERSION.set(version);
}

pub(crate) fn set_engine(engine: &'static str) {
    let _ = ENGINE.set(engine);
}

/// Print from a thread of its own, into the log's file too: what a script
/// prints is there for whoever looks into a problem.
pub(crate) fn start_printing() -> pulsar_std::console::Printing {
    pulsar_std::console::start_to(run_log::Both(std::io::stdout(), run_log::Lines))
}

fn override_folder() -> Option<PathBuf> {
    std::env::var_os(FOLDER)
        .filter(|folder| !folder.is_empty())
        .map(PathBuf::from)
}

/// Whether a run like this leaves anything, before its content is known.
fn may_record(options: &LaunchOptions) -> bool {
    if override_folder().is_some() {
        return true;
    }
    let by_the_editor = std::env::var_os(engine_backend::services::game_line::LINE).is_some();
    let for_a_tool = options.headless
        || options.export_natives.is_some()
        || options.render_movie.is_some()
        || options.play_level.is_some();
    !by_the_editor && !for_a_tool
}

/// Run the game, and report it if it does not end as it should. A panic comes
/// back as an error when this run is recorded, and goes on when it is not.
pub(crate) fn run<R>(
    options: &LaunchOptions,
    work: impl FnOnce() -> Result<R, String>,
) -> Result<R, String> {
    if !may_record(options) {
        record_nothing();
        return work();
    }
    panics::watch(|panicked| report(&Ending::of_panic(panicked)));
    match std::panic::catch_unwind(AssertUnwindSafe(work)) {
        Ok(Ok(_)) if reported() => Err("the game stopped after a crash".to_owned()),
        Ok(Ok(done)) => Ok(done),
        Ok(Err(message)) => {
            decide_without_content();
            if !reported() {
                report(&Ending::of_error(&message));
            }
            Err(message)
        }
        Err(payload) => {
            decide_without_content();
            if current().is_none() {
                std::panic::resume_unwind(payload);
            }
            let ending = Ending::of_panic(&panics::of_payload(&*payload));
            report(&ending);
            Err(ending.what)
        }
    }
}

fn reported() -> bool {
    REPORTED.load(Ordering::Acquire) > 0
}

fn recording() -> MutexGuard<'static, Recording> {
    RECORDING.lock().unwrap_or_else(PoisonError::into_inner)
}

fn current() -> Option<Arc<Run>> {
    match &*recording() {
        Recording::Run(run) => Some(Arc::clone(run)),
        Recording::Undecided | Recording::Nothing => None,
    }
}

fn record_nothing() {
    *recording() = Recording::Nothing;
    run_log::off();
}

/// The game ended before it found its content, which would have said how it is
/// recorded: a player has all the more reason to ask why it does not start.
fn decide_without_content() {
    let undecided = matches!(*recording(), Recording::Undecided);
    if undecided {
        begin_as(standalone::game_name(), CrashReports::default());
    }
}

/// The content was found: start the log's file and watch for crashes, as the
/// project's settings say.
pub(crate) fn begin(content: &ContentRoot) {
    if !matches!(*recording(), Recording::Undecided) {
        return;
    }
    if !content.is_packaged() && override_folder().is_none() {
        record_nothing();
        return;
    }
    if let Err(error) = standalone::load_settings(content) {
        tracing::warn!("The project's settings: {error}");
    }
    let settings = CrashReports::from_config(engine_state::settings::global_config());
    let name = match content.settings().name.trim() {
        "" => standalone::game_name(),
        name => name.to_owned(),
    };
    begin_as(name, settings);
}

fn begin_as(name: String, settings: CrashReports) {
    let chosen = override_folder();
    let tell = chosen.is_none();
    let Some(folder) = chosen.or_else(|| crate::save::store::local_folder(&name)) else {
        // No home folder.
        record_nothing();
        return;
    };
    let now = jiff::ZonedDateTime::now().strftime("%Y-%m-%d_%H-%M-%S");
    let run = Arc::new(Run {
        name,
        // Two copies may start in one second.
        file: format!("{now}_{}", std::process::id()),
        folder,
        started: Instant::now(),
        settings,
        tell,
    });
    if run.settings.write_log {
        let logs = run.folder.join("logs");
        let limit = run.settings.log_limit_mb << 20;
        if let Err(error) = run_log::open(&logs, &run.file, limit) {
            run_log::keep_in_memory();
            tracing::warn!("The game's log could not be written: {error:#}");
        }
    } else if run.settings.write_reports {
        run_log::keep_in_memory();
    } else {
        run_log::off();
    }
    let program = pulsar_crash::program();
    tracing::info!(
        game = run.name,
        version = VERSION.get().copied().unwrap_or("unknown"),
        build = program
            .as_ref()
            .map_or("unknown", pulsar_crash::Module::build_name),
        engine = ENGINE.get().copied().unwrap_or("unknown"),
        system = pulsar_crash::system_name(),
        "This run"
    );
    let write_reports = run.settings.write_reports;
    *recording() = Recording::Run(run);
    if write_reports {
        watch_for_native_crashes();
    }
}

fn watch_for_native_crashes() {
    let Some(watch) = pulsar_crash::watch() else {
        return;
    };
    let spec = ThreadSpec::new("pulsar-crash", ThreadRole::Service).owner("pulsar_game");
    let spawned = editor_task_queue::spawn_thread(spec, move || {
        let crash = watch.wait();
        report(&Ending::from(&crash));
        crash.end();
    });
    if let Err(error) = spawned {
        tracing::warn!("Crashes are not watched for: {error}");
    }
}

/// Run the game's tick. A panic in it leaves a window that stands still, so it
/// is reported and the game is asked to `quit`.
#[cfg_attr(
    not(feature = "client"),
    expect(dead_code, reason = "a server build has no tick thread")
)]
pub(crate) fn watch_tick<R>(quit: impl FnOnce(), tick: impl FnOnce() -> R) -> R {
    match std::panic::catch_unwind(AssertUnwindSafe(tick)) {
        Ok(ended) => ended,
        Err(payload) => {
            if current().is_some() {
                report(&Ending::of_panic(&panics::of_payload(&*payload)));
                quit();
            }
            std::panic::resume_unwind(payload)
        }
    }
}

/// Write the report, and have the player told.
fn report(ending: &Ending) {
    // What ran out and what helps say more than that there is a report.
    #[cfg(feature = "client")]
    if ending.what.contains(OUT_OF_GPU_MEMORY) {
        cannot_draw(OUT_OF_GPU_MEMORY);
    }
    let Some(run) = current().filter(|run| run.settings.write_reports) else {
        return;
    };
    let number = REPORTED.fetch_add(1, Ordering::AcqRel);
    if number >= REPORTS_A_RUN {
        return;
    }
    let folder = run.folder.join("crash-reports");
    let file = match number {
        0 => format!("crash_{}.txt", run.file),
        _ => format!("crash_{}_{}.txt", run.file, number + 1),
    };
    let when = jiff::ZonedDateTime::now().strftime("%Y-%m-%d %H:%M:%S %:z");
    let gpu = engine_fs::crash_reports::gpu();
    let program = pulsar_crash::program();
    let about = About {
        name: &run.name,
        version: VERSION.get().copied(),
        engine: ENGINE.get().copied(),
        program: program.as_ref(),
        when: &when.to_string(),
        ran_for: run.started.elapsed(),
        send_to: &run.settings.send_to,
        gpu: gpu.as_ref(),
    };
    let private = Private::of_this_user();
    let path = folder.join(&file);
    let write = |log: &(String, String)| {
        let text = private.without_in(&text::report(&about, ending, log));
        engine_fs::virtual_fs::create_dir_all(&folder)?;
        engine_fs::virtual_fs::write_file_atomically(&path, text.as_bytes())
    };
    // First without the log: the code that crashed may hold what logging needs.
    let written = write(&Default::default());
    tracing::error!(report = file, "The game crashed: {}", ending.what);
    // What a script printed last comes from another thread than the log.
    pulsar_std::console::flush();
    let log = run_log::ends_with(&file, LOG_WAIT);
    if let Err(error) = written.and_then(|()| write(&log)) {
        tracing::error!("The crash report could not be written: {error:#}");
        return;
    }
    disk_budget::enforce(&folder, &REPORTS);
    let told_why = TOLD_WHY.load(Ordering::Acquire);
    if number == 0 && run.tell && run.settings.tell_player && !told_why {
        tell_player(&[
            TELL.as_ref(),
            path.as_os_str(),
            run.name.as_ref(),
            run.settings.send_to.as_ref(),
        ]);
    }
}

/// The game is about to end because there is no graphics card it can draw with:
/// tell the player `why`, whatever the project's settings say of crashes, since
/// they see nothing else. Told once.
#[cfg(feature = "client")]
pub(crate) fn cannot_draw(why: &str) {
    if let Some(run) = current().filter(|run| run.tell) {
        if TOLD_WHY.swap(true, Ordering::AcqRel) {
            return;
        }
        tell_player(&[TELL_NO_GPU.as_ref(), run.name.as_ref(), why.as_ref()]);
    }
}

/// Ask the player a yes or no question before the game has a window. `None`
/// where no player is there to answer, as in a run from the editor.
#[cfg(feature = "client")]
pub(crate) fn ask_player(question: &str) -> Option<bool> {
    let run = current().filter(|run| run.tell)?;
    pulsar_crash::ask(&run.name, question)
}

/// Start another copy of the game to tell the player: this one is ending, and
/// its window may cover the whole screen.
fn tell_player(args: &[&OsStr]) {
    let told = std::env::current_exe().and_then(|program| {
        std::process::Command::new(program)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
    });
    if let Err(error) = told {
        tracing::warn!("The player could not be told why the game ends: {error}");
    }
}

/// Whether this program was started to tell the player why another copy ended
/// ([`tell_player`]), which is then done: there is nothing else to run.
pub(crate) fn told_player() -> bool {
    let mut args = std::env::args_os().skip(1);
    let first = args.next().unwrap_or_default();
    let mut next = || args.next().unwrap_or_default();
    #[cfg(feature = "client")]
    if first == TELL_NO_GPU {
        let (name, why) = (next(), next());
        let (name, why) = (name.to_string_lossy(), why.to_string_lossy());
        pulsar_crash::tell(&name, &no_gpu(&name, &why));
        return true;
    }
    if first != TELL {
        return false;
    }
    let (report, name, send_to) = (PathBuf::from(next()), next(), next());
    let (name, send_to) = (name.to_string_lossy(), send_to.to_string_lossy());
    let folder = report.parent().unwrap_or(&report);
    if pulsar_crash::ask(&name, &question(&name, &send_to)) == Some(true) {
        // Opened by the system's own file manager, not by a program of ours.
        let _ = std::process::Command::new("explorer").arg(folder).spawn();
    }
    true
}

#[cfg(feature = "client")]
fn no_gpu(name: &str, why: &str) -> String {
    if why == OUT_OF_GPU_MEMORY {
        return format!("{name} stopped working. {why}");
    }
    let advice = engine_backend::services::render_runtimes::no_gpu_advice();
    format!("{name} cannot draw with this computer's graphics card. {advice}\n\nReason: {why}")
}

fn question(name: &str, send_to: &str) -> String {
    let send = match send_to {
        "" => String::new(),
        to => format!("To help fix the problem, send the file to {to}.\n\n"),
    };
    format!(
        "{name} stopped working.\n\nA crash report was saved on this computer. \
         Nothing was sent.\n\n{send}Open its folder now?"
    )
}

#[cfg(all(test, feature = "client"))]
mod tests {
    use super::{no_gpu, OUT_OF_GPU_MEMORY};

    #[test]
    fn a_full_graphics_card_is_not_said_to_be_unusable() {
        let told = no_gpu("Pond", OUT_OF_GPU_MEMORY);
        assert!(told.starts_with("Pond stopped working. The graphics card ran out of memory."));
        assert!(!told.contains("cannot draw"));
        let told = no_gpu("Pond", "no card");
        assert!(told.contains("cannot draw") && told.ends_with("Reason: no card"));
    }
}
