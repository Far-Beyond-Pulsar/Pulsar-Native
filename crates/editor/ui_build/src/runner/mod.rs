//! Running a build configuration.
//!
//! [`run_configuration`] turns the configuration into a [`plan::Plan`], runs
//! its steps on a worker thread, and reports through one notification:
//! progress while it works, then success, failure (with the compiler errors) or
//! cancellation. A build that is run, or targets a device, is not done until
//! the target's platform plugin has put it there (and started it, for a run):
//! that failing is the build failing. The plugin starts and watches the game
//! wherever it runs; what the game says follows the build's own log
//! ([`game`]). While anything here is running,
//! `PlaybackState::build_running` is set; [`cancel_build`] stops it.
//!
//! Each build publishes a [`session::BuildSession`] and opens the build
//! dashboard (`crate::dashboard`), which shows it: cargo's output (the build
//! task's log), the compiler processes, and CPU and memory use.

mod audio;
pub mod cargo;
mod deploy;
pub mod failure;
pub mod game;
mod hot_reload;
mod output;
mod pack;
mod package;
pub mod plan;
pub mod process_tree;
mod publish;
mod reuse;
pub mod session;
mod units;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use engine_backend::services::game_line::{self, OpenLine};
use engine_state::build_config::{
    BuildConfiguration, BuildProfile, PlatformFamily, TargetPlatform, build_cancel,
};
use engine_state::playback::playback;
use gpui::{
    Animation, AnimationExt as _, AnyWindowHandle, App, AppContext as _, AsyncApp, IntoElement,
    ParentElement as _, Styled as _, Window, radians,
};
use parking_lot::Mutex;
use pulsar_platforms::{BuildSettings, ConnectedDevice, TargetContext, connected_devices};
use rust_i18n::t;
use ui::ContextModal as _;
use ui::notification::Notification;
use ui::{Icon, IconName, Sizable as _, h_flex};

use cargo::{Progress, StepError};
use hot_reload::{Followed, Follower, HotRun};
use package::Built;
use plan::{Plan, Step, progress_ranges};

/// Notification identity: one progress notification per build, replaced in place.
struct BuildNotification;

/// Ask a running build to stop. It kills the current cargo command and runs
/// no further steps. Does nothing when no build is running.
pub fn cancel_build() {
    build_cancel().read().0.store(true, Ordering::Release);
}

/// Whether the build running now is the one [`run_for_play`] started.
pub fn play_build_running() -> bool {
    playback().read().build_running
        && session::current().is_some_and(|build| build.name == play_configuration().name)
}

/// [`cancel_build`], when the running build is a Play's: Stop ends that Play,
/// and leaves any other build alone.
pub fn cancel_play_build() {
    if play_build_running() {
        cancel_build();
    }
}

/// Stop the game a run started, wherever its platform runs it. The Stop button
/// and the MCP `build_stop` tool call this. Returns how many runs it stopped.
pub fn stop_game() -> usize {
    usize::from(game::stop())
}

/// The text of the progress notification.
fn progress_message(title: &str, detail: &str, pct: u32) -> String {
    if detail.is_empty() {
        format!("{title} ({pct}%)")
    } else {
        format!("{title}: {detail} ({pct}%)")
    }
}

/// What a build made, and what the person should know of it.
#[derive(Default)]
struct Done {
    built: Vec<Built>,
    /// What the project's sync said, such as a package it left out of the game.
    warnings: Vec<String>,
}

/// How a build ended.
type BuildResult = Result<Done, StepError>;

/// The state the worker thread writes and the watching task reads.
struct ProgressWatch {
    pct: Arc<AtomicU32>,
    detail: Arc<Mutex<String>>,
    step_title: Arc<Mutex<String>>,
}

impl ProgressWatch {
    /// The build is compiled; what follows is putting it on `device`.
    fn show_deploying(
        &self,
        device: &str,
        window_handle: AnyWindowHandle,
        async_app: &mut AsyncApp,
    ) {
        let title = t!("Build.Deploy.Task", device = device).to_string();
        *self.step_title.lock() = title.clone();
        self.detail.lock().clear();
        let message = progress_message(&title, "", 100);
        let _ = async_app.update_window(window_handle, |_, window, cx| {
            window.update_notification::<BuildNotification>(message, 1.0, cx);
        });
    }

    /// The build is compiled; what follows is uploading it.
    fn show_publishing(
        &self,
        publisher: &str,
        window_handle: AnyWindowHandle,
        async_app: &mut AsyncApp,
    ) {
        let title = t!("Build.Publish.Task", publisher = publisher).to_string();
        *self.step_title.lock() = title.clone();
        self.detail.lock().clear();
        let message = progress_message(&title, "", 100);
        let _ = async_app.update_window(window_handle, |_, window, cx| {
            window.update_notification::<BuildNotification>(message, 1.0, cx);
        });
    }

    /// Mirrors the worker's progress into the build notification until the
    /// worker reports its result. `None` when the worker went away without one.
    async fn wait_for_result(
        &self,
        result_rx: &smol::channel::Receiver<BuildResult>,
        window_handle: AnyWindowHandle,
        async_app: &mut AsyncApp,
    ) -> Option<BuildResult> {
        let mut last = (u32::MAX, String::new(), String::new());
        loop {
            match result_rx.try_recv() {
                Ok(result) => break Some(result),
                Err(smol::channel::TryRecvError::Closed) => break None,
                Err(smol::channel::TryRecvError::Empty) => {}
            }
            let now = (
                self.pct.load(Ordering::Relaxed),
                self.step_title.lock().clone(),
                self.detail.lock().clone(),
            );
            if now != last {
                let message = progress_message(&now.1, &now.2, now.0);
                let fraction = now.0 as f32 / 100.0;
                last = now;
                let _ = async_app.update_window(window_handle, |_, window, cx| {
                    window.update_notification::<BuildNotification>(message, fraction, cx);
                });
            }
            async_app
                .background_executor()
                .timer(Duration::from_millis(250))
                .await;
        }
    }
}

/// What reporting a finished build needs.
struct BuildRun {
    name: String,
    plan: Plan,
    project_root: PathBuf,
    window_handle: AnyWindowHandle,
    /// What to ship where once the build succeeds, when the chosen target is
    /// not this machine.
    shipment: Option<Shipment>,
    /// Who the build is uploaded to once it succeeds, for a publish.
    publication: Option<&'static pulsar_platforms::Publisher>,
    /// The build task's log: what shipping and running say goes after the
    /// build's output.
    log: BuildLog,
    /// Whether this is the Play button's run ([`run_for_play`]).
    plays: bool,
}

/// The span of the build task, once the task runs.
type BuildLog = Arc<std::sync::OnceLock<tracing::Span>>;

/// Run `config` against the current project.
pub fn run_configuration(config: &BuildConfiguration, window: &mut Window, cx: &mut App) {
    run_from(config, None, Vec::new(), window, cx);
}

/// The id of the configuration [`run_for_play`] makes. It is not listed and
/// not saved.
const PLAY_RUN_ID: &str = "pulsar.play-own-window";

/// Play for a project whose code the editor cannot load: Build & Run on this
/// machine, whatever device is targeted, passing `game_args` to the game. Code
/// changes are applied to the game while it runs.
pub fn run_for_play(game_args: Vec<String>, window: &mut Window, cx: &mut App) {
    run_from(&play_configuration(), None, game_args, window, cx);
}

/// The Build & Run that [`run_for_play`] runs.
fn play_configuration() -> BuildConfiguration {
    let mut config = BuildConfiguration::new(t!("Build.Button.PlayInEditor").to_string());
    config.id = PLAY_RUN_ID.to_owned();
    config.steps.run = true;
    config.steps.hot_reload = true;
    config
}

/// Run `config`: anew, or `again` for a game with hot reload that goes on.
fn run_from(
    config: &BuildConfiguration,
    again: Option<HotRun>,
    game_args: Vec<String>,
    window: &mut Window,
    cx: &mut App,
) {
    let name = config.name.clone();

    let Some(project_root) = project_root(&name, window, cx) else {
        return;
    };

    let Some((plan, mut shipment)) = target_plan(config, &name, window, cx) else {
        return;
    };
    if let Some(game) = shipment
        .as_mut()
        .and_then(|shipment| shipment.game.as_mut())
    {
        append_game_args(game, &game_args);
    }
    if let Some(shipment) = shipment.as_mut().filter(|_| config.hot_reloads()) {
        shipment.hot_run = Some(again.unwrap_or_else(|| HotRun::first(config, game_args)));
    }

    let plays = config.id == PLAY_RUN_ID;
    start(name, project_root, plan, shipment, None, plays, window, cx);
}

/// Build `config` and, once it succeeds, upload what it packaged with
/// `publisher`. Nothing is run. The caller has asked the user first.
pub fn publish_configuration(
    config: &BuildConfiguration,
    publisher: &'static pulsar_platforms::Publisher,
    window: &mut Window,
    cx: &mut App,
) {
    let name = format!("{} → {}", config.name, publisher.label);
    let Some(project_root) = project_root(&name, window, cx) else {
        return;
    };
    match publish::plan(config, publisher, TargetPlatform::host()) {
        Ok(plan) => start(
            name,
            project_root,
            plan,
            None,
            Some(publisher),
            false,
            window,
            cx,
        ),
        Err(reason) => {
            window.push_notification(Notification::warning(reason).title(name), cx);
        }
    }
}

/// Add `args` to what the run step `game` gives the game itself, which is
/// what follows `--`.
fn append_game_args(game: &mut plan::Invocation, args: &[String]) {
    if args.is_empty() {
        return;
    }
    if !game.args.iter().any(|arg| arg == "--") {
        game.args.push("--".to_owned());
    }
    game.args.extend_from_slice(args);
}

/// The open project, or a notification saying there is none.
fn project_root(name: &str, window: &mut Window, cx: &mut App) -> Option<PathBuf> {
    let root = engine_state::get_project_path().map(PathBuf::from);
    if root.is_none() {
        window.push_notification(
            Notification::warning(t!("Build.Notification.NoProject").to_string())
                .title(name.to_owned()),
            cx,
        );
    }
    root
}

/// Run `plan`, then ship or publish what it built.
#[expect(clippy::too_many_arguments)]
fn start(
    name: String,
    project_root: PathBuf,
    plan: Plan,
    shipment: Option<Shipment>,
    publication: Option<&'static pulsar_platforms::Publisher>,
    plays: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let state = playback();
    if state.read().build_running {
        window.push_notification(
            Notification::info(t!("Build.Notification.AlreadyRunning").to_string()).title(name),
            cx,
        );
        return;
    }
    build_cancel().read().0.store(false, Ordering::Release);
    state.update(|s| s.build_running = true);
    crate::findings::clear_build();

    let pct = Arc::new(AtomicU32::new(0));
    let detail = Arc::new(Mutex::new(String::new()));
    let step_title = Arc::new(Mutex::new(t!("Build.Progress.Starting").to_string()));
    let cargo_pid = Arc::new(AtomicU32::new(0));
    let warnings = cargo::Warnings::default();
    let progress = Progress::new(Arc::clone(&pct), Arc::clone(&detail))
        .with_cargo_pid(Arc::clone(&cargo_pid))
        .with_warnings(Arc::clone(&warnings));
    let session = Arc::new(session::BuildSession::new(
        name.clone(),
        Arc::clone(&pct),
        Arc::clone(&step_title),
        Arc::clone(&detail),
        cargo_pid,
        warnings,
    ));
    session::begin(Arc::clone(&session));

    let (result_tx, result_rx) = smol::channel::bounded::<BuildResult>(1);
    let log = BuildLog::default();
    // A publish uploads what it builds: always built anew.
    let reuse = publication.is_none();
    let task_id = submit_build_task(
        &plan,
        reuse,
        &project_root,
        &name,
        &progress,
        &step_title,
        &log,
        result_tx,
    );
    session.set_task(task_id);
    // A new start of a game that runs: the person is in it, or in its code.
    let goes_on = shipment
        .as_ref()
        .and_then(|shipment| shipment.hot_run.as_ref())
        .is_some_and(|run| run.goes_on);
    if !goes_on {
        crate::dashboard::open(cx);
    }
    show_starting_notification(&name, window, cx);

    let watch = ProgressWatch {
        pct,
        detail,
        step_title,
    };
    let run = BuildRun {
        name,
        plan,
        project_root,
        window_handle: window.window_handle(),
        shipment,
        publication,
        log,
        plays,
    };
    cx.spawn(async move |async_app: &mut AsyncApp| {
        let mut run = run;
        let result = watch
            .wait_for_result(&result_rx, run.window_handle, async_app)
            .await;
        let (result, deployed) = match (result, run.shipment.take()) {
            (Some(Ok(Done { built, warnings })), Some(shipment)) => {
                watch.show_deploying(&shipment.device.name, run.window_handle, async_app);
                let log = run.log.get().cloned().unwrap_or_else(tracing::Span::none);
                match ship_after_build(
                    shipment,
                    built,
                    &run.project_root,
                    run.plays,
                    log,
                    async_app,
                )
                .await
                {
                    Ok(deployed) => (
                        Some(Ok(Done {
                            built: Vec::new(),
                            warnings,
                        })),
                        Some(deployed),
                    ),
                    Err(error) => (Some(Err(error)), None),
                }
            }
            (result, _) => (result, None),
        };
        let (result, deployed) = match (result, run.publication) {
            (Some(Ok(Done { built, warnings })), Some(publisher)) => {
                let log = run.log.get().cloned().unwrap_or_else(tracing::Span::none);
                watch.show_publishing(publisher.label, run.window_handle, async_app);
                match publish::after_build(
                    publisher,
                    built,
                    &run.plan,
                    &run.project_root,
                    log,
                    async_app,
                )
                .await
                {
                    Ok(message) => (
                        Some(Ok(Done {
                            built: Vec::new(),
                            warnings,
                        })),
                        Some(Ran {
                            message: Some(message),
                            device: publisher.label.to_owned(),
                            game: None,
                            follower: None,
                            line: None,
                        }),
                    ),
                    Err(error) => (Some(Err(error)), None),
                }
            }
            (result, _) => (result, deployed),
        };

        // The build is over whatever happened; free the button first.
        playback().update(|s| s.build_running = false);
        session.finish(match &result {
            Some(Ok(_)) => session::Outcome::Succeeded,
            Some(Err(StepError::Failed(_) | StepError::Missing(..))) => session::Outcome::Failed,
            Some(Err(StepError::Cancelled)) | None => session::Outcome::Cancelled,
        });

        report_build_result(run, result, deployed, async_app).await;
    })
    .detach();
}

/// The plan for `config`, and what to run once it is built: on the device the
/// toolbar targets, or here. Reports why there is none.
fn target_plan(
    config: &BuildConfiguration,
    name: &str,
    window: &mut Window,
    cx: &mut App,
) -> Option<(Plan, Option<Shipment>)> {
    // The toolbar's target device: this machine runs the build when the plan
    // ends in a run step, any other is shipped it once it is built.
    let steps = config.steps.normalized();
    let host = TargetPlatform::host();
    let mut device = if config.id == PLAY_RUN_ID {
        ConnectedDevice::this_device()
    } else {
        connected_devices().read().target_for(Some(config)).clone()
    };
    // A run of something this machine cannot run goes to the connected device
    // that can, when there is just one.
    let elsewhere = !config.platforms.is_empty()
        && !config
            .platforms
            .iter()
            .any(|platform| Some(*platform) == host);
    if device.is_this_device() && steps.run && steps.build && elsewhere {
        let mut others = connected_devices().read().others_for(config);
        if others.len() > 1 {
            let message = t!("Build.Deploy.ChooseDevice").to_string();
            window.push_notification(Notification::warning(message).title(name.to_owned()), cx);
            return None;
        }
        if let Some(only) = others.pop() {
            device = only;
        }
    }
    let remote = !device.is_this_device() && steps.build;
    let plan = if remote {
        plan::plan_for_remote(config, host)
    } else {
        plan::plan(config, host)
    };
    let plan = match plan {
        Ok(plan) => plan,
        Err(error) => {
            window.push_notification(
                Notification::warning(error.to_string()).title(name.to_owned()),
                cx,
            );
            return None;
        }
    };
    let shipment = if remote {
        device.platform_for(config).map(|platform| Shipment {
            device: device.clone(),
            platform,
            profile: config.profile,
            launch: steps.run,
            game: None,
            hot_run: None,
        })
    } else {
        plan.steps.iter().find_map(|step| match step {
            Step::Run {
                platform,
                invocation,
            } => platform.or(host).map(|platform| Shipment {
                device: ConnectedDevice::this_device(),
                platform,
                profile: config.profile,
                launch: true,
                game: Some(invocation.clone()),
                hot_run: None,
            }),
            _ => None,
        })
    };
    if remote && shipment.is_none() {
        let message = t!("Build.Deploy.NoPlatform", device = device.name).to_string();
        window.push_notification(Notification::warning(message).title(name.to_owned()), cx);
        return None;
    }
    Some((plan, shipment))
}

/// Queue the build on the task queue; the worker sends its result on
/// `result_tx`.
#[expect(clippy::too_many_arguments)]
fn submit_build_task(
    plan: &Plan,
    reuse: bool,
    project_root: &std::path::Path,
    name: &str,
    progress: &Progress,
    step_title: &Arc<Mutex<String>>,
    log: &BuildLog,
    result_tx: smol::channel::Sender<BuildResult>,
) -> editor_task_queue::TaskId {
    let log = Arc::clone(log);
    let plan = plan.clone();
    let root = project_root.to_path_buf();
    let step_title = Arc::clone(step_title);
    let progress = progress.clone();
    let (name, task_title) = (name.to_string(), name.to_string());
    editor_task_queue::global().submit(
        editor_task_queue::TaskDescription::new(
            t!("Build.Task.Title", name = task_title).to_string(),
            "Build",
            editor_task_queue::TaskDuration::Long,
        ),
        move |task| {
            let _named = pulsar_nebula::name_builds(name);
            let _ = log.set(task.span());
            task.report_progress(0.0, t!("Build.Task.Starting"));
            // A build reads what is saved, also what is still being written.
            editor_task_queue::writes::wait();
            let result = execute(
                &plan,
                &root,
                &progress.with_task_context(task.clone()),
                &step_title,
                reuse,
            );
            match result {
                Ok(done) => {
                    let _ = result_tx.send_blocking(Ok(done));
                    Ok(())
                }
                Err(StepError::Failed(error)) => {
                    let _ = result_tx.send_blocking(Err(StepError::Failed(error.clone())));
                    Err(error)
                }
                Err(StepError::Missing(platform, missing)) => {
                    let error = pulsar_platforms::missing_text(&missing);
                    let _ = result_tx.send_blocking(Err(StepError::Missing(platform, missing)));
                    Err(error)
                }
                Err(StepError::Cancelled) => {
                    task.mark_cancelled();
                    let _ = result_tx.send_blocking(Err(StepError::Cancelled));
                    Err(t!("Build.Notification.Cancelled").to_string())
                }
            }
        },
    )
}

/// The progress notification a build starts with, a swinging hammer beside
/// the bar.
fn show_starting_notification(name: &str, window: &mut Window, cx: &mut App) {
    window.push_notification(
        Notification::info(t!("Build.Notification.Starting").to_string())
            .id::<BuildNotification>()
            .title(name.to_string())
            .progress(0.0)
            .content(|_, _| {
                h_flex()
                    .w_full()
                    .h(gpui::px(28.))
                    .justify_end()
                    .items_center()
                    .child(
                        Icon::new(IconName::Hammer)
                            .with_size(ui::Size::Large)
                            .with_animation(
                                "build-hammer-swing",
                                Animation::new(Duration::from_millis(700)).repeat(),
                                |this, phase| {
                                    let swing = (phase * std::f32::consts::TAU).sin() * 0.38;
                                    this.rotate(radians(swing))
                                },
                            ),
                    )
                    .into_any_element()
            })
            .autohide(false),
        cx,
    );
}

/// A finished build to run: on a device, or here.
struct Shipment {
    device: ConnectedDevice,
    platform: TargetPlatform,
    profile: BuildProfile,
    /// Whether to start it there: the configuration has a run step.
    launch: bool,
    /// The run step, for a game started here: its arguments and variables.
    game: Option<plan::Invocation>,
    /// Whether the game started here takes changed code, and what is run again
    /// when it cannot.
    hot_run: Option<HotRun>,
}

/// Hand a finished build to the target's platform plugin, as an editor task.
async fn ship_after_build(
    shipment: Shipment,
    built: Vec<Built>,
    project_root: &std::path::Path,
    plays: bool,
    log: tracing::Span,
    async_app: &mut AsyncApp,
) -> Result<Ran, StepError> {
    let device_name = shipment.device.name.clone();
    let description = editor_task_queue::TaskDescription::new(
        t!("Build.Deploy.Task", device = device_name).to_string(),
        "Devices",
        editor_task_queue::TaskDuration::Long,
    );
    let executor = async_app.background_executor().clone();
    let project_root = project_root.to_path_buf();
    let cancel = build_cancel().read().0.clone();
    let cancelled = cancel.clone();
    let launching = shipment.launch;
    let build_log = log.clone();
    let root = project_root.clone();
    let result = editor_task_queue::tracked(description, async move {
        executor
            .spawn(async move {
                let Shipment {
                    device,
                    platform,
                    profile,
                    launch,
                    game,
                    hot_run,
                } = shipment;
                let name = device.name.clone();
                let mut launch = launch
                    .then(|| game::launch_request(game.as_ref(), &project_root, build_log.clone()));
                tracing::info!(
                    target: "build",
                    parent: &build_log,
                    "{}",
                    t!("Build.Deploy.Task", device = name)
                );
                let line = launch.as_mut().and_then(|launch| {
                    let project = project_root.file_name().unwrap_or_default();
                    // Play's game is also paused and stepped from the editor.
                    let open = if plays {
                        game_line::open_for_play
                    } else {
                        game_line::open
                    };
                    let line = open(&project.to_string_lossy())
                        .inspect_err(|error| {
                            tracing::warn!("Panels cannot look into the game: {error}");
                        })
                        .ok()?;
                    launch.env.push(line.variable());
                    Some(line)
                });
                let follower = launch.as_mut().zip(hot_run).and_then(|(launch, run)| {
                    let built = built.iter().find(|built| built.platform == platform)?;
                    let follower =
                        Follower::new(run, built.followed.clone()?, built, &project_root, launch);
                    follower
                        .inspect_err(|reason| {
                            let message = t!("Build.HotReload.Off", reason = reason);
                            tracing::warn!(target: "build", parent: &build_log, "{message}");
                        })
                        .ok()
                });
                let shipping =
                    deploy::ship(device, platform, profile, &project_root, &built, launch);
                let stopped = async {
                    package::until_cancelled(&cancelled).await;
                    Err(t!("Build.Notification.Cancelled").to_string())
                };
                let deployed = smol::future::or(shipping, stopped).await?;
                Ok(Ran {
                    message: deployed.message,
                    device: name,
                    game: deployed.game,
                    follower,
                    line,
                })
            })
            .await
    })
    .await;
    result.map_err(|error: String| {
        if cancel.load(Ordering::Acquire) {
            return StepError::Cancelled;
        }
        tracing::warn!(parent: &log, "[deploy] {error}");
        if launching {
            crate::findings::game_launch_failed(&root, &error);
        }
        StepError::Failed(
            t!("Build.Deploy.Failed", device = device_name, error = error).to_string(),
        )
    })
}

/// What running a build came to.
struct Ran {
    /// What to tell the user, for a build that went to a device.
    message: Option<String>,
    /// Where it went.
    device: String,
    /// The game its platform started, to watch.
    game: Option<pulsar_platforms::RunningGame>,
    /// What brings changed code into it.
    follower: Option<Follower>,
    /// What panels ask it over, for a game started here.
    line: Option<OpenLine>,
}

/// Tells the user how the build ended and, when running it started a game,
/// watches it. `ran` is what running the build came to.
async fn report_build_result(
    run: BuildRun,
    result: Option<BuildResult>,
    ran: Option<Ran>,
    async_app: &mut AsyncApp,
) {
    let BuildRun {
        name,
        plan,
        project_root,
        window_handle,
        shipment: _,
        publication: _,
        log,
        plays,
    } = run;
    let cancelled = result.is_some();
    match result {
        Some(Ok(done)) => {
            audio::play_build_success();
            let (message, started) = ran.map_or((None, None), |ran| {
                let device = ran.device;
                let (follower, line) = (ran.follower, ran.line);
                let started = ran.game.map(|game| (game, device, follower, line));
                (ran.message, started)
            });
            let _ = async_app.update_window(window_handle, |_, window, cx| {
                window.push_notification(
                    Notification::success(
                        message.unwrap_or_else(|| t!("Build.Notification.Succeeded").to_string()),
                    )
                    .id::<BuildNotification>()
                    .title(name.clone())
                    .progress(1.0)
                    .autohide_delay(Duration::from_secs(3)),
                    cx,
                );
                for warning in plan.warnings.iter().chain(&done.warnings) {
                    window.push_notification(
                        Notification::warning(warning.clone()).title(name.clone()),
                        cx,
                    );
                }
            });
            // Its line stays open for as long as it is watched.
            if let Some((started, device, follower, _line)) = started {
                let log = log.get().cloned().unwrap_or_else(tracing::Span::none);
                // A played game has its own copy of the scene on the graphics
                // card: the editor's viewports give theirs back while it is in
                // front (#2349).
                let _memory =
                    plays.then(engine_backend::services::render_runtimes::hold_for_external_game);
                let again = game::monitor(
                    started,
                    device,
                    log,
                    project_root,
                    window_handle,
                    async_app,
                    follower,
                )
                .await;
                if let Some(again) = again {
                    let _ = async_app.update_window(window_handle, |_, window, cx| {
                        let config = again.config.clone();
                        let args = again.game_args.clone();
                        run_from(&config, Some(again), args, window, cx);
                    });
                }
            }
        }
        Some(Err(StepError::Failed(message))) => {
            audio::play_build_error();
            crate::findings::build_failed(&project_root, &name, &message);
            let _ = async_app.update_window(window_handle, |_, window, cx| {
                window.push_notification(
                    Notification::error(t!("Build.Notification.Failed").to_string())
                        .id::<BuildNotification>()
                        .title(name.clone()),
                    cx,
                );
                failure::show(message, name.clone(), window, cx);
            });
        }
        Some(Err(StepError::Missing(platform, missing))) => {
            audio::play_build_error();
            crate::findings::build_failed(
                &project_root,
                &name,
                &pulsar_platforms::missing_text(&missing),
            );
            let _ = async_app.update_window(window_handle, |_, window, cx| {
                window.push_notification(
                    Notification::error(t!("Build.Notification.Failed").to_string())
                        .id::<BuildNotification>()
                        .title(name.clone()),
                    cx,
                );
                crate::tools::show(platform, missing, name.clone(), window, cx);
            });
        }
        Some(Err(StepError::Cancelled)) | None => {
            let _ = async_app.update_window(window_handle, |_, window, cx| {
                let note = if cancelled {
                    t!("Build.Notification.Cancelled")
                } else {
                    t!("Build.Notification.StoppedUnexpectedly")
                };
                window.push_notification(
                    Notification::info(note.to_string())
                        .id::<BuildNotification>()
                        .title(name.clone())
                        .autohide_delay(Duration::from_secs(3)),
                    cx,
                );
            });
        }
    }
}

/// Run every step of `plan` in order, on the calling (worker) thread.
fn execute(
    plan: &Plan,
    project_root: &std::path::Path,
    progress: &Progress,
    step_title: &Mutex<String>,
    reuse: bool,
) -> BuildResult {
    let _policy = pulsar_nebula::set_policy(plan.cluster.clone());
    // The flag `cancel_build` raises; each cargo command watches it too.
    let cancel = build_cancel().read().0.clone();
    let platforms = check_platforms(plan, project_root, step_title)?;
    let mut made = Vec::new();
    let mut warnings = Vec::new();
    let ranges = progress_ranges(plan);
    let total = plan
        .steps
        .iter()
        .filter(|s| !matches!(s, Step::Run { .. }))
        .count();

    for (ix, (step, range)) in plan.steps.iter().zip(ranges).enumerate() {
        if cancel.load(Ordering::Acquire) {
            return Err(StepError::Cancelled);
        }
        if matches!(step, Step::Run { .. }) {
            break; // launched by the caller once the build is reported done
        }
        *step_title.lock() = format!("{} ({}/{})", step.title(), ix + 1, total);
        let slice = progress.slice(range);
        slice.status("");

        match step {
            Step::RegenerateCoreProjectFiles => {
                let synced = pulsar_project::sync(project_root)
                    .and_then(pulsar_project::SyncReport::ready_to_build)
                    .map_err(|error| StepError::Failed(error.to_string()))?;
                // The game is built without what these name: say so.
                warnings.extend(synced.problems);
                slice.set(100);
            }
            Step::PackContent { platform, profile } => {
                pack::run(*platform, *profile, project_root, &slice, &cancel)?
            }
            Step::Update(invocation) | Step::Clean(invocation) => {
                cargo::run_plain(invocation, project_root, &slice, &cancel)?
            }
            Step::Check {
                platform,
                invocation,
            } => {
                let mut invocation = for_platform(invocation, *platform, &platforms);
                for_players(plan.profile, &mut invocation, *platform, project_root);
                let (invocation, _) = prepared(invocation, *platform, project_root)?;
                cargo::run_compiling(&invocation, project_root, &slice, &cancel)?;
            }
            Step::Build {
                platform,
                invocation,
            } => {
                let mut invocation = for_platform(invocation, *platform, &platforms);
                for_players(plan.profile, &mut invocation, *platform, project_root);
                // Before the build: what changes while it runs is then seen.
                let source = hot_reload::source(&invocation, project_root);
                let (invocation, manifest, known) = build_step(
                    plan,
                    reuse,
                    *platform,
                    invocation,
                    project_root,
                    &slice,
                    &cancel,
                )?;
                let Some(target) = platform.or(TargetPlatform::host()) else {
                    continue;
                };
                let artifact = match package::packager(target) {
                    Some(package) => Some(package::run(
                        package,
                        target,
                        *platform,
                        plan.profile,
                        &invocation.args,
                        manifest.clone(),
                        known.as_ref(),
                        match platform {
                            Some(_) => plan.packs(target),
                            None => plan.packs_host(),
                        },
                        project_root,
                        &slice,
                        &cancel,
                    )?),
                    None => None,
                };
                if cfg!(windows) && target.family() == PlatformFamily::Linux {
                    let warning = t!("Build.Warning.LinuxFromWindows").to_string();
                    if !warnings.contains(&warning) {
                        warnings.push(warning);
                    }
                }
                if plan.profile == BuildProfile::Shipping
                    && let Some(artifact) = &artifact
                {
                    warnings.extend(maker_paths(artifact, project_root));
                }
                made.push(Built {
                    triple: *platform,
                    platform: target,
                    manifest,
                    artifact,
                    followed: source.map(|source| Followed::new(source, &invocation, project_root)),
                    layout: known,
                });
            }
            Step::Run { .. } => unreachable!("handled above"),
        }
    }
    progress.slice((0, 100)).set(100);
    warnings.extend(progress.warnings());
    Ok(Done {
        built: made,
        warnings,
    })
}

/// Compile `invocation` for `platform`, unless the last build of it is still
/// what that would make. Gives the arguments Cargo was (or would have been)
/// given, the manifest a platform made, and the layout when known.
fn build_step(
    plan: &Plan,
    reuse: bool,
    platform: Option<TargetPlatform>,
    invocation: plan::Invocation,
    project_root: &std::path::Path,
    progress: &Progress,
    cancel: &Arc<AtomicBool>,
) -> Result<
    (
        plan::Invocation,
        Option<PathBuf>,
        Option<output::CargoLayout>,
    ),
    StepError,
> {
    let record = reuse
        .then(|| {
            // What the editor shows is what is compared and built.
            pack::save_project_settings(project_root, progress);
            reuse::Reuse::new(plan, platform, &invocation, project_root)
        })
        .flatten();
    if let Some(reused) = record.as_ref().and_then(reuse::Reuse::reusable) {
        progress.status(t!("Build.Progress.UpToDate"));
        progress.set(100);
        let mut invocation = invocation;
        invocation.args = reused.args;
        return Ok((invocation, reused.manifest, Some(reused.layout)));
    }
    let (invocation, manifest) = prepared(invocation, platform, project_root)?;
    let before = record
        .as_ref()
        .and_then(|record| record.snapshot(manifest.as_deref()));
    let messages = cargo::run_compiling(&invocation, project_root, progress, cancel)?;
    let layout = output::resolve_layout(project_root, manifest.as_deref(), None).ok();
    if let (Some(record), Some(before), Some(layout)) = (&record, before, &layout) {
        record.record(
            before,
            &invocation.args,
            manifest.as_deref(),
            &messages,
            layout,
        );
    }
    Ok((invocation, manifest, layout))
}

/// Check what every platform the plan compiles for needs, and get its build
/// settings, before the first step: something missing stops the build here,
/// saying what, not in the middle of a compiler's output.
fn check_platforms(
    plan: &Plan,
    project_root: &std::path::Path,
    step_title: &Mutex<String>,
) -> Result<Vec<(TargetPlatform, BuildSettings)>, StepError> {
    let mut checked: Vec<(TargetPlatform, BuildSettings)> = Vec::new();
    for platform in compiled_platforms(plan, TargetPlatform::host()) {
        let context = TargetContext {
            platform,
            project_root,
        };
        *step_title.lock() = t!(
            "Build.Step.Requirements",
            platform = crate::text::platform_label(platform)
        )
        .to_string();
        let missing = pulsar_platforms::missing_requirements(&context);
        if !missing.is_empty() {
            return Err(StepError::Missing(platform, missing));
        }
        let settings = pulsar_platforms::build_settings(&context);
        checked.push((platform, settings.map_err(StepError::Failed)?));
    }
    Ok(checked)
}

/// The platforms `plan` compiles for, each once. A step that names none
/// compiles for `host`.
fn compiled_platforms(plan: &Plan, host: Option<TargetPlatform>) -> Vec<TargetPlatform> {
    let mut found: Vec<TargetPlatform> = Vec::new();
    for step in &plan.steps {
        let (Step::Check { platform, .. } | Step::Build { platform, .. }) = step else {
            continue;
        };
        if let Some(compiled) = platform.or(host)
            && !found.contains(&compiled)
        {
            found.push(compiled);
        }
    }
    found
}

/// `invocation` with the environment its platform asked for.
fn for_platform(
    invocation: &plan::Invocation,
    platform: Option<TargetPlatform>,
    settings: &[(TargetPlatform, BuildSettings)],
) -> plan::Invocation {
    let mut invocation = invocation.clone();
    let compiled = platform.or(TargetPlatform::host());
    if let Some((_, found)) = settings.iter().find(|(p, _)| Some(*p) == compiled) {
        invocation.envs.extend(found.env.iter().cloned());
    }
    invocation
}

/// A Shipping build is what players get: its program names no folder of this
/// machine.
fn for_players(
    profile: BuildProfile,
    invocation: &mut plan::Invocation,
    platform: Option<TargetPlatform>,
    project_root: &std::path::Path,
) {
    if profile != BuildProfile::Shipping {
        return;
    }
    let Some(platform) = platform.or(TargetPlatform::host()) else {
        return;
    };
    let args = pulsar_platforms::keep_paths_out(platform, project_root, &mut invocation.envs);
    // Before what the configuration gives the program (`-- ...`).
    let at = invocation
        .args
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(invocation.args.len());
    invocation.args.splice(at..at, args);
}

/// The warnings of what was packaged as `artifact`, a program in a folder of its
/// own or a folder, that names folders of this machine.
fn maker_paths(artifact: &std::path::Path, project_root: &std::path::Path) -> Vec<String> {
    let folder = if engine_fs::virtual_fs::is_dir(artifact) {
        artifact
    } else {
        artifact.parent().unwrap_or(artifact)
    };
    let found = pulsar_platforms::maker_paths_in(folder, project_root);
    for problem in &found {
        tracing::warn!(target: "package", "{problem}");
    }
    found
}

/// `invocation` building what `platform` prepared for the project, when it
/// prepares something, with the manifest it made.
fn prepared(
    mut invocation: plan::Invocation,
    platform: Option<TargetPlatform>,
    project_root: &std::path::Path,
) -> Result<(plan::Invocation, Option<PathBuf>), StepError> {
    // A build for this machine is the host platform's.
    let Some((platform, prepare)) = platform
        .or(TargetPlatform::host())
        .and_then(|p| Some((p, pulsar_platforms::support_for(p)?.prepare?)))
    else {
        return Ok((invocation, None));
    };
    let preparation = prepare(&TargetContext {
        platform,
        project_root,
    })
    .map_err(StepError::Failed)?;
    // A platform's package is resolved on its own: check that too.
    pulsar_project::package_plugins::check_build(
        project_root,
        &preparation.manifest,
        &pulsar_project::local_plugins::TrustStore::user(),
    )
    .map_err(StepError::Failed)?;
    // Before what the configuration gives the program (`-- ...`).
    let at = invocation
        .args
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(invocation.args.len());
    invocation.args.splice(at..at, preparation.cargo_args());
    Ok((invocation, Some(preparation.manifest)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_build_for_this_machine_gets_the_settings_of_its_platform() {
        let host = TargetPlatform::LinuxX86_64Gnu;
        let step = |platform| Step::Build {
            platform,
            invocation: plan::Invocation {
                subcommand: "build",
                args: Vec::new(),
                envs: Vec::new(),
            },
        };
        let of = |platform| Plan {
            profile: BuildProfile::Release,
            steps: vec![step(platform), step(platform)],
            cluster: Default::default(),
            warnings: Vec::new(),
        };
        assert_eq!(compiled_platforms(&of(None), Some(host)), [host]);
        assert_eq!(compiled_platforms(&of(Some(host)), Some(host)), [host]);
        assert!(compiled_platforms(&of(None), None).is_empty());
    }

    /// A game built without a plugin of the project is built, and says so.
    #[test]
    fn what_a_build_leaves_out_of_the_game_is_said() {
        // A build can be cancelled through the engine context.
        engine_state::EngineContext::new().set_global();
        // The test program can lie outside the checkout, where its SDK is not found.
        let checkout = concat!(env!("CARGO_MANIFEST_DIR"), "/../../..");
        // SAFETY: std reads and sets the environment under one lock, and no test here reads it from C.
        unsafe { std::env::set_var(pulsar_project::sdk::SDK_ENV, checkout) };
        let dir = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("Pulsar.toml", "[project]\nname = \"Star Fall\"\n");
        // Native code nobody allowed on this machine.
        write(
            "extensions/talk/pulsar-plugin.toml",
            "id = \"acme.talk\"\nname = \"Talk\"\nroot = \"talk\"\n",
        );
        write(
            "extensions/talk/Cargo.toml",
            "[package]\nname = \"talk\"\nversion = \"1.0.0\"\nedition = \"2021\"\n",
        );
        write("extensions/talk/src/lib.rs", "");
        let plan = Plan {
            profile: BuildProfile::Release,
            steps: vec![Step::RegenerateCoreProjectFiles],
            cluster: Default::default(),
            warnings: Vec::new(),
        };
        let progress = Progress::new(Default::default(), Default::default());
        let done = match execute(&plan, dir.path(), &progress, &Default::default(), false) {
            Ok(done) => done,
            Err(error) => panic!("the project is not synced: {error:?}"),
        };
        assert!(
            done.warnings.iter().any(|w| w.contains("acme.talk")),
            "{:?}",
            done.warnings
        );
    }

    #[test]
    fn progress_text_includes_the_detail_when_there_is_one() {
        assert_eq!(
            progress_message("Building (2/3)", "", 40),
            "Building (2/3) (40%)"
        );
        assert_eq!(
            progress_message("Building (2/3)", "Compiling serde", 40),
            "Building (2/3): Compiling serde (40%)"
        );
    }
}

#[cfg(test)]
mod play_tests {
    use super::*;

    #[test]
    fn play_builds_and_runs_and_hands_the_game_its_arguments() {
        let config = play_configuration();
        let plan = plan::plan(&config, TargetPlatform::host()).unwrap();
        let mut run = plan
            .steps
            .iter()
            .find_map(|step| match step {
                Step::Run { invocation, .. } => Some(invocation.clone()),
                _ => None,
            })
            .expect("a run step");
        append_game_args(&mut run, &["--play-level".to_owned(), "a b".to_owned()]);
        let given: Vec<&String> = run.args.iter().skip_while(|a| *a != "--").collect();
        assert_eq!(given, ["--", "--play-level", "a b"]);
        append_game_args(&mut run, &["--more".to_owned()]);
        assert_eq!(run.args.iter().filter(|a| *a == "--").count(), 1);
    }
}
