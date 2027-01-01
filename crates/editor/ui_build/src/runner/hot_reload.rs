//! Hot reload of a game started here: its `src/` is followed while it runs, and
//! an edit is brought into it (`hot_patch`, `docs/public/docs/engine-dev/building/hot-reload.md`).
//!
//! What a patch cannot carry needs a new start. The new code is compiled first,
//! with the game running; then the game saves where it is and ends, and the same
//! configuration is run again, going on from that save.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use editor_task_queue::{ThreadRole, ThreadSpec};
use engine_state::build_config::{BuildConfiguration, TargetPlatform};
use gpui::{AnyWindowHandle, AppContext as _, AsyncApp};
use hot_patch::{Build, CompileError, Listener, Outcome, Program, Session, Watched};
use pulsar_platforms::LaunchRequest;
use rust_i18n::t;
use ui::ContextModal as _;
use ui::notification::Notification;

use super::output::{CargoLayout, output_dir, resolve_layout};
use super::package::Built;
use super::plan::Invocation;

/// How long a game gets to end when it is told to.
const PATIENCE: Duration = Duration::from_secs(20);

/// The build of a game whose code is followed: what compiles the code again, and
/// the source as it was before the build.
#[derive(Clone, Debug)]
pub(crate) struct Followed {
    watched: Watched,
    build: Build,
}

/// The project's source as it is, for the build `invocation` is about to make;
/// `None` for a project without Rust code, and for a build that does not ask for
/// hot reload.
pub(super) fn source(invocation: &Invocation, project_root: &Path) -> Option<Watched> {
    let asked = invocation
        .args
        .iter()
        .flat_map(|arg| arg.split(','))
        .any(|feature| feature == pulsar_hot_reload::FEATURE);
    if !asked {
        return None;
    }
    Watched::new(&project_root.join("src"))
        .inspect_err(|error| tracing::warn!("Hot reload: src/ cannot be read: {error}"))
        .ok()
        .filter(|source| !source.is_empty())
}

impl Followed {
    /// The code of the build `invocation` made of `source`.
    pub fn new(source: Watched, invocation: &Invocation, project_root: &Path) -> Self {
        Self {
            watched: source,
            build: Build {
                args: invocation.args.clone(),
                envs: invocation.envs.clone(),
                folder: project_root.to_owned(),
                code: pulsar_project::CODE_PACKAGE.to_owned(),
            },
        }
    }
}

/// A run with hot reload: what is run again when the game needs a new start.
#[derive(Clone, Debug)]
pub(crate) struct HotRun {
    pub config: BuildConfiguration,
    /// Whether a game that ran is started again.
    pub goes_on: bool,
    /// What the game is given each time it starts.
    pub game_args: Vec<String>,
    /// The save it goes on from, when it could save.
    restore: Option<PathBuf>,
}

impl HotRun {
    pub fn first(config: &BuildConfiguration, game_args: Vec<String>) -> Self {
        Self {
            config: config.clone(),
            goes_on: false,
            game_args,
            restore: None,
        }
    }
}

/// Follows a game that is being started.
pub(crate) struct Follower {
    run: HotRun,
    listener: Listener,
    followed: Followed,
    project_root: PathBuf,
    manifest: Option<PathBuf>,
    triple: Option<TargetPlatform>,
    layout: Option<CargoLayout>,
}

/// What the follower tells the editor.
enum Said {
    Patched(Duration),
    Errors(String),
    /// The game is ending, to be started again: why, and its save.
    Restart(String, Option<PathBuf>),
}

impl Follower {
    /// Have `request` start `built` so that it can be followed; its code is
    /// `followed`.
    pub fn new(
        run: HotRun,
        followed: Followed,
        built: &Built,
        project_root: &Path,
        request: &mut LaunchRequest,
    ) -> Result<Self, String> {
        if request.instances > 1 {
            return Err(t!("Build.HotReload.OneCopy").to_string());
        }
        let listener = Listener::new().map_err(|error| error.to_string())?;
        let link = listener.link().map_err(|error| error.to_string())?;
        request.env.push((pulsar_hot_reload::LINK.into(), link));
        if let Some(save) = &run.restore {
            let save = save.to_string_lossy().into_owned();
            request.env.push((pulsar_hot_reload::RESTORE.into(), save));
        }
        Ok(Self {
            run,
            listener,
            followed,
            project_root: project_root.to_owned(),
            manifest: built.manifest.clone(),
            triple: built.triple,
            layout: built.layout.clone(),
        })
    }

    /// Follow the source until the game ends (`over`) or needs a new start.
    fn follow(
        self,
        log: &tracing::Span,
        over: &AtomicBool,
        say: &smol::channel::Sender<Said>,
    ) -> Result<(), String> {
        let stop = || over.load(Ordering::Acquire);
        let layout = resolve_layout(
            &self.project_root,
            self.manifest.as_deref(),
            self.layout.as_ref(),
        )?;
        let program = self.program(&layout)?;
        let Some(game) = self.listener.wait(&stop) else {
            return Ok(());
        };
        let folder = layout.target_directory.join("pulsar").join("hot-reload");
        let Followed { watched, build } = self.followed;
        let mut session = Session::new(program, game, build, watched, &folder.join("patches"))
            .map_err(|error| error.to_string())?;
        tracing::info!(target: "game", parent: log, "{}", t!("Build.HotReload.Following"));
        let sync = || {
            pulsar_project::sync(&self.project_root)
                .and_then(pulsar_project::SyncReport::ready_to_build)
                .map(drop)
                .map_err(|error| error.to_string())
        };
        loop {
            let said = match session.next(&stop, &sync) {
                Outcome::Ended => return Ok(()),
                Outcome::Patched { took } => Said::Patched(took),
                Outcome::Errors(CompileError::Errors(errors)) => Said::Errors(errors.join("\n")),
                Outcome::Errors(CompileError::Cargo(error)) => Said::Errors(error),
                Outcome::Restart(why) => {
                    let save = folder.join("save");
                    let (saved, gone) = session.hand_over(&save, PATIENCE);
                    if let Err(error) = &saved {
                        tracing::warn!(
                            target: "game",
                            parent: log,
                            "{}",
                            t!("Build.HotReload.NotSaved", error = error)
                        );
                    }
                    let _ = say.send_blocking(Said::Restart(why, saved.is_ok().then_some(save)));
                    if !gone {
                        super::game::stop();
                    }
                    return Ok(());
                }
            };
            let _ = say.send_blocking(said);
        }
    }

    /// The program Cargo made: the one that runs is a copy of it, and what names
    /// its functions is beside this one.
    fn program(&self, layout: &CargoLayout) -> Result<Program, String> {
        let profile = self.run.config.profile;
        let folder = output_dir(&layout.target_directory, self.triple, profile);
        let binaries = layout.package.binaries.iter();
        let path = binaries
            .map(|name| folder.join(format!("{name}{}", std::env::consts::EXE_SUFFIX)))
            .find(|path| engine_fs::virtual_fs::is_file(path))
            .ok_or_else(|| format!("{}: no program", folder.display()))?;
        Program::read(&path).map_err(|error| error.to_string())
    }

    /// Follow the source beside a game that runs, telling the user what becomes
    /// of each edit. When the game needs a new start, what to run.
    pub async fn run(
        self,
        log: tracing::Span,
        over: Arc<AtomicBool>,
        window_handle: AnyWindowHandle,
        mut async_app: AsyncApp,
    ) -> Option<HotRun> {
        let name = self.run.config.name.clone();
        let mut run = self.run.clone();
        let project_root = self.project_root.clone();
        let (say, said) = smol::channel::unbounded();
        let thread_log = log.clone();
        let thread = editor_task_queue::spawn_thread(
            ThreadSpec::new("hot reload", ThreadRole::Io),
            move || {
                if let Err(error) = self.follow(&thread_log, &over, &say) {
                    let message = t!("Build.HotReload.Off", reason = error);
                    tracing::warn!(target: "game", parent: &thread_log, "{message}");
                }
            },
        );
        if let Err(error) = thread {
            tracing::warn!("Hot reload: no thread to follow src/ on: {error}");
        }
        // Ends with the thread: that drops the sender.
        while let Ok(said) = said.recv().await {
            let mut again = None;
            let note = match said {
                Said::Patched(took) => {
                    crate::findings::clear_build();
                    let seconds = format!("{:.1}", took.as_secs_f32());
                    let message = t!("Build.HotReload.Patched", seconds = seconds).to_string();
                    tracing::info!(target: "game", parent: &log, "{message}");
                    Notification::success(message).autohide_delay(Duration::from_secs(2))
                }
                Said::Errors(errors) => {
                    tracing::error!(target: "game", parent: &log, "{errors}");
                    crate::findings::build_failed(&project_root, &name, &errors);
                    Notification::error(t!("Build.HotReload.Errors").to_string())
                }
                Said::Restart(why, save) => {
                    let message = t!("Build.HotReload.Restart", reason = why).to_string();
                    tracing::info!(target: "game", parent: &log, "{message}");
                    again = Some(save);
                    Notification::info(message).autohide_delay(Duration::from_secs(4))
                }
            };
            let title = t!("Build.HotReload.Title").to_string();
            let _ = async_app.update_window(window_handle, |_, window, cx| {
                window.push_notification(note.id::<HotReloadNotification>().title(title), cx);
            });
            if let Some(save) = again {
                run.goes_on = true;
                run.restore = save;
                return Some(run);
            }
        }
        None
    }
}

/// One notification, replaced in place: only the last edit matters.
struct HotReloadNotification;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_code_built_for_hot_reload_is_followed() {
        let project = tempfile::tempdir().unwrap();
        let mut invocation = Invocation {
            subcommand: "build",
            args: vec!["--release".into()],
            envs: Vec::new(),
        };
        std::fs::create_dir(project.path().join("src")).unwrap();
        std::fs::write(project.path().join("src/door.rs"), "").unwrap();
        assert!(source(&invocation, project.path()).is_none());
        invocation
            .args
            .extend(["--features".into(), pulsar_hot_reload::FEATURE.into()]);
        assert!(source(&invocation, project.path()).is_some());
        std::fs::remove_file(project.path().join("src/door.rs")).unwrap();
        assert!(source(&invocation, project.path()).is_none());
    }
}
