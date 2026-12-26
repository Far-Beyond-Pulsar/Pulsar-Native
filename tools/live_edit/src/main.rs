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
//! `docs/public/docs/engine-dev/building/live-edit.md` has the whole of it. Nothing of this is in the editor:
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
mod remote;
mod session;
mod snapshot;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Child, ExitCode};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use clap::Parser;
use live_edit_link::{EditResult, PackageResult, Phase, State};
use notify::{RecursiveMode, Watcher as _};
use tracing::{error, info, warn};

use editor::Work;
use packages::Packages;
use process::Process;
use remote::Remote;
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
    let (send, events) = watch(&packages)?;
    let mut board = Board::new();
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
        let remote = Remote::listen(send.clone(), board.on_save)?;
        // What was saved before this build is in it.
        board.forget();
        let mut child = editor::start(
            &program,
            &repository,
            &arguments.editor,
            work.as_ref(),
            &remote.link,
        )?;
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
                &remote,
                &mut board,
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
pub enum Event {
    /// Saved a source file of this package.
    Saved(String),
    /// Asked for a new start.
    Again,
    /// Asked for what waits to go in.
    Apply,
    /// Asked for edits to go in on every save, or only when asked.
    OnSave(bool),
}

/// What the editor's Reload Code button shows. Kept by this program, which
/// outlives the editor.
struct Board {
    /// Stays over a new start.
    on_save: bool,
    /// Packages with saved edits that did not go in.
    waiting: BTreeSet<String>,
    results: BTreeMap<String, PackageResult>,
    /// Packages saved since the editor was built.
    edited: BTreeSet<String>,
    number: u64,
}

impl Board {
    fn new() -> Self {
        Self {
            on_save: true,
            waiting: BTreeSet::new(),
            results: BTreeMap::new(),
            edited: BTreeSet::new(),
            number: 0,
        }
    }

    /// The editor is new: it has every edit.
    fn forget(&mut self) {
        self.waiting.clear();
        self.results.clear();
        self.edited.clear();
    }

    fn state(&self, phase: Phase) -> State {
        State {
            phase,
            on_save: self.on_save,
            waiting: self.waiting.iter().cloned().collect(),
            results: self.results.values().cloned().collect(),
        }
    }

    /// An edit of `package` is held until it is asked for.
    fn hold(&mut self, package: String) {
        // The new source can do without.
        if let Some(EditResult::NewStart { .. }) = self.results.get(&package).map(|one| &one.result)
        {
            self.results.remove(&package);
        }
        self.waiting.insert(package);
    }

    /// Note what became of `package`: `None` when nothing is different.
    fn note(&mut self, package: &str, result: Option<EditResult>) {
        let went_in = matches!(
            result,
            None | Some(EditResult::Live { .. } | EditResult::Unused)
        );
        if went_in {
            self.waiting.remove(package);
        }
        let Some(result) = result else {
            self.results.remove(package);
            return;
        };
        self.number += 1;
        let result = PackageResult {
            package: package.to_owned(),
            number: self.number,
            result,
        };
        self.results.insert(package.to_owned(), result);
    }
}

/// Bring edits in until the editor ends. With work when it is to start again:
/// it leaves that in `folder`. `build` says whether the editor builds.
#[allow(clippy::too_many_arguments)]
fn follow(
    session: &mut Session,
    child: &mut Child,
    events: &Receiver<Event>,
    remote: &Remote,
    board: &mut Board,
    folder: &Path,
    build: impl Fn() -> Result<bool>,
) -> Result<Option<Work>> {
    // Looked at once nothing was written for a while. A package that did not go in
    // waits, and is only tried again once it is saved or asked for.
    let mut saved = BTreeSet::new();
    let mut is_asked = false;
    let mut is_alone = false;
    remote.show(board.state(Phase::Ready));
    loop {
        match events.recv_timeout(if saved.is_empty() { LOOK } else { REST }) {
            Ok(Event::Saved(package)) => {
                board.edited.insert(package.clone());
                saved.insert(package);
                continue;
            }
            Ok(Event::Apply) => is_asked = true,
            Ok(Event::OnSave(on)) => {
                board.on_save = on;
                is_asked |= on;
                remote.show(board.state(Phase::Ready));
            }
            Ok(Event::Again) => {
                remote.show(board.state(Phase::Building));
                // Windows lets nobody replace the files of a running program. Where
                // it can be, the editor goes on until the next one is there.
                if !cfg!(windows) && !build()? {
                    let why = "the new one does not build";
                    warn!("The editor goes on: {why}");
                    remote.refused(why.to_owned());
                } else {
                    disk::remove(folder)?;
                    match editor::hand_over(child, folder) {
                        Ok(work) => return Ok(Some(work)),
                        Err(error) => {
                            warn!("The editor goes on: {error:#}");
                            remote.refused(format!("{error:#}"));
                        }
                    }
                }
                remote.show(board.state(Phase::Ready));
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => bail!("the source is not watched any more"),
        }
        if child.try_wait()?.is_some() || !session.is_running() {
            return Ok(None);
        }
        if !is_alone && remote.is_lost() {
            is_alone = true;
            if !board.on_save {
                warn!("The editor's button is gone: what waits goes in, and every save");
                is_asked = true;
            }
            // An editor that ends closes the connection first: look again.
            continue;
        }
        let mut due = BTreeSet::new();
        let is_held = !board.on_save && !is_alone;
        if is_held && !saved.is_empty() {
            for package in std::mem::take(&mut saved) {
                if session.is_changed(&package) {
                    board.hold(package);
                } else {
                    board.note(&package, None);
                }
            }
            remote.show(board.state(Phase::Ready));
        } else {
            board.waiting.extend(saved.iter().cloned());
            due.append(&mut saved);
        }
        if std::mem::take(&mut is_asked) {
            due.extend(board.waiting.iter().cloned());
        }
        if due.is_empty() {
            continue;
        }
        for package in due {
            remote.show(board.state(Phase::Applying {
                package: package.clone(),
            }));
            let result = edit(session, child.id(), &package, &board.edited);
            board.note(&package, result);
        }
        remote.show(board.state(Phase::Ready));
    }
}

/// Bring the edits of `package` in, and say what became of them.
fn edit(
    session: &mut Session,
    id: u32,
    package: &str,
    edited: &BTreeSet<String>,
) -> Option<EditResult> {
    Some(match session.edit(package) {
        Ok(Outcome::Nothing) => {
            info!("{package}: nothing the running editor uses changed");
            return None;
        }
        Ok(Outcome::Absent) => {
            warn!(
                "{package}: the running editor has no such function to replace. Either nothing \
                 uses it yet, or it is a part of the functions that do, and then needs a new start \
                 (press Enter)"
            );
            EditResult::Unused
        }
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
            EditResult::Live {
                compiled_ms: live.compiled.as_millis() as u64,
                applied_ms: live.applied.as_millis() as u64,
            }
        }
        Ok(Outcome::Errors(errors)) => {
            let words: String = errors.iter().map(|error| error.rendered.as_str()).collect();
            error!("{package} does not compile\n{words}");
            let newer = session.edited_dependencies(package, edited);
            let hint = (!newer.is_empty()).then(|| {
                format!(
                    "It may use something new in {}, which it only sees after a new start",
                    newer.join(", ")
                )
            });
            if let Some(hint) = &hint {
                warn!("{package}: {hint}");
            }
            EditResult::Errors { errors, hint }
        }
        Ok(Outcome::Restart(why)) => {
            warn!("{package} needs a new start (press Enter): {why}");
            EditResult::NewStart { why }
        }
        Err(error) => {
            error!("{package}: {error:#}");
            EditResult::Failed {
                why: format!("{error:#}"),
            }
        }
    })
}

/// Tell of every source file that is saved, and of Enter, from now on.
fn watch(packages: &Packages) -> Result<(Sender<Event>, Receiver<Event>)> {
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
    let enter = send.clone();
    std::thread::spawn(move || {
        // Ends where there is nobody to press it.
        for _ in std::io::stdin().lines().map_while(Result::ok) {
            if enter.send(Event::Again).is_err() {
                break;
            }
        }
    });
    // It watches for as long as this program runs.
    std::mem::forget(watcher);
    Ok((send, receive))
}

fn is_rust(path: &Path) -> bool {
    path.extension().is_some_and(|kind| kind == "rs")
}
