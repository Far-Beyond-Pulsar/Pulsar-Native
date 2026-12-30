//! What a project's own code offers to scripts.
//!
//! The packager links the engine and the installed plugins, not the project's
//! `src/` or `scripts/`: a graph calling one of their natives cannot compile
//! here. The game links them, so it is built for this machine and asked
//! (`--export-natives`), the way a run of the game writes the folders of the
//! classes written in code.

use std::path::Path;
use std::process::{Command, Stdio};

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
    pulsar_project::sync(project).map_err(|e| e.to_string())?;
    let built =
        build_program(project, None, release, false, shipping).map_err(|e| e.to_string())?;
    // Beside Cargo's own output; one file, rewritten each time.
    let path = built.target_dir.join("pulsar").join("natives.json");
    let library_path = smol::block_on(pulsar_platforms::build_library_path(project, &built.dir))?;
    let output = Command::new(built.dir.join(&built.exe_name))
        .arg("--export-natives")
        .arg(&path)
        .env(pulsar_platforms::LIBRARY_PATH, library_path)
        .current_dir(project)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run {}: {e}", built.exe_name))?;
    if !output.status.success() {
        return Err(format!(
            "{} exited with {}: {}",
            built.exe_name,
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let bytes = virtual_fs::read_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))
}
