//! What a project's own code offers to scripts.
//!
//! The packager links the engine and the installed plugins, not the project's
//! `src/` or `scripts/`: a graph calling one of their natives cannot compile
//! here. The game links them, so it is built for this machine and asked
//! (`--export-natives`), the way a run of the game writes the folders of the
//! classes written in code.

use std::io::Read as _;
use std::path::Path;
use std::process::ExitStatus;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use engine_fs::virtual_fs;
use pulsar_script_vm::NativeManifest;

use crate::compile::{self, CompileOutput};
use crate::{build_program, PackageError};

/// [`compile::compile_project`]; when that fails in a project with code of
/// its own, again with what the project's game offers to scripts. A project
/// without such calls never builds anything here. `release` is the Cargo
/// profile the game is built in: the one the caller builds it in anyway.
pub(crate) fn compile_scripts(
    project: &Path,
    settings: &pulsar_content::ProjectSettings,
    optimization: plugin_editor_api::CookOptimization,
    release: bool,
) -> Result<CompileOutput, PackageError> {
    let output = compile::compile_project(project, settings, optimization, None);
    if !output.has_errors() || !pulsar_project::has_code(project) {
        return Ok(output);
    }
    tracing::info!(
        "Scripts did not compile against the engine alone; building the project's game to ask what \
         it offers them"
    );
    // As the game is built afterwards, so that one build serves both.
    let shipping = release && settings.profile == pulsar_content::BuildProfile::Shipping;
    let manifest = of_game(project, release, shipping).map_err(|why| {
        let problems: Vec<String> = output.problems.iter().map(ToString::to_string).collect();
        PackageError::Build(format!(
            "listing what the project's code offers to scripts: {why}\nscript errors:\n  {}",
            problems.join("\n  ")
        ))
    })?;
    Ok(compile::compile_project(
        project,
        settings,
        optimization,
        Some(&manifest),
    ))
}

/// Build the project's game for this machine and have it list its natives.
fn of_game(project: &Path, release: bool, shipping: bool) -> Result<NativeManifest, String> {
    pulsar_project::sync(project)
        .and_then(pulsar_project::SyncReport::ready_to_build)
        .map_err(|e| e.to_string())?;
    let built =
        build_program(project, None, release, false, shipping).map_err(|e| e.to_string())?;
    // Beside Cargo's own output; one file, rewritten each time.
    let path = built.target_dir.join("pulsar").join("natives.json");
    let library_path = smol::block_on(pulsar_platforms::build_library_path(project, &built.dir))?;
    let mut command = Command::new(built.dir.join(&built.exe_name));
    command
        .arg("--export-natives")
        .arg(&path)
        .env(pulsar_platforms::LIBRARY_PATH, library_path)
        .current_dir(project);
    let (status, errors) =
        run_within(command, LISTING_LIMIT).map_err(|e| format!("{}: {e}", built.exe_name))?;
    if !status.success() {
        return Err(format!(
            "{} exited with {status}: {}",
            built.exe_name,
            errors.trim()
        ));
    }
    let bytes = virtual_fs::read_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))
}

/// Listing natives takes seconds. The game is the project's code, so one that
/// never ends must not leave packaging waiting.
const LISTING_LIMIT: Duration = Duration::from_secs(120);

/// Run `command` with no input, and kill it when it takes longer than `limit`.
/// Returns how it ended and what it wrote to its error output.
fn run_within(mut command: Command, limit: Duration) -> Result<(ExitStatus, String), String> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run: {e}"))?;
    let pipe = child.stderr.take();
    // Read while it runs: a full pipe would stop it.
    let (sent, errors) = std::sync::mpsc::channel();
    editor_task_queue::spawn_named(
        editor_task_queue::ThreadSpec::new(
            "pulsar package: errors",
            editor_task_queue::ThreadRole::Io,
        )
        .owner("pulsar_package"),
        move || {
            let mut text = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut text);
            }
            let _ = sent.send(String::from_utf8_lossy(&text).into_owned());
        },
    );
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            // What it started may still hold the pipe; do not wait for that.
            let errors = errors
                .recv_timeout(Duration::from_secs(5))
                .unwrap_or_default();
            return Ok((status, errors));
        }
        if started.elapsed() > limit {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("did not end within {} s", limit.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn shell(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }

    #[test]
    fn a_program_that_does_not_end_is_stopped() {
        let started = Instant::now();
        let failed = run_within(shell("exec sleep 30"), Duration::from_millis(200));
        assert!(failed.unwrap_err().contains("did not end"));
        assert!(started.elapsed() < Duration::from_secs(20));
        let (status, errors) =
            run_within(shell("echo why >&2; exit 3"), Duration::from_secs(20)).unwrap();
        assert_eq!((status.code(), errors.trim()), (Some(3), "why"));
    }
}
