//! Running one cargo command with live progress and cancellation.

use std::collections::BTreeMap;
use std::io::{BufRead as _, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use editor_task_queue::TaskContext;
use parking_lot::Mutex;
use pulsar_nebula::proto::{BuildId, JobSpec, LaneKind};
use pulsar_nebula::{Compiles, Fallback, Live, Status};
use pulsar_platforms::{Requirement, TargetPlatform};
use rust_i18n::t;

use super::plan::Invocation;
use super::units::{self, Begun, Packages, Told, Units};

/// Separates compiler errors inside a failure message, so the failure dialog
/// can show each one on its own.
pub const ERROR_SEPARATOR: &str = "--- PULSAR BUILD ERROR ---";

/// Why a step stopped.
#[derive(Debug, PartialEq, Eq)]
pub enum StepError {
    Failed(String),
    /// What the platform's build needs and this machine lacks.
    Missing(TargetPlatform, Vec<Requirement>),
    Cancelled,
}

/// Where a step reports progress: a slice of the overall bar and the status
/// line. `set` takes the step's own 0–100 and maps it into the slice.
#[derive(Clone)]
pub struct Progress {
    pct: Arc<AtomicU32>,
    status: Arc<Mutex<String>>,
    from: u32,
    to: u32,
    task: Option<TaskContext>,
    /// The running cargo command's process id, 0 between commands: the root
    /// of the process tree the build dashboard samples.
    cargo_pid: Arc<AtomicU32>,
    warnings: Warnings,
}

/// What the person should know of a running build, one text for each matter.
/// The build window shows them at once, and the build's end repeats them.
pub type Warnings = Arc<Mutex<BTreeMap<String, String>>>;

impl Progress {
    pub fn new(pct: Arc<AtomicU32>, status: Arc<Mutex<String>>) -> Self {
        Self {
            pct,
            status,
            from: 0,
            to: 100,
            task: None,
            cargo_pid: Arc::default(),
            warnings: Warnings::default(),
        }
    }

    /// Put [`Self::warn`]'s texts into `warnings`.
    pub fn with_warnings(mut self, warnings: Warnings) -> Self {
        self.warnings = warnings;
        self
    }

    /// Say `text` of `matter`, in place of what was said of it before.
    pub fn warn(&self, matter: &str, text: String) {
        self.warnings.lock().insert(matter.to_owned(), text);
    }

    pub fn warnings(&self) -> Vec<String> {
        self.warnings.lock().values().cloned().collect()
    }

    pub fn with_task_context(mut self, task: TaskContext) -> Self {
        self.task = Some(task);
        self
    }

    /// Publish each cargo command's process id into `pid` while it runs.
    pub fn with_cargo_pid(mut self, pid: Arc<AtomicU32>) -> Self {
        self.cargo_pid = pid;
        self
    }

    fn cargo_started(&self, pid: u32) {
        self.cargo_pid.store(pid, Ordering::Release);
    }

    fn cargo_ended(&self) {
        self.cargo_pid.store(0, Ordering::Release);
    }

    /// The same bar, restricted to `from..to` percent.
    pub fn slice(&self, (from, to): (u32, u32)) -> Self {
        Self {
            from,
            to,
            ..self.clone()
        }
    }

    pub fn set(&self, internal: u32) {
        let span = self.to.saturating_sub(self.from);
        let pct = self.from + internal.min(100) * span / 100;
        self.pct.store(pct, Ordering::Relaxed);
        if let Some(task) = &self.task {
            task.report_progress(pct as f32 / 100.0, self.status.lock().clone());
        }
    }

    pub fn status(&self, text: impl Into<String>) {
        let text = text.into();
        *self.status.lock() = text.clone();
        if let Some(task) = &self.task {
            task.report_progress(self.pct.load(Ordering::Relaxed) as f32 / 100.0, text);
        }
    }
}

fn command(invocation: &Invocation, project_root: &Path) -> Command {
    let mut cmd = Command::new("cargo");
    cmd.arg(invocation.subcommand)
        .args(&invocation.args)
        .envs(invocation.envs.iter().map(|(k, v)| (k, v)))
        .current_dir(project_root)
        // GUI launches on macOS can have no valid stdin descriptor. Leaving
        // stdin inherited makes posix_spawn fail with EBADF before Cargo runs.
        .stdin(Stdio::null());

    // The explicit stdio setup above does not eliminate EBADF on some macOS
    // GUI launches. Rust's macOS fast path uses posix_spawn file actions for
    // stdio and the working directory; force its fork/exec fallback for this
    // one command. The hook is intentionally empty so the post-fork child does
    // not touch locks or allocate before exec.
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::process::CommandExt as _;
        // SAFETY: the pre-exec callback is a no-op and performs no operations
        // that could be unsafe in the post-fork child of a multithreaded app.
        unsafe { cmd.pre_exec(|| Ok(())) };
    }

    cmd
}

/// Kill `child`, and everything it started, if `cancel` is raised before
/// `done` is. Returns when either is.
fn watch_for_cancel(child: Arc<Mutex<Child>>, cancel: Arc<AtomicBool>, done: Arc<AtomicBool>) {
    editor_task_queue::spawn_named(
        editor_task_queue::ThreadSpec::new(
            "ui build: watch for cancel",
            editor_task_queue::ThreadRole::Io,
        )
        .owner("ui_build"),
        move || {
            while !done.load(Ordering::Acquire) {
                if cancel.load(Ordering::Acquire) {
                    super::process_tree::kill_tree(&mut child.lock());
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        },
    );
}

/// Wait for `child` to end without keeping its lock, so that Cancel can still
/// kill one that closed the pipe being read and went on running.
fn wait_unlocked(child: &Mutex<Child>) -> std::io::Result<std::process::ExitStatus> {
    loop {
        if let Some(status) = child.lock().try_wait()? {
            return Ok(status);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Pull `Updating …` / `Locking …` out of cargo's stderr for the status line.
fn registry_activity(line: &str) -> Option<String> {
    let line = line.trim_start();
    let what = line
        .strip_prefix("Updating ")
        .or_else(|| line.strip_prefix("Locking "))?
        .replace('`', "");
    Some(
        t!(
            "Build.Progress.Updating",
            what = what.rsplit('/').next().unwrap_or(&what)
        )
        .to_string(),
    )
}

/// The build's log target: cargo's output in the build task's log (and the
/// engine log) is filterable by it.
const LOG_TARGET: &str = "cargo";

/// Write one line of cargo's own output (stderr) to the build's log, at the
/// level cargo gave it.
fn log_cargo_line(line: &str) {
    let line = line.trim_end();
    let head = line.trim_start();
    if head.is_empty() {
        return;
    }
    if head.starts_with("error") {
        tracing::error!(target: LOG_TARGET, "{line}");
    } else if head.starts_with("warning") {
        tracing::warn!(target: LOG_TARGET, "{line}");
    } else {
        tracing::info!(target: LOG_TARGET, "{line}");
    }
}

/// Write one compiler diagnostic, as rustc renders it, to the build's log.
fn log_compiler_message(level: Option<&str>, rendered: &str) {
    let rendered = rendered.trim_end();
    match level {
        Some(level) if level.starts_with("error") => {
            tracing::error!(target: LOG_TARGET, "{rendered}")
        }
        Some("warning") => tracing::warn!(target: LOG_TARGET, "{rendered}"),
        _ => tracing::info!(target: LOG_TARGET, "{rendered}"),
    }
}

/// What `cargo metadata` says of a build of `invocation`, for its platform.
/// `None` when it cannot be read.
fn metadata(invocation: &Invocation, project_root: &Path) -> Option<serde_json::Value> {
    let target = invocation
        .args
        .iter()
        .position(|arg| arg == "--target")
        .and_then(|i| invocation.args.get(i + 1).cloned())
        .or_else(host_triple)?;
    let output = Command::new("cargo")
        .args([
            "metadata",
            "--format-version",
            "1",
            "--filter-platform",
            &target,
        ])
        .envs(invocation.envs.iter().map(|(k, v)| (k, v)))
        .current_dir(project_root)
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    serde_json::from_slice(&output.stdout).ok()
}

fn host_triple() -> Option<String> {
    let output = Command::new("rustc").arg("-vV").output().ok()?;
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .find_map(|line| line.strip_prefix("host: ").map(str::to_owned))
}

/// How many `compiler-artifact` messages a build emits, from its
/// [`metadata`]: one per package reachable through normal and build
/// dependencies (filtered to the build's target platform), one more per
/// build script, and one per binary of a workspace member. Fresh units are
/// reported too, so this is the total whether or not they need rebuilding.
fn count_artifacts(metadata: &serde_json::Value) -> Option<u32> {
    use std::collections::{HashMap, HashSet};
    let members: HashSet<&str> = metadata["workspace_members"]
        .as_array()?
        .iter()
        .filter_map(|id| id.as_str())
        .collect();
    let nodes: HashMap<&str, &serde_json::Value> = metadata["resolve"]["nodes"]
        .as_array()?
        .iter()
        .filter_map(|node| Some((node["id"].as_str()?, node)))
        .collect();
    let packages: HashMap<&str, &serde_json::Value> = metadata["packages"]
        .as_array()?
        .iter()
        .filter_map(|package| Some((package["id"].as_str()?, package)))
        .collect();

    // Packages a build compiles: members and what they reach without dev
    // dependencies (`kind` null is a normal dependency).
    let mut reached: HashSet<&str> = HashSet::new();
    let mut queue: Vec<&str> = members.iter().copied().collect();
    while let Some(id) = queue.pop() {
        if !reached.insert(id) {
            continue;
        }
        let Some(node) = nodes.get(id) else { continue };
        for dep in node["deps"].as_array().into_iter().flatten() {
            let built = dep["dep_kinds"].as_array().is_some_and(|kinds| {
                kinds
                    .iter()
                    .any(|kind| kind["kind"].as_str() != Some("dev"))
            });
            if let (true, Some(dep_id)) = (built, dep["pkg"].as_str()) {
                queue.push(dep_id);
            }
        }
    }

    let mut total = 0u32;
    for id in &reached {
        let targets = packages.get(id).and_then(|p| p["targets"].as_array());
        let count = |kind: &str| -> u32 {
            targets
                .into_iter()
                .flatten()
                .filter(|target| {
                    target["kind"]
                        .as_array()
                        .is_some_and(|k| k.iter().any(|k| k.as_str() == Some(kind)))
                })
                .count() as u32
        };
        let library = count("lib") + count("proc-macro") + count("rlib");
        total += library.min(1) + count("custom-build");
        if members.contains(id) {
            total += count("bin");
        }
    }
    (total > 0).then_some(total)
}

/// Run `cargo check` or `cargo build` as a build of Nebula, so that it is shown
/// and recorded with the project's other builds. Every crate it compiles is a
/// job of that build ([`units`]). What goes to the cluster is the build
/// configuration's choice ([`pulsar_nebula::compiles`]). Gives back the
/// messages that say what was built.
pub fn run_compiling(
    invocation: &Invocation,
    project_root: &Path,
    progress: &Progress,
    cancel: &Arc<AtomicBool>,
) -> Result<Vec<serde_json::Value>, StepError> {
    let mut built = None;
    let live = pulsar_nebula::local().open(BuildId::new());
    live.run(
        JobSpec::new(
            format!("cargo {}", invocation.subcommand),
            "compile.cargo",
            LaneKind::Cpu,
        ),
        |_| {
            let result = compile(invocation, project_root, progress, cancel, &live);
            let status = match &result {
                Ok(_) => Ok(Status::Done),
                Err(StepError::Cancelled) => Err("cancelled".to_owned()),
                Err(StepError::Failed(why)) => Err(why.clone()),
                Err(error) => Err(format!("{error:?}")),
            };
            built = Some(result);
            status
        },
    );
    built.unwrap_or(Err(StepError::Cancelled))
}

/// [`run_compiling`] for cargo commands that someone else starts, such as the
/// plugin builder's: `run` is given the variables those commands need to
/// compile on the cluster (none when compiles stay on this machine). What the
/// cluster's wrapper tells of each compile is shown as a job of one build,
/// when `run` returns.
pub fn follow_compiles<T>(
    title: &str,
    run: impl FnOnce(&[(String, String)]) -> Result<T, String>,
) -> Result<T, String> {
    let env = match pulsar_nebula::compiles() {
        Compiles::OnCluster(env) => env,
        Compiles::Cannot(why) if pulsar_nebula::policy().fallback == Fallback::Fail => {
            return Err(t!("Build.Error.NotOnCluster", reason = why).to_string());
        }
        Compiles::Cannot(why) => {
            tracing::warn!(target: LOG_TARGET, "Compiling on this PC, not on the build cluster: {why}");
            return run(&[]);
        }
        Compiles::Here(_) => return run(&[]),
    };
    let told =
        Told::new().map_err(|error| t!("Build.Error.CouldNotWait", error = error).to_string())?;
    let mut env: Vec<(String, String)> = env
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect();
    env.push((
        "NEBULA_RUSTC_REPORT".to_owned(),
        told.path().to_string_lossy().into_owned(),
    ));
    if let Some(jobs) = pulsar_nebula::compiles_at_once() {
        env.push(("CARGO_BUILD_JOBS".to_owned(), jobs.to_string()));
    }
    let live = pulsar_nebula::local().open(BuildId::new());
    let mut result = None;
    live.run(JobSpec::new(title, "compile.cargo", LaneKind::Cpu), |_| {
        let mut units = Units::new(
            &live,
            Packages::default(),
            Begun::default(),
            Some(told),
            String::new(),
        );
        let made = run(&env);
        units.read();
        if let Some(summary) = units.summary() {
            tracing::info!(target: LOG_TARGET, "{summary}");
        }
        let status = match &made {
            Ok(_) => Ok(Status::Done),
            Err(why) => Err(why.clone()),
        };
        result = Some(made);
        status
    });
    result.unwrap_or_else(|| Err(format!("`{title}` did not run")))
}

/// What sends the compiles of `cmd` to the cluster, when they go there: the
/// file they are told in. Or why they stay here.
fn send_compiles(
    cmd: &mut Command,
    progress: &Progress,
) -> Result<Result<Told, String>, StepError> {
    let env = match pulsar_nebula::compiles() {
        Compiles::OnCluster(env) => env,
        Compiles::Here(why) => return Ok(Err(why.to_owned())),
        Compiles::Cannot(why) => {
            if pulsar_nebula::policy().fallback == Fallback::Fail {
                let error = t!("Build.Error.NotOnCluster", reason = why);
                return Err(StepError::Failed(error.to_string()));
            }
            tracing::warn!(target: LOG_TARGET, "Compiling on this PC, not on the build cluster: {why}");
            progress.warn(
                "compiles",
                t!("Build.Warning.CompilesHere", reason = why).to_string(),
            );
            return Ok(Err(why));
        }
    };
    let told = Told::new().map_err(|error| {
        StepError::Failed(t!("Build.Error.CouldNotWait", error = error).to_string())
    })?;
    cmd.envs(env).env("NEBULA_RUSTC_REPORT", told.path());
    // A variable, so that the configuration's own `--jobs` still counts.
    if let Some(jobs) = pulsar_nebula::compiles_at_once() {
        tracing::info!(target: LOG_TARGET, "Up to {jobs} compiles at once, on the build cluster");
        cmd.env("CARGO_BUILD_JOBS", jobs.to_string());
    }
    Ok(Ok(told))
}

/// Say which compiles the cluster was to do and did not.
fn warn_of_refused(units: &Units<'_>, progress: &Progress) {
    for (code, stayed) in units.here.iter().filter(|(_, stayed)| stayed.refused) {
        let text = t!(
            "Build.Warning.StayedHere",
            count = stayed.count,
            reason = stayed.why
        );
        progress.warn(code, text.to_string());
    }
}

/// Run the command, following its JSON messages for progress and collecting
/// compiler errors.
fn compile(
    invocation: &Invocation,
    project_root: &Path,
    progress: &Progress,
    cancel: &Arc<AtomicBool>,
    live: &Live<'_>,
) -> Result<Vec<serde_json::Value>, StepError> {
    progress.status(t!("Build.Progress.Resolving"));
    let metadata = metadata(invocation, project_root);
    let total = metadata.as_ref().and_then(count_artifacts);
    let packages = metadata.as_ref().map(Packages::read).unwrap_or_default();

    let mut cmd = command(invocation, project_root);
    let (told, why) = match send_compiles(&mut cmd, progress)? {
        Ok(told) => (Some(told), String::new()),
        Err(why) => (None, why),
    };
    let begun = Begun::default();
    let mut units = Units::new(live, packages, begun.clone(), told, why);
    cmd.arg("--message-format=json")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    tracing::info!("[build] {}", invocation.display());

    let mut child = cmd.spawn().map_err(|e| {
        StepError::Failed(
            t!(
                "Build.Error.CouldNotStart",
                subcommand = invocation.subcommand,
                error = e
            )
            .to_string(),
        )
    })?;
    progress.cargo_started(child.id());
    let stdout = BufReader::new(child.stdout.take().expect("piped"));
    let stderr = BufReader::new(child.stderr.take().expect("piped"));
    let child = Arc::new(Mutex::new(child));
    let done = Arc::new(AtomicBool::new(false));
    watch_for_cancel(child.clone(), cancel.clone(), done.clone());

    // stderr carries cargo's own lines (Compiling, Updating, Finished), the
    // registry activity for the status line, and, when there is no JSON,
    // the failure. Its lines go to the build task's log: the reader runs in
    // the task's span.
    let stderr_progress = progress.clone();
    let span = tracing::Span::current();
    let stderr_thread = editor_task_queue::spawn_named(
        editor_task_queue::ThreadSpec::new(
            "ui build: run compiling",
            editor_task_queue::ThreadRole::Io,
        )
        .owner("ui_build"),
        move || {
            let _in_task = span.enter();
            let mut text = String::new();
            for line in stderr.lines().map_while(Result::ok) {
                log_cargo_line(&line);
                units::note_begun(&line, &begun);
                if let Some(activity) = registry_activity(&line) {
                    stderr_progress.status(activity);
                }
                text.push_str(&line);
                text.push('\n');
            }
            text
        },
    );

    // Artifacts fill 10–94 %; the first 10 % is dependency resolution and the
    // last 6 % linking, which produces no messages.
    let mut seen = 0u32;
    // Without a total, keep the estimate a few artifacts ahead of what has
    // been seen (it then crawls towards 94 % rather than knowing the end).
    let mut expected = total.map_or(4.0, |total| total as f32);
    let mut errors: Vec<String> = Vec::new();
    let mut built: Vec<serde_json::Value> = Vec::new();
    for line in stdout.lines().map_while(Result::ok) {
        if !line.contains(r#""reason""#) {
            continue;
        }
        let Ok(message) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        units.message(&message);
        warn_of_refused(&units, progress);
        match message["reason"].as_str() {
            Some("compiler-message") => {
                let m = &message["message"];
                if let Some(rendered) = m["rendered"].as_str() {
                    log_compiler_message(m["level"].as_str(), rendered);
                }
                if m["level"].as_str() == Some("error")
                    && let Some(rendered) = m["rendered"].as_str()
                    && !errors.iter().any(|e| e == rendered)
                {
                    errors.push(rendered.to_owned());
                }
            }
            Some("compiler-artifact") => {
                seen += 1;
                if total.is_none() {
                    expected = expected.max(seen as f32 + 4.0);
                }
                progress.set(10 + ((seen as f32 / expected).min(1.0) * 84.0) as u32);
                if !message["fresh"].as_bool().unwrap_or(false) {
                    let name = message["target"]["name"].as_str().unwrap_or("?");
                    progress.status(match total {
                        Some(total) => t!(
                            "Build.Progress.CompilingOf",
                            name = name,
                            done = seen,
                            total = total.max(seen),
                            cluster = units.on_cluster
                        ),
                        None => t!("Build.Progress.Compiling", name = name),
                    });
                }
                built.push(message);
            }
            Some("build-script-executed") => built.push(message),
            _ => {}
        }
    }

    let stderr_text = stderr_thread.join().unwrap_or_default();
    let status = wait_unlocked(&child);
    done.store(true, Ordering::Release);
    progress.cargo_ended();
    units.read();
    warn_of_refused(&units, progress);
    if let Some(summary) = units.summary() {
        tracing::info!(target: LOG_TARGET, "{summary}");
    }

    if cancel.load(Ordering::Acquire) {
        return Err(StepError::Cancelled);
    }
    match status {
        Ok(status) if status.success() => {
            progress.set(100);
            Ok(built)
        }
        Ok(_) => {
            let detail = if errors.is_empty() {
                stderr_text.trim().to_owned()
            } else {
                errors.join(&format!("\n\n{ERROR_SEPARATOR}\n\n"))
            };
            Err(StepError::Failed(
                t!(
                    "Build.Error.CommandFailed",
                    subcommand = invocation.subcommand,
                    detail = detail
                )
                .to_string(),
            ))
        }
        Err(e) => Err(StepError::Failed(
            t!("Build.Error.CouldNotWait", error = e).to_string(),
        )),
    }
}

/// Run a cargo command with human-readable output (`update`, `clean`),
/// reporting registry activity on the status line.
pub fn run_plain(
    invocation: &Invocation,
    project_root: &Path,
    progress: &Progress,
    cancel: &Arc<AtomicBool>,
) -> Result<(), StepError> {
    let mut cmd = command(invocation, project_root);
    cmd.stdout(Stdio::null()).stderr(Stdio::piped());
    tracing::info!("[build] {}", invocation.display());

    let mut child = cmd.spawn().map_err(|e| {
        StepError::Failed(
            t!(
                "Build.Error.CouldNotStart",
                subcommand = invocation.subcommand,
                error = e
            )
            .to_string(),
        )
    })?;
    progress.cargo_started(child.id());
    let stderr = BufReader::new(child.stderr.take().expect("piped"));
    let child = Arc::new(Mutex::new(child));
    let done = Arc::new(AtomicBool::new(false));
    watch_for_cancel(child.clone(), cancel.clone(), done.clone());

    let mut output = String::new();
    let mut activity = 0u32;
    for line in stderr.lines().map_while(Result::ok) {
        log_cargo_line(&line);
        if let Some(text) = registry_activity(&line) {
            activity += 1;
            progress.set((activity * 3).min(95));
            progress.status(text);
        }
        output.push_str(&line);
        output.push('\n');
    }

    let status = wait_unlocked(&child);
    done.store(true, Ordering::Release);
    progress.cargo_ended();

    if cancel.load(Ordering::Acquire) {
        return Err(StepError::Cancelled);
    }
    match status {
        Ok(status) if status.success() => {
            progress.set(100);
            Ok(())
        }
        Ok(_) => Err(StepError::Failed(
            t!(
                "Build.Error.CommandFailed",
                subcommand = invocation.subcommand,
                detail = output.trim()
            )
            .to_string(),
        )),
        Err(e) => Err(StepError::Failed(
            t!("Build.Error.CouldNotWait", error = e).to_string(),
        )),
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    #[test]
    fn cancel_reaches_a_child_that_is_waited_for() {
        let mut command = std::process::Command::new("sleep");
        command.arg("30");
        let child = super::Arc::new(super::Mutex::new(command.spawn().unwrap()));
        let waiting = child.clone();
        let waiter = std::thread::spawn(move || super::wait_unlocked(&waiting));
        std::thread::sleep(std::time::Duration::from_millis(100));
        let start = std::time::Instant::now();
        child.lock().kill().unwrap();
        assert!(!waiter.join().unwrap().unwrap().success());
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
    }

    use super::*;

    #[test]
    fn progress_maps_into_its_slice() {
        let bar = Progress::new(Arc::default(), Arc::default());
        let slice = bar.slice((20, 60));
        slice.set(0);
        assert_eq!(bar.pct.load(Ordering::Relaxed), 20);
        slice.set(50);
        assert_eq!(bar.pct.load(Ordering::Relaxed), 40);
        slice.set(100);
        assert_eq!(bar.pct.load(Ordering::Relaxed), 60);
        slice.set(500);
        assert_eq!(bar.pct.load(Ordering::Relaxed), 60, "clamped");
    }

    #[test]
    fn artifacts_are_counted_from_the_build_graph() {
        // app (lib + bin + build script) -> serde (lib) -> serde_derive
        // (proc-macro); app's dev-dependency on tester is not built.
        let metadata = serde_json::json!({
            "workspace_members": ["app"],
            "packages": [
                {"id": "app", "targets": [
                    {"kind": ["lib"]}, {"kind": ["bin"]}, {"kind": ["custom-build"]}
                ]},
                {"id": "serde", "targets": [{"kind": ["lib"]}]},
                {"id": "serde_derive", "targets": [{"kind": ["proc-macro"]}]},
                {"id": "tester", "targets": [{"kind": ["lib"]}]}
            ],
            "resolve": {"nodes": [
                {"id": "app", "deps": [
                    {"pkg": "serde", "dep_kinds": [{"kind": null}]},
                    {"pkg": "tester", "dep_kinds": [{"kind": "dev"}]}
                ]},
                {"id": "serde", "deps": [
                    {"pkg": "serde_derive", "dep_kinds": [{"kind": null}]}
                ]},
                {"id": "serde_derive", "deps": []},
                {"id": "tester", "deps": []}
            ]}
        });
        // app: lib + bin + build script; serde; serde_derive.
        assert_eq!(count_artifacts(&metadata), Some(5));
    }

    #[test]
    fn registry_lines_become_short_status_text() {
        assert_eq!(
            registry_activity("    Updating crates.io index").as_deref(),
            Some("Updating crates.io index")
        );
        assert_eq!(
            registry_activity("  Locking `serde` v1.0 -> v1.1").as_deref(),
            Some("Updating serde v1.0 -> v1.1")
        );
        assert!(registry_activity("   Compiling foo").is_none());
    }
}
