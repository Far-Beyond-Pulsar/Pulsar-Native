//! Build & Run with hot reload, without the editor.
//!
//! It generates the project's crates, builds its game for this machine to take
//! changed code, starts it, and brings every edit of `src/` into it: as a patch,
//! or with a new start that goes on from where the game was. It is how hot
//! reload is tried and measured on a machine nobody is sitting at:
//!
//! ```text
//! cargo run -p hot_reload -- <project> [--debug] [-- <the game's arguments>]
//! ```

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use clap::Parser;
use engine_fs::virtual_fs;
use hot_patch::{Build, CompileError, Listener, Outcome, Program, Session, Watched};
use pulsar_platforms::{TargetContext, TargetPlatform};
use tracing::{error, info, warn};

// Linked for what they register: the language of `src/` and this machine as a
// target.
use platform_linux_plugin as _;
use platform_windows_plugin as _;
use rust_plugin as _;

/// How long a game gets to end when it is told to.
const PATIENCE: Duration = Duration::from_secs(20);

#[derive(Parser)]
#[command(about = "Build and run a project's game, changing its code while it runs")]
struct Arguments {
    /// The project's folder.
    project: PathBuf,
    /// Build it unoptimised instead of in release.
    #[arg(long)]
    debug: bool,
    /// The game's own arguments.
    #[arg(last = true)]
    game: Vec<String>,
}

fn main() -> Result<(), String> {
    tracing_subscriber::fmt()
        .with_env_filter(std::env::var("RUST_LOG").unwrap_or_else(|_| "info".into()))
        .init();
    let arguments = Arguments::parse();
    let project = std::path::absolute(&arguments.project).map_err(|error| error.to_string())?;
    let mut saved = None;
    // Each turn is one game, from its build to the edit it cannot take.
    while let Some(folder) = run(&arguments, &project, saved.as_deref())? {
        saved = Some(folder);
    }
    Ok(())
}

/// Build and run the game, going on from the save in `saved`, until it ends or
/// has to start again: then its new save, or the folder without one.
fn run(
    arguments: &Arguments,
    project: &Path,
    saved: Option<&Path>,
) -> Result<Option<PathBuf>, String> {
    let watched = Watched::new(&project.join("src")).map_err(|error| error.to_string())?;
    sync(project)?;
    let platform = TargetPlatform::host().ok_or("this machine is no platform games run on")?;
    let prepare = pulsar_platforms::support_for(platform)
        .and_then(|support| support.prepare)
        .ok_or("no plugin builds games for this machine")?;
    let context = TargetContext {
        platform,
        project_root: project,
    };
    let prepared = prepare(&context)?;
    let mut build = Build {
        args: prepared.cargo_args(),
        envs: Vec::new(),
        folder: project.to_owned(),
        code: pulsar_project::CODE_PACKAGE.to_owned(),
    };
    if !arguments.debug {
        build.args.push("--release".into());
    }
    build
        .args
        .extend(["--features".into(), pulsar_hot_reload::FEATURE.into()]);

    let started = Instant::now();
    let built = Command::new("cargo")
        .arg("build")
        .args(&build.args)
        .current_dir(project)
        .status()
        .map_err(|error| format!("cargo: {error}"))?;
    if !built.success() {
        return Err("the game did not build".into());
    }
    info!(took = ?started.elapsed(), "Built");

    let output = prepared
        .target_dir
        .join(if arguments.debug { "debug" } else { "release" });
    let name = program_name(&prepared.manifest)?;
    let path = output.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let listener = Listener::new().map_err(|error| error.to_string())?;
    let mut game = start(&path, project, &output, &listener, saved, &arguments.game)?;
    let result = follow(
        &mut game,
        &path,
        &listener,
        build,
        watched,
        project,
        &prepared.target_dir,
    );
    let _ = game.kill();
    let _ = game.wait();
    result
}

/// Bring edits into `game` until it ends or has to start again.
fn follow(
    game: &mut Child,
    path: &Path,
    listener: &Listener,
    build: Build,
    watched: Watched,
    project: &Path,
    target: &Path,
) -> Result<Option<PathBuf>, String> {
    let started = Instant::now();
    let program = Program::read(path).map_err(|error| error.to_string())?;
    info!(took = ?started.elapsed(), "Read the program's symbols");
    let ended = std::cell::RefCell::new(game);
    let has_ended = || !matches!(ended.borrow_mut().try_wait(), Ok(None));
    let Some(link) = listener.wait(&has_ended) else {
        return Err("the game ended before it connected".into());
    };
    let folder = target.join("pulsar").join("hot-reload");
    let mut session = Session::new(program, link, build, watched, &folder.join("patches"))
        .map_err(|error| error.to_string())?;
    info!("Following src/");
    loop {
        match session.next(&has_ended, &|| sync(project)) {
            Outcome::Patched { took } => info!(?took, "Patched"),
            Outcome::Errors(CompileError::Errors(errors)) => {
                error!("It does not compile:\n{}", errors.join("\n"));
            }
            Outcome::Errors(CompileError::Cargo(why)) => error!("{why}"),
            Outcome::Ended => return Ok(None),
            Outcome::Restart(why) => {
                info!("Starting again: {why}");
                let save = folder.join("save");
                let (saved, gone) = session.hand_over(&save, PATIENCE);
                if let Err(error) = saved {
                    warn!("The game starts over, its state was not saved: {error}");
                    let _ = virtual_fs::delete_path(&save);
                }
                if !gone {
                    warn!("The game did not end when it was told to");
                }
                return Ok(Some(save));
            }
        }
    }
}

fn sync(project: &Path) -> Result<(), String> {
    let report = pulsar_project::sync(project).map_err(|error| error.to_string())?;
    for problem in &report.problems {
        warn!("{problem}");
    }
    Ok(())
}

fn start(
    program: &Path,
    project: &Path,
    output: &Path,
    listener: &Listener,
    saved: Option<&Path>,
    arguments: &[String],
) -> Result<Child, String> {
    let libraries = smol::block_on(pulsar_platforms::build_library_path(project, output))?;
    let mut game = Command::new(program);
    game.args(arguments)
        .current_dir(project)
        .env(pulsar_platforms::LIBRARY_PATH, libraries)
        .env(
            pulsar_hot_reload::LINK,
            listener.link().map_err(|error| error.to_string())?,
        );
    if let Some(saved) = saved.filter(|saved| virtual_fs::is_dir(saved)) {
        game.env(pulsar_hot_reload::RESTORE, saved);
    }
    game.spawn()
        .map_err(|error| format!("{}: {error}", program.display()))
}

/// The program the made package at `manifest` builds.
fn program_name(manifest: &Path) -> Result<String, String> {
    let text = virtual_fs::read_to_string(manifest).map_err(|error| error.to_string())?;
    let made: toml::Table = toml::from_str(&text).map_err(|error| error.to_string())?;
    made["bin"][0]["name"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("{} builds no program", manifest.display()))
}
