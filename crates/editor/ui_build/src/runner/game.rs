//! Watching a game a platform started until it ends.
//!
//! Starting it, watching it and collecting what it says are the platform
//! plugin's (`pulsar_platforms::RunningGame`), here or on a device. This says
//! how the run step wants it started, puts its lines after the build's in the
//! build's log, keeps what it measures for the dashboard's charts
//! ([`resources`]), and reports how it ended.

use engine_state::playback::{MultiplayerMode, MultiplayerSettings};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use gpui::{AnyWindowHandle, AppContext as _, AsyncApp};
use parking_lot::Mutex;
use rust_i18n::t;
use ui::ContextModal as _;
use ui::notification::Notification;

use pulsar_platforms::{
    GameFailure, GameMetrics, GameOutput, GameSample, LaunchRequest, LineLevel, RunningGame,
};

use super::hot_reload::{Follower, HotRun};
use super::plan::Invocation;

/// What stops the watched game.
static STOP: Mutex<Option<smol::channel::Sender<()>>> = Mutex::new(None);

/// Measurements kept of a game: what the dashboard's charts show.
pub(crate) const SAMPLES: usize = 180;

/// What the last watched game has used.
pub(crate) struct GameResources {
    /// The device it runs on.
    pub device: String,
    pub started: Instant,
    running: AtomicBool,
    /// The latest [`SAMPLES`] its platform reported; none when it reports
    /// none.
    samples: Mutex<VecDeque<GameSample>>,
}

impl GameResources {
    fn new(device: String) -> Self {
        Self {
            device,
            started: Instant::now(),
            running: AtomicBool::new(true),
            samples: Mutex::new(VecDeque::new()),
        }
    }

    pub fn running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    pub fn samples(&self) -> Vec<GameSample> {
        self.samples.lock().iter().copied().collect()
    }

    fn push(&self, sample: GameSample) {
        let mut samples = self.samples.lock();
        if samples.len() == SAMPLES {
            samples.pop_front();
        }
        samples.push_back(sample);
    }
}

static RESOURCES: Mutex<Option<Arc<GameResources>>> = Mutex::new(None);

/// The last watched game's measurements.
pub(crate) fn resources() -> Option<Arc<GameResources>> {
    RESOURCES.lock().clone()
}

/// Stop the watched game, if there is one.
pub(crate) fn stop() -> bool {
    STOP.lock()
        .take()
        .is_some_and(|stop| stop.try_send(()).is_ok())
}

/// How the run `step` and the project's multiplayer settings want the game
/// started, with its lines going to `log`.
pub(crate) fn launch_request(
    step: Option<&Invocation>,
    project_root: &Path,
    log: tracing::Span,
) -> LaunchRequest {
    let output = GameOutput::new(move |level, line| match level {
        LineLevel::Error => tracing::error!(target: "game", parent: &log, "{line}"),
        LineLevel::Warn => tracing::warn!(target: "game", parent: &log, "{line}"),
        LineLevel::Info => tracing::info!(target: "game", parent: &log, "{line}"),
    });
    let mut request = LaunchRequest::new(output);
    // Reported only while [`monitor`] awaits the game, which names it first.
    request.metrics = Some(GameMetrics::new(|sample| {
        if let Some(game) = resources() {
            game.push(sample);
        }
    }));
    request.env.push(("RUST_BACKTRACE".into(), "1".into()));
    request
        .env
        .push((pulsar_content::EDITOR_RUN_ENV.into(), "1".into()));
    if let Some(step) = step {
        request.env.extend(step.envs.iter().cloned());
        // What a configuration's extra arguments give the game itself.
        request.args.extend(
            step.args
                .iter()
                .skip_while(|arg| *arg != "--")
                .skip(1)
                .cloned(),
        );
    }
    let multiplayer = engine_state::playback::playback().get().multiplayer;
    request.instance_args = network_args(&multiplayer, project_port());
    request.instances = match request.instance_args.len() {
        0 => u16::from(multiplayer.instance_count()),
        copies => copies as u16,
    };
    // Every copy shares one driver pipeline cache: the first compiles the
    // shaders and saves it, the others wait for it and load.
    let cache = project_root
        .join(".pulsar")
        .join("cache")
        .join("pipeline_cache.bin");
    request.env.push((
        "PULSAR_PIPELINE_CACHE".into(),
        cache.to_string_lossy().into_owned(),
    ));
    request.ready_files = engine_backend::services::render_runtimes::pipeline_cache_files(&cache);
    // Only the first copy is listed for the profiler: each publisher maps a
    // ring of its own and runs a polling thread.
    request
        .first_env
        .push((profiling::remote::ENV_FLAG.into(), "1".into()));
    request
}

/// The port the project's multiplayer games listen on.
fn project_port() -> u16 {
    use pulsar_settings::project::multiplayer as keys;
    let (key, _, _, _, default, min, max) = keys::PORT;
    engine_state::settings::global_config()
        .get(keys::NS, keys::OWNER, key)
        .ok()
        .and_then(|value| value.as_int().ok())
        .unwrap_or(default)
        .clamp(min, max) as u16
}

/// What each copy of a run is given for its part in a session on this
/// machine; nothing in a run without one. A dedicated server is a copy of its
/// own beside the players'.
fn network_args(settings: &MultiplayerSettings, port: u16) -> Vec<Vec<String>> {
    let text = |args: &[&str]| args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
    let port_text = port.to_string();
    let address = format!("127.0.0.1:{port}");
    let mut client = text(&["--connect", &address]);
    if settings.latency_ms > 0 {
        client.extend(text(&["--net-latency", &settings.latency_ms.to_string()]));
    }
    if settings.packet_loss_pct > 0 {
        client.extend(text(&["--net-loss", &settings.packet_loss_pct.to_string()]));
    }
    let players = usize::from(settings.instance_count());
    match settings.mode {
        MultiplayerMode::Standalone => Vec::new(),
        MultiplayerMode::Client => vec![client],
        MultiplayerMode::ListenServer => {
            let mut copies = vec![client; players];
            copies[0] = text(&["--listen", &port_text]);
            copies
        }
        MultiplayerMode::DedicatedServer => {
            let mut copies = vec![client; players + 1];
            copies[0] = text(&["--serve", &port_text]);
            copies
        }
    }
}

/// Watch `game`, running on `device`, as an editor task: a failure is a finding
/// of the Problems panel and a notification. `follower` brings changes of its
/// code into it; when they need a new start, what to run.
pub(crate) async fn monitor(
    game: RunningGame,
    device: String,
    log: tracing::Span,
    project_root: PathBuf,
    window_handle: AnyWindowHandle,
    async_app: &mut AsyncApp,
    follower: Option<Follower>,
) -> Option<HotRun> {
    let description = editor_task_queue::TaskDescription::new(
        t!("Build.Game.TaskTitle").to_string(),
        "Game",
        editor_task_queue::TaskDuration::Long,
    );
    let mut again = None;
    let watched = async {
        crate::findings::clear_game();
        let (stop, stopped) = smol::channel::bounded::<()>(1);
        *STOP.lock() = Some(stop);
        let playback = engine_state::playback::playback();
        playback.update(|s| s.game_running = true);
        let measured = Arc::new(GameResources::new(device.clone()));
        *RESOURCES.lock() = Some(Arc::clone(&measured));
        tracing::info!(
            target: "game",
            parent: &log,
            "{}",
            t!("Build.Game.Running", device = device)
        );
        let over = Arc::new(AtomicBool::new(false));
        let following = follower.map(|follower| {
            let (log, over) = (log.clone(), Arc::clone(&over));
            async_app.spawn(async move |app: &mut AsyncApp| {
                follower.run(log, over, window_handle, app.clone()).await
            })
        });
        let watching = async_app.background_executor().spawn(game.watch());
        // Dropping the watch is what stops the game.
        let ended = smol::future::or(async { Some(watching.await) }, async {
            let _ = stopped.recv().await;
            None
        })
        .await;
        STOP.lock().take();
        over.store(true, Ordering::Release);
        measured.running.store(false, Ordering::Relaxed);
        playback.update(|s| s.game_running = false);
        if let Some(following) = following {
            again = following.await;
        }
        if again.is_some() {
            return;
        }
        match ended {
            None => tracing::info!(target: "game", parent: &log, "{}", t!("Build.Game.Stopped")),
            Some(Ok(())) => {
                tracing::info!(target: "game", parent: &log, "{}", t!("Build.Game.Exited"));
            }
            Some(Err(failure)) => {
                tracing::error!(target: "game", parent: &log, "{}", failure.reason);
                report_failure(&failure, &project_root, window_handle, async_app).await;
            }
        }
    };
    editor_task_queue::tracked(description, watched).await;
    again
}

/// Keep a crash report of what a failed game said, and tell the user.
async fn report_failure(
    failure: &GameFailure,
    project_root: &Path,
    window_handle: AnyWindowHandle,
    async_app: &mut AsyncApp,
) {
    let said = if failure.output.trim().is_empty() {
        failure.reason.as_str()
    } else {
        failure.output.trim()
    };
    let report = {
        let (root, said) = (project_root.to_path_buf(), said.to_owned());
        async_app
            .background_executor()
            .spawn(async move { save_crash_report(&root, &said) })
            .await
    };
    crate::findings::game_crashed(said, report.as_deref());
    let mut from = said.len().saturating_sub(600);
    while !said.is_char_boundary(from) {
        from += 1;
    }
    let tail = &said[from..];
    let message = match &report {
        Some(path) => t!(
            "Build.Game.CrashedWithReport",
            path = path.display(),
            output = tail
        )
        .to_string(),
        None => t!("Build.Game.Crashed", output = tail).to_string(),
    };
    let _ = async_app.update_window(window_handle, |_, window, cx| {
        window.push_notification(
            Notification::error(message).title(t!("Build.Game.Title").to_string()),
            cx,
        );
    });
}

/// Write `stderr` to `<project>/.pulsar/crash-reports/crash_<time>.log`.
fn save_crash_report(project_root: &Path, stderr: &str) -> Option<PathBuf> {
    let dir = project_root.join(".pulsar").join("crash-reports");
    if let Err(error) = engine_fs::virtual_fs::create_dir_all(&dir) {
        tracing::warn!("[run] could not create the crash-reports folder: {error}");
        return None;
    }
    let path = dir.join(format!("crash_{}.log", timestamp()));
    match engine_fs::virtual_fs::write_file(&path, stderr.as_bytes()) {
        Ok(()) => {
            tracing::info!("[run] crash report written to {}", path.display());
            Some(path)
        }
        Err(error) => {
            tracing::warn!("[run] could not write the crash report: {error}");
            None
        }
    }
}

/// `YYYY-MM-DD_HH-MM-SS` (UTC), safe in a file name.
fn timestamp() -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let (year, month, day) = civil_from_days(seconds / 86_400);
    let of_day = seconds % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02}_{:02}-{:02}-{:02}",
        of_day / 3600,
        of_day / 60 % 60,
        of_day % 60
    )
}

/// Days since 1970-01-01 to a (year, month, day) in the proleptic Gregorian
/// calendar.
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * mp + 2) / 5 + 1) as u64;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u64;
    let year = (year_of_era + era * 400 + i64::from(month <= 2)) as u64;
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_game_started_here_knows_that_its_author_plays_it() {
        engine_state::EngineContext::new().set_global();
        let request = launch_request(None, Path::new("project"), tracing::Span::none());
        let told = |(name, value): &(String, String)| {
            name == pulsar_content::EDITOR_RUN_ENV && !value.is_empty()
        };
        assert!(request.env.iter().any(told));
    }

    #[test]
    fn dates_come_out_right() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(59), (1970, 3, 1), "1970 is not a leap year");
        assert_eq!(
            civil_from_days(11_016),
            (2000, 2, 29),
            "2000 is a leap year"
        );
        assert_eq!(civil_from_days(20_000), (2024, 10, 4));
    }
}

#[cfg(test)]
mod network_tests {
    use super::*;

    fn settings(mode: MultiplayerMode, players: u8) -> MultiplayerSettings {
        MultiplayerSettings {
            mode,
            players,
            latency_ms: 80,
            packet_loss_pct: 1,
            ..MultiplayerSettings::default()
        }
    }

    #[test]
    fn each_copy_is_told_its_part() {
        let none = network_args(&settings(MultiplayerMode::Standalone, 3), 7777);
        assert!(none.is_empty());

        let listen = network_args(&settings(MultiplayerMode::ListenServer, 3), 7777);
        assert_eq!(listen.len(), 3);
        assert_eq!(listen[0], ["--listen", "7777"]);
        let client = [
            "--connect",
            "127.0.0.1:7777",
            "--net-latency",
            "80",
            "--net-loss",
            "1",
        ];
        assert_eq!(listen[1], client);
        assert_eq!(listen[2], client);

        let dedicated = network_args(&settings(MultiplayerMode::DedicatedServer, 2), 9);
        assert_eq!(dedicated.len(), 3);
        assert_eq!(dedicated[0], ["--serve", "9"]);
    }
}
