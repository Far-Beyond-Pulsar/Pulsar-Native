//! The builder host a Nebula agent starts: `pulsar_builder_host --plugin-dir
//! <dir>`. It loads the plugin libraries in the folder the way the editor does
//! and offers their builders and the engine's own over
//! [`nebula_proto::host`], on its standard input and output. A GPU job gets a
//! graphics device of its own.
//!
//! `pulsar_builder_host --plugin-dir <dir> --manifest <out>` instead writes,
//! into `<out>`, one manifest for `nebula plugins add` for each plugin that has
//! builders and one for the engine's builders.

mod manifest;
mod serve;

// Linked as the editor links them: the shared libraries.
// Linked only for the registration types they declare.
use asset_preparation as _;
use pulsar_air as _;

use helio_dylib as _;
use profiling as _;
use reflection_dylib as _;
use scenedb_api as _;
use ui_dylib as _;
use wgpui_dylib as _;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use engine_fs::{FsProvider as _, LocalFsProvider};
use plugin_manager::PluginManager;
use sha2::{Digest, Sha256};

/// The lock file of the engine this host was built from: another one means
/// other dependencies, whose types a plugin library of the first cannot share.
const LOCK: &str = include_str!("../../../Cargo.lock");

/// What a plugin's files must be built with to load here. It is the same on
/// every platform for one engine and compiler, and changes when the builder ABI
/// or a dependency does.
pub fn host_version() -> String {
    let version = plugin_editor_api::VersionInfo::current();
    let mut hash = Sha256::new();
    hash.update(version.rustc_version_hash.to_le_bytes());
    hash.update(pulsar_plugins::library::LIBRARY_ABI.to_le_bytes());
    hash.update(pulsar_plugins::library::fingerprint::<pulsar_nebula::Builder>().to_le_bytes());
    hash.update(pulsar_nebula::BUILDER_ABI.to_le_bytes());
    // A checkout with other line endings is the same engine.
    for line in LOCK.lines() {
        hash.update(line);
        hash.update(b"\n");
    }
    let [major, minor, patch] = version.engine_version;
    let hash: String = hash.finalize()[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("pulsar-{major}.{minor}.{patch}-{hash}")
}

/// A plugin library that was loaded, with the plugins it brought.
pub struct Loaded {
    pub file: PathBuf,
    pub plugins: Vec<String>,
}

/// Load every plugin library in `dir`. One that does not load is said and left
/// out: only its builders are missing.
fn load(dir: &Path) -> std::io::Result<Vec<Loaded>> {
    // Without a use of the renderer's fallback pipeline type here, a level
    // bake finds no pipeline on an agent (why the link-time entry alone is not
    // enough is not known yet).
    std::hint::black_box(
        pulsar_plugins::all_registered::<
            engine_backend::subsystems::render::helio_renderer::pipelines::FallbackPipeline,
        >()
        .count(),
    );
    // What each library is attached to.
    engine_state::context::EngineContext::new().set_global();
    pulsar_settings::register_all_settings(engine_state::settings::global_config());
    pulsar_cook_builders::builders();
    // Libraries and job files on this machine: there is no project here.
    let mut files: Vec<PathBuf> = LocalFsProvider::new()
        .list_dir(dir)
        .map_err(std::io::Error::other)?
        .into_iter()
        .map(|entry| dir.join(entry.name))
        .collect();
    files.retain(|file| {
        file.extension()
            .is_some_and(|e| e == std::env::consts::DLL_EXTENSION)
    });
    files.sort();
    Ok(files
        .into_iter()
        .filter_map(|file| match PluginManager::load_builders(&file) {
            Ok(plugins) => Some(Loaded { file, plugins }),
            Err(error) => {
                eprintln!("pulsar_builder_host: {}: {error}", file.display());
                None
            }
        })
        .collect())
}

fn main() -> ExitCode {
    let mut plugin_dir = None;
    let mut manifest = None;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match (arg.to_str(), args.next()) {
            (Some("--plugin-dir"), Some(value)) => plugin_dir = Some(PathBuf::from(value)),
            (Some("--manifest"), Some(value)) => manifest = Some(PathBuf::from(value)),
            _ => {
                plugin_dir = None;
                break;
            }
        }
    }
    let Some(plugin_dir) = plugin_dir else {
        eprintln!("usage: pulsar_builder_host --plugin-dir <dir> [--manifest <out dir>]");
        return ExitCode::FAILURE;
    };
    // Before a plugin can print: standard output is the protocol's alone.
    let replies = serve::claim_stdout();
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .with_ansi(false)
        .with_writer(std::io::stderr)
        .init();
    let result = load(&plugin_dir).and_then(|loaded| match &manifest {
        Some(out) => manifest::write(out, &loaded),
        None => replies.and_then(serve::serve),
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("pulsar_builder_host: {error}");
            ExitCode::FAILURE
        }
    }
}
