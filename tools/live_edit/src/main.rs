//! The editor, with the engine's own code changing while it runs.
//!
//! It builds the editor, starts it, and watches the source of every crate of this
//! checkout. An edit of what functions do is compiled, one crate, and the changed
//! functions are replaced in the running editor. Any other edit is said to need a
//! new start, and why.
//!
//! ```text
//! just live [--build "<cargo build arguments>"] [-- <the editor's arguments>]
//! ```
//!
//! `.agents/LIVE_EDIT.md` has the whole of it. Nothing of this is in the editor:
//! this program changes its memory from outside, as a debugger does.

#[cfg(not(all(
    target_arch = "x86_64",
    any(target_os = "linux", target_os = "windows")
)))]
compile_error!("live_edit writes x86-64 code into programs on Linux and Windows only");

mod cargo;
#[cfg(windows)]
mod coff;
mod compile;
mod disk;
mod editor;
#[cfg(target_os = "linux")]
mod elf;
mod image;
mod library;
mod link;
mod machine;
mod packages;
mod plan;
mod process;
mod session;
mod snapshot;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Child, ExitCode};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use clap::Parser;
use notify::{RecursiveMode, Watcher as _};
use tracing::{error, info, warn};

use editor::Work;
use packages::Packages;
use process::Process;
use session::{Outcome, Session};
use snapshot::Snapshot;

/// An editor writes a file in steps: an edit counts once nothing was written for
/// this long.
const REST: Duration = Duration::from_millis(120);
/// How often this looks whether the editor is still there.
const LOOK: Duration = Duration::from_millis(500);

#[derive(Parser)]
#[command(about = "Run the editor and change the engine's code while it runs")]
struct Arguments {
    /// The arguments of the `cargo build` that makes the editor.
    #[arg(long, default_value = "-p pulsar_engine", allow_hyphen_values = true)]
    build: String,
    /// The program the build makes.
    #[arg(long, default_value = "pulsar_engine")]
    program: String,
    /// The editor's own arguments.
    #[arg(last = true)]
    editor: Vec<String>,
}

fn main() -> ExitCode {
    // Cargo runs this in the compiler's place to learn how it calls it.
    if let Some(done) = snapshot::record() {
        return done.unwrap_or_else(|error| {
            eprintln!("{error:#}");
            ExitCode::FAILURE
        });
    }
    tracing_subscriber::fmt()
        .with_env_filter(std::env::var("RUST_LOG").unwrap_or_else(|_| "info".into()))
        .with_target(false)
        .init();
    match run(&Arguments::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            error!("{error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(arguments: &Arguments) -> Result<()> {
    let repository = std::env::current_dir()?;
    let packages = Packages::read(&repository)?;
    let events = watch(&packages)?;
    let build: Vec<String> = arguments
        .build
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    let mut work = None;
    for start in 0_usize.. {
        // Read before the build: what is written while it runs is then an edit.
        let sources = session::read_sources(&packages)?;
        let Some(built) = Snapshot::build(&repository, &build)? else {
            if work.is_none() {
                bail!("the editor did not build");
            }
            warn!(
                "The editor starts, with your work open, once it builds: save a file to try again"
            );
            events
                .recv()
                .context("the source is not watched any more")?;
            continue;
        };
        let started = Instant::now();
        let name = format!("{}{}", arguments.program, std::env::consts::EXE_SUFFIX);
        let program = built.folder.join(name);
        let mut child = editor::start(&program, &repository, &arguments.editor, work.as_ref())?;
        let left = built.folder.join("live_edit_work");
        let serve = || {
            // The editor loads meanwhile.
            let folder = built.folder.join("live_edit_build");
            let snapshot = built.keep(&repository, &build, &folder)?;
            let process = Process::open(child.id())?;
            let folder = folder.join("crates");
            let mut session = Session::new(packages.clone(), sources, snapshot, process, folder);
            session.prepare()?;
            info!(
                took = ?started.elapsed(),
                "Ready: save a file of the engine and the editor has it. Enter starts the editor \
                 again with your work open"
            );
            let again = || Ok(Snapshot::build(&repository, &build)?.is_some());
            // The editor can still be reading the folder it was started with.
            follow(
                &mut session,
                &mut child,
                &events,
                &left.join((start % 2).to_string()),
                again,
            )
        };
        let result = serve();
        match (&result, child.try_wait()?) {
            (Ok(Some(_)), _) => info!("The editor ended, and starts again"),
            (_, Some(status)) => info!(%status, "The editor ended"),
            // It would go on without what brings the edits in.
            (_, None) => child.kill()?,
        }
        work = result?;
        if work.is_none() {
            break;
        }
    }
    Ok(())
}

/// Something the person did.
enum Event {
    /// Saved a source file of this package.
    Saved(String),
    /// Asked for a new start.
    Again,
}

/// Bring every edit in until the editor ends. With work when it is to start again:
/// it leaves that in `folder`. `build` says whether the editor builds.
fn follow(
    session: &mut Session,
    child: &mut Child,
    events: &Receiver<Event>,
    folder: &Path,
    build: impl Fn() -> Result<bool>,
) -> Result<Option<Work>> {
    let mut waiting = BTreeSet::new();
    loop {
        match events.recv_timeout(if waiting.is_empty() { LOOK } else { REST }) {
            Ok(Event::Saved(package)) => {
                waiting.insert(package);
                continue;
            }
            Ok(Event::Again) => {
                // Windows lets nobody replace the files of a running program. Where
                // it can be, the editor goes on until the next one is there.
                if !cfg!(windows) && !build()? {
                    warn!("The editor goes on: the new one does not build");
                    continue;
                }
                disk::remove(folder)?;
                match editor::hand_over(child, folder) {
                    Ok(work) => return Ok(Some(work)),
                    Err(error) => warn!("The editor goes on: {error:#}"),
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => bail!("the source is not watched any more"),
        }
        if child.try_wait()?.is_some() || !session.is_running() {
            return Ok(None);
        }
        for package in std::mem::take(&mut waiting) {
            edit(session, child.id(), &package);
        }
    }
}

fn edit(session: &mut Session, id: u32, package: &str) {
    match session.edit(package) {
        Ok(Outcome::Nothing) => info!("{package}: nothing the running editor uses changed"),
        Ok(Outcome::Absent) => warn!(
            "{package}: the running editor has no such function to replace. Either nothing uses it \
             yet, or it is a part of the functions that do, and then needs a new start (press Enter)"
        ),
        Ok(Outcome::Live(live)) => {
            info!(
                compiled = ?live.compiled,
                applied = ?live.applied,
                paused = ?live.pause.took,
                redirected = live.redirected,
                replaced = live.replaced,
                "{package}: live",
            );
            if let Err(error) = editor::redraw(id) {
                warn!("the edit shows when the editor draws next: {error:#}");
            }
        }
        Ok(Outcome::Errors(words)) => error!("{package} does not compile\n{words}"),
        Ok(Outcome::Restart(why)) => warn!("{package} needs a new start (press Enter): {why}"),
        Err(error) => error!("{package}: {error:#}"),
    }
}

/// Tell of every source file that is saved, and of Enter, from now on.
fn watch(packages: &Packages) -> Result<Receiver<Event>> {
    let folders: Vec<(PathBuf, String)> = packages
        .iter()
        .map(|(name, package)| (package.source.clone(), name.to_owned()))
        .collect();
    let (send, receive) = channel();
    let (known, saved) = (folders.clone(), send.clone());
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let Ok(event) = event else { return };
        if event.kind.is_access() {
            return;
        }
        for path in event.paths.iter().filter(|path| is_rust(path)) {
            let inside = known.iter().filter(|(folder, _)| path.starts_with(folder));
            // The innermost, where a package is inside another's folder.
            if let Some((_, name)) = inside.max_by_key(|(folder, _)| folder.as_os_str().len()) {
                let _ = saved.send(Event::Saved(name.clone()));
            }
        }
    })?;
    for (folder, _) in &folders {
        watcher
            .watch(folder, RecursiveMode::Recursive)
            .with_context(|| folder.display().to_string())?;
    }
    std::thread::spawn(move || {
        // Ends where there is nobody to press it.
        for _ in std::io::stdin().lines().map_while(Result::ok) {
            if send.send(Event::Again).is_err() {
                break;
            }
        }
    });
    // It watches for as long as this program runs.
    std::mem::forget(watcher);
    Ok(receive)
}

fn is_rust(path: &Path) -> bool {
    path.extension().is_some_and(|kind| kind == "rs")
}
