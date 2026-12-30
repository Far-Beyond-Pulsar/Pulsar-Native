//! Running a game on this machine: what a platform whose games run where they
//! are built does with a Run.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use engine_fs::virtual_fs;
use smol::process::{Child, Stdio};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

use crate::{
    GameFailure, GameMetrics, GameSample, LaunchRequest, RunningGame, SAMPLE_EVERY, ShipOutcome,
    Shipment, Shipping, follow, tool,
};

const QUERY_TIMEOUT: Duration = Duration::from_secs(60);
/// The longest later copies wait for the first to be ready for them.
const READY_WAIT: Duration = Duration::from_secs(90);
const READY_POLL: Duration = Duration::from_millis(500);

/// Where this system looks for the libraries a program loads.
pub const LIBRARY_PATH: &str = if cfg!(windows) {
    "PATH"
} else if cfg!(target_os = "macos") {
    "DYLD_FALLBACK_LIBRARY_PATH"
} else {
    "LD_LIBRARY_PATH"
};

/// The `ship` of a platform whose built games run here: it starts the packaged
/// program, finding its libraries beside it; without a package, the program
/// Cargo left, told where its libraries are.
pub fn ship_here(shipment: Shipment) -> Shipping {
    Box::pin(async move {
        let program = match &shipment.artifact {
            Some(packaged) => packaged.clone(),
            None => {
                let name = shipment
                    .names
                    .first()
                    .ok_or_else(|| "the build made no program".to_owned())?;
                shipment
                    .build_dir
                    .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
            }
        };
        if !virtual_fs::is_file(&program) {
            return Err(format!("The build left no {}", program.display()));
        }
        let Some(request) = shipment.launch.clone() else {
            return Ok(ShipOutcome::Installed);
        };
        let libraries = library_path(&shipment, &program).await?;
        let game = Game {
            program,
            folder: shipment.project_root.clone(),
            libraries,
            request,
            copies: Copies::default(),
        };
        // The first copy starts now, so that one that cannot is a failed Run.
        let first = game.start(0)?;
        Ok(ShipOutcome::Running(RunningGame::new(game.watch(first))))
    })
}

/// [`LIBRARY_PATH`] for the program.
async fn library_path(shipment: &Shipment, program: &Path) -> Result<String, String> {
    match &shipment.artifact {
        Some(_) => with_current(program.parent().map(PathBuf::from).into_iter().collect()),
        None => build_library_path(&shipment.project_root, &shipment.build_dir).await,
    }
}

/// [`LIBRARY_PATH`] for a program run from where Cargo built it
/// (`build_dir`): the shared Rust libraries are the build's own and the
/// toolchain's.
pub async fn build_library_path(project_root: &Path, build_dir: &Path) -> Result<String, String> {
    let args = ["--print", "target-libdir"];
    let rust = tool::run_in(project_root, "rustc", &args, QUERY_TIMEOUT)
        .await
        .map_err(|error| format!("rustc: {error:?}"))?;
    if !rust.success {
        return Err(format!("rustc: {}", rust.stderr.trim()));
    }
    with_current(vec![
        build_dir.to_path_buf(),
        build_dir.join("deps"),
        PathBuf::from(rust.stdout.trim()),
    ])
}

/// `folders`, then what [`LIBRARY_PATH`] already holds.
fn with_current(mut folders: Vec<PathBuf>) -> Result<String, String> {
    if let Some(already) = std::env::var_os(LIBRARY_PATH) {
        folders.extend(std::env::split_paths(&already));
    }
    std::env::join_paths(folders)
        .map(|joined| joined.to_string_lossy().into_owned())
        .map_err(|error| format!("{LIBRARY_PATH}: {error}"))
}

/// A game to start here.
struct Game {
    program: PathBuf,
    folder: PathBuf,
    libraries: String,
    request: LaunchRequest,
    copies: Copies,
}

/// The processes of the copies started, for measuring them.
type Copies = Arc<Mutex<Vec<u32>>>;

/// Report what the processes in `copies` use together, until dropped.
async fn measure(copies: Copies, metrics: GameMetrics) {
    let mut system = System::new();
    loop {
        smol::Timer::after(SAMPLE_EVERY).await;
        let pids: Vec<Pid> = copies
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|pid| Pid::from_u32(*pid))
            .collect();
        system.refresh_cpu_usage();
        system.refresh_memory();
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&pids),
            true,
            ProcessRefreshKind::nothing().with_cpu().with_memory(),
        );
        let cores = system.cpus().len().max(1) as f32;
        let running: Vec<_> = pids.iter().filter_map(|pid| system.process(*pid)).collect();
        if running.is_empty() {
            continue;
        }
        metrics.report(GameSample {
            memory: Some(running.iter().map(|process| process.memory()).sum()),
            cpu: Some(
                running
                    .iter()
                    .map(|process| process.cpu_usage())
                    .sum::<f32>()
                    / cores,
            ),
            device_memory_used: Some(system.used_memory()),
            device_memory_total: Some(system.total_memory()),
            device_cpu: Some(system.global_cpu_usage()),
        });
    }
}

impl Game {
    /// Start copy `index`. It is stopped when what is returned is dropped.
    fn start(&self, index: u16) -> Result<Child, String> {
        let request = &self.request;
        let mut command = tool::command(&self.program, &[]);
        command
            .args(&request.args)
            .args(
                request
                    .instance_args
                    .get(usize::from(index))
                    .into_iter()
                    .flatten(),
            )
            .current_dir(&self.folder)
            .env(LIBRARY_PATH, &self.libraries)
            // Its lines go to a log, not a terminal.
            .env("NO_COLOR", "1")
            .env("PULSAR_INSTANCE_INDEX", index.to_string())
            .env(
                "PULSAR_INSTANCE_COUNT",
                request.instances.max(1).to_string(),
            )
            .envs(request.env.iter().map(|(name, value)| (name, value)));
        if index == 0 {
            command.envs(request.first_env.iter().map(|(name, value)| (name, value)));
        }
        let child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("{} could not be started: {error}", self.program.display()))?;
        self.copies
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(child.id());
        Ok(child)
    }

    fn follow(&self, index: u16, child: Child) -> smol::Task<Result<(), GameFailure>> {
        let prefix = match self.request.instances {
            0 | 1 => String::new(),
            _ => format!("[game #{index}] "),
        };
        smol::spawn(follow(child, self.request.output.clone(), prefix))
    }

    /// Start the other copies and watch them all until every one has ended.
    /// Dropping this drops their tasks, which stops them.
    async fn watch(self, first: Child) -> Result<(), GameFailure> {
        let _measuring = self
            .request
            .metrics
            .clone()
            .map(|metrics| smol::spawn(measure(Arc::clone(&self.copies), metrics)));
        let mut copies = vec![self.follow(0, first)];
        if self.request.instances > 1 {
            // The first copy makes what the others then only read.
            let mut waited = Duration::ZERO;
            let ready = &self.request.ready_files;
            while !ready.is_empty()
                && !ready.iter().any(|file| virtual_fs::is_file(file))
                && waited < READY_WAIT
                && !copies[0].is_finished()
            {
                smol::Timer::after(READY_POLL).await;
                waited += READY_POLL;
            }
            if !copies[0].is_finished() {
                for index in 1..self.request.instances {
                    match self.start(index) {
                        Ok(child) => copies.push(self.follow(index, child)),
                        Err(why) => self.request.output.line(crate::LineLevel::Error, &why),
                    }
                }
            }
        }
        let mut failure: Option<GameFailure> = None;
        for copy in copies {
            if let Err(failed) = copy.await {
                match &mut failure {
                    Some(earlier) => {
                        earlier.output.push('\n');
                        earlier.output.push_str(&failed.output);
                    }
                    None => failure = Some(failed),
                }
            }
        }
        failure.map_or(Ok(()), Err)
    }
}
