//! Packaging a Pulsar project as a standalone game.
//!
//! ```text
//! pulsar package --project <dir> --out <dir> [--profile dev|shipping] [--target <triple>]
//!                [--loose] [--skip-build] [--startup-level <path>]
//! pulsar build-scripts --project <dir>
//! ```
//!
//! [`package`] runs, in order:
//!
//! 1. **Scripts** ([`compile`]): every linked scripting language compiles
//!    the project headlessly, then every class module is loaded into a
//!    runtime with the engine's natives, event hub and the project's
//!    capability allowlist. Any error stops packaging.
//! 2. **Cook** ([`cook`]): classes (GUID index, `class.json`, cooked
//!    `prefab.json`, the module in the binary encoding), levels (class
//!    GUIDs resolved, editor-only data dropped, asset paths
//!    content-relative), `Pulsar/scripting.json`, a cooked
//!    `Pulsar/project.json` (profile, startup level), the project's trait
//!    index (`.pulsar/trait_index.json`), the input assets the levels and
//!    classes name, and every referenced asset, with
//!    `Pulsar/asset_registry.json`.
//!    No shipped file may name an absolute path or `CARGO_MANIFEST_DIR`.
//! 3. **Write** the pak set in `<out>/Content/` (`pulsar_content::pak`:
//!    compressed, encrypted with the project's content key, in containers
//!    of bounded size; only changed entries are written again), or loose
//!    files with `--loose`.
//! 4. **Build** the game binary (`cargo build --release` of the project)
//!    and copy it to `<out>/` (skipped with `--skip-build`).
//!
//! The packaged game finds `Content/` next to its executable
//! (`pulsar_content::ContentRoot::discover`).

#![cfg_attr(test, expect(clippy::disallowed_methods))]

mod always;
mod asset_ids;
mod client_only;
#[cfg(all(test, feature = "cluster"))]
mod cluster_tests;
pub mod compile;
mod content;
pub mod cook;
pub mod graph;
mod pack_job;
mod project_natives;
mod saved_settings;
mod secrets;
mod shipped;
mod translations;
mod units;

// Links every installed plugin's registrations (record migrations among them) into the
// `pulsar` CLI, which loads no plugin libraries. The editor loads them instead.
#[cfg(feature = "link-plugins")]
use installed_plugins as _;

use content::cook_content;
pub use content::machine_path_in;
use shipped::{AssetHashes, Content};

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use engine_fs::virtual_fs;
use engine_state::build_config::TargetPlatform;
use pulsar_content::{
    BuildProfile, ContentKey, PackSettings, ProjectSettings, CONTENT_DIR_NAME,
    PROJECT_SETTINGS_FILE, TOC_FILE_NAME,
};
pub use pulsar_content::{PackEvent, PackReport};
use serde::Serialize;

/// What to package, and how.
#[derive(Clone, Debug)]
pub struct PackageOptions {
    /// The project directory.
    pub project: PathBuf,
    /// Output directory: gets the game executable and `Content/`.
    pub out: PathBuf,
    pub profile: BuildProfile,
    /// Plugin cooking tradeoff. Fast favors iteration; optimized asks each
    /// registered file handler and script language for production output.
    pub optimization: plugin_editor_api::CookOptimization,
    /// Rust target triple for the game binary (default: the host).
    pub target: Option<String>,
    /// Write `Content/` as loose files instead of a pak set.
    pub loose: bool,
    /// Do not build the game binary (content only).
    pub skip_build: bool,
    /// Make the game's dedicated server instead of the game: its program, and
    /// the content without what only a client shows or plays.
    pub server: bool,
    /// The startup level (project-relative), overriding the project's.
    pub startup_level: Option<String>,
    /// The engine's built-in assets directory (primitives referenced by
    /// levels); default: this engine checkout's `assets/`.
    pub engine_assets: Option<PathBuf>,
}

impl PackageOptions {
    pub fn new(project: impl Into<PathBuf>, out: impl Into<PathBuf>) -> Self {
        Self {
            project: project.into(),
            out: out.into(),
            profile: BuildProfile::Dev,
            optimization: plugin_editor_api::CookOptimization::Fast,
            target: None,
            loose: false,
            skip_build: false,
            server: false,
            startup_level: None,
            engine_assets: None,
        }
    }
}

/// Why packaging failed.
#[derive(Debug, thiserror::Error)]
pub enum PackageError {
    #[error("{0}")]
    Project(String),
    #[error("script errors:\n{}", .0.iter().map(|p| format!("  {p}")).collect::<Vec<_>>().join("\n"))]
    Scripts(Vec<compile::ScriptProblem>),
    #[error("cooking failed: {0}")]
    Cook(String),
    #[error("shipped content names machine paths:\n{}", .0.iter().map(|p| format!("  {p}")).collect::<Vec<_>>().join("\n"))]
    AbsolutePaths(Vec<String>),
    #[error(
        "the game would give its players secrets; take these out of the project:\n{}",
        .0.iter().map(|p| format!("  {p}")).collect::<Vec<_>>().join("\n")
    )]
    Secrets(Vec<String>),
    #[error("writing content failed: {0}")]
    Write(String),
    /// A file was edited between the cook and the write.
    #[error("`{0}` changed while the project was packed; build again")]
    Changed(String),
    #[error("building the game failed: {0}")]
    Build(String),
    #[error("cancelled")]
    Cancelled,
}

/// What [`package`] produced.
#[derive(Debug, Default, Serialize)]
pub struct PackageReport {
    pub out: PathBuf,
    pub profile: String,
    pub optimization: plugin_editor_api::CookOptimization,
    /// The pak, or `None` for loose content.
    pub pak: Option<PathBuf>,
    /// The game executable, unless the build was skipped.
    pub executable: Option<PathBuf>,
    pub startup_level: Option<String>,
    /// Classes shipped, as `(name, GUID, has a script)`.
    pub classes: Vec<(String, String, bool)>,
    pub levels: Vec<String>,
    pub assets: usize,
    /// Every shipped file, content-relative, with its size.
    pub files: BTreeMap<String, u64>,
    pub warnings: Vec<String>,
}

/// The engine's own `assets/` directory, where built-in assets (mesh
/// primitives, the default level's meshes) live: the engine SDK's, which an
/// install ships, else the checkout this was built from. A packaging-time
/// lookup only: shipped content never names it.
// std::fs allowed: looks up the engine's own install or checkout on the real machine, not a project
#[expect(clippy::disallowed_methods)]
pub fn default_engine_assets() -> Option<PathBuf> {
    let sdk = pulsar_project::EngineSdk::locate()
        .ok()
        .map(|sdk| sdk.root().join("assets"));
    let built_from = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../assets");
    let dir = sdk
        .into_iter()
        .chain([built_from])
        .find(|dir| dir.is_dir())?;
    Some(dir.canonicalize().unwrap_or(dir))
}

/// Compile a project's scripts and verify them (`pulsar build-scripts`).
pub fn build_scripts(
    project: &Path,
    profile: BuildProfile,
) -> Result<compile::CompileOutput, PackageError> {
    activate_plugins(project)?;
    let settings = project_settings(project, profile)?;
    let output = project_natives::compile_scripts(
        project,
        &settings,
        plugin_editor_api::CookOptimization::Fast,
        false,
    )?;
    if output.has_errors() {
        return Err(PackageError::Scripts(output.problems));
    }
    Ok(output)
}

/// [`build_scripts`] against a list of what the project's game offers that
/// the caller already has, building nothing.
pub fn build_scripts_with_natives(
    project: &Path,
    profile: BuildProfile,
    natives: &pulsar_script_vm::NativeManifest,
) -> Result<compile::CompileOutput, PackageError> {
    activate_plugins(project)?;
    let settings = project_settings(project, profile)?;
    let output = compile::compile_project(
        project,
        &settings,
        plugin_editor_api::CookOptimization::Fast,
        Some(natives),
    );
    if output.has_errors() {
        return Err(PackageError::Scripts(output.problems));
    }
    Ok(output)
}

/// Make the project's plugins the ones in use. A list that cannot be read stops
/// the build: a game without some of its plugins is not the project's.
pub(crate) fn activate_plugins(project: &Path) -> Result<(), PackageError> {
    let list = engine_state::project_plugins(project)
        .map_err(|error| PackageError::Project(error.to_string()))?;
    pulsar_plugins::activate_project(project, Ok(list));
    Ok(())
}

fn project_settings(
    project: &Path,
    profile: BuildProfile,
) -> Result<ProjectSettings, PackageError> {
    let path = project.join(PROJECT_SETTINGS_FILE);
    let mut settings = match virtual_fs::read_file(&path) {
        Ok(bytes) => {
            ProjectSettings::from_json(&bytes).map_err(|e| PackageError::Project(e.to_string()))?
        }
        Err(_) => ProjectSettings::default(),
    };
    settings.profile = profile;
    Ok(settings)
}

/// `path` without a Windows drive path's verbatim prefix; anything else as is.
pub(crate) fn without_verbatim_prefix(path: &Path) -> std::path::PathBuf {
    match path.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
        Some(rest) if !rest.starts_with("UNC\\") => rest.into(),
        _ => path.to_path_buf(),
    }
}

/// `path` relative to `base`, when it is inside it. On Windows a canonical
/// disk path is verbatim (`\\?\C:\..`) and a path in a plugin folder, which
/// is its own canonical form, is not: the two name the same folders.
pub(crate) fn inside(path: &Path, base: &Path) -> Option<std::path::PathBuf> {
    without_verbatim_prefix(path)
        .strip_prefix(without_verbatim_prefix(base))
        .ok()
        .map(Path::to_path_buf)
}

/// Package a project. See the crate doc.
pub fn package(options: &PackageOptions) -> Result<PackageReport, PackageError> {
    let project = virtual_fs::canonicalize(&options.project).map_err(|e| {
        PackageError::Project(format!("project {}: {e}", options.project.display()))
    })?;
    // In the form `cook::canonical` gives, which every path is compared with.
    let project = without_verbatim_prefix(&project);
    let mut report = PackageReport {
        profile: options.profile.as_str().into(),
        optimization: options.optimization,
        ..Default::default()
    };
    // A game shipped without the project's own plugins would be missing what
    // its levels use, so it is not built without them.
    let waiting = pulsar_project::local_plugins::awaiting_consent(
        &project,
        &pulsar_project::local_plugins::TrustStore::user(),
    );
    if waiting > 0 && !options.skip_build {
        return Err(PackageError::Project(format!(
            "this project has {waiting} plugin(s) of its own in extensions/ that have not been \
             allowed on this machine. They are native code: allow them in the editor's \
             Extensions window, or pass --allow-project-plugins"
        )));
    }
    // Nor without the plugins its packages bring.
    let waiting = pulsar_project::package_plugins::awaiting(
        &project,
        &pulsar_project::local_plugins::TrustStore::user(),
    );
    if !waiting.is_empty() && !options.skip_build {
        return Err(PackageError::Project(format!(
            "the packages {} have native code that has not been allowed on this machine, or not \
             on this engine. Look at it with `pulsar allow <id>` and allow it with --yes \
             (--try-anyway for another engine), or pass --allow-packages, which allows only \
             the files and crates that Pulsar.lock names",
            waiting.join(", ")
        )));
    }
    // `build_game` below builds in release, so a build made to list the
    // project's natives is reused.
    let units = units::open();
    let content = cook_content(&project, options, &mut report, true, &units, &|| false)?;

    // 3. Write.
    let content_dir = options.out.join(CONTENT_DIR_NAME);
    if options.loose {
        reset_output_dir(&content_dir)
            .map_err(|e| PackageError::Write(format!("{}: {e}", content_dir.display())))?;
        for (rel, file) in &content {
            let bytes = file
                .load()
                .map_err(|e| PackageError::Write(e.to_string()))?;
            if !file.is(&bytes) {
                AssetHashes::forget(&project);
                return Err(PackageError::Changed(rel.clone()));
            }
            write_loose(&content_dir, rel, &bytes)?;
        }
    } else {
        write_pack(
            &project,
            &content_dir,
            &content,
            options.profile,
            &units,
            &mut |_| {},
            &|| false,
        )?;
        report.pak = Some(content_dir.join(TOC_FILE_NAME));
    }
    report.files = content
        .iter()
        .map(|(rel, file)| (rel.clone(), file.len))
        .collect();
    report.out = options.out.clone();

    // 4. Build.
    if options.skip_build {
        tracing::warn!("--skip-build: the game executable was not built");
    } else {
        // Cargo cannot read a verbatim (`\\?\`) path in a manifest, which
        // is what canonicalizing gives on Windows.
        let build_root = without_verbatim_prefix(&project);
        let synced = pulsar_project::sync(&build_root)
            .and_then(pulsar_project::SyncReport::ready_to_build)
            .map_err(|e| PackageError::Build(e.to_string()))?;
        if !synced.packages_not_allowed.is_empty() {
            return Err(PackageError::Project(synced.problems.join("\n")));
        }
        report.warnings.extend(synced.problems);
        let shipping = options.profile == BuildProfile::Shipping;
        report.executable = Some(build_game(
            &build_root,
            &options.out,
            options.target.as_deref(),
            options.server,
            shipping,
        )?);
        if shipping {
            for problem in pulsar_platforms::maker_paths_in(&options.out, &build_root) {
                tracing::warn!("{problem}");
                report.warnings.push(problem);
            }
        }
    }
    // The content was checked as it was cooked. What a library the game links
    // holds is not the project's to take out, so this only warns.
    if !options.skip_build {
        for problem in secrets::secrets_in(&options.out) {
            tracing::warn!("{problem}");
            report.warnings.push(problem);
        }
    }
    Ok(report)
}

/// Write `content` as the pak set in `content_dir`, logging what is done.
fn write_pack(
    project: &Path,
    content_dir: &Path,
    content: &Content,
    profile: BuildProfile,
    units: &pulsar_nebula::Live<'_>,
    on_event: &mut dyn FnMut(&PackEvent),
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<PackReport, PackageError> {
    let key =
        ContentKey::load_or_create(project).map_err(|e| PackageError::Write(e.to_string()))?;
    let settings = pack_settings(profile);
    let mut on_event = |event: PackEvent| {
        log_pack_event(&event);
        on_event(&event);
    };
    let written = if pulsar_nebula::cluster_available() {
        pack_job::on_cluster(
            content_dir,
            content,
            key,
            profile == BuildProfile::Shipping,
            cancelled,
        )
    } else {
        pack_job::here(
            units,
            content_dir,
            content,
            key,
            settings,
            &mut on_event,
            cancelled,
        )
    };
    let pack = written.map_err(|error| match error {
        pack_job::Failed::Changed(rel) => {
            // The record may be what is wrong: the next cook reads every file.
            AssetHashes::forget(project);
            PackageError::Changed(rel)
        }
        pack_job::Failed::Cancelled => PackageError::Cancelled,
        pack_job::Failed::Write(why) => PackageError::Write(why),
    })?;
    log_pack_report(&pack);
    Ok(pack)
}

/// What [`pack_content`] did.
#[derive(Debug, Default)]
pub struct PackContentReport {
    pub pack: PackReport,
    pub warnings: Vec<String>,
    pub classes: usize,
    pub levels: usize,
    pub assets: usize,
}

/// Cook the project and pack it as the pak set in `content_dir`, reusing
/// what the set there already holds (only changed entries are written; see
/// `pulsar_content::pak`). The editor's build runs this before Cargo, into
/// the `Content/` folder next to where the game binary is built. Progress
/// and results are logged under the `pack` target; `cancelled` is polled
/// while assets are prepared and cooked, and while packing. `target` is the
/// triple the game is built for (`None`: this machine's).
pub fn pack_content(
    project: &Path,
    content_dir: &Path,
    profile: BuildProfile,
    target: Option<&str>,
    on_event: &mut dyn FnMut(&PackEvent),
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<PackContentReport, PackageError> {
    let project = virtual_fs::canonicalize(project)
        .map_err(|e| PackageError::Project(format!("project {}: {e}", project.display())))?;
    let project = without_verbatim_prefix(&project);
    let mut options = PackageOptions::new(&project, content_dir.parent().unwrap_or(content_dir));
    options.profile = profile;
    options.target = target.map(str::to_owned);
    let mut report = PackageReport::default();
    tracing::info!(target: "pack", "Cooking {}", project.display());
    let release = profile == BuildProfile::Shipping;
    let units = units::open();
    let content = cook_content(&project, &options, &mut report, release, &units, cancelled)?;
    for warning in &report.warnings {
        tracing::warn!(target: "pack", "{warning}");
    }
    tracing::info!(
        target: "pack",
        "Cooked {} classes, {} levels, {} assets ({} files)",
        report.classes.len(),
        report.levels.len(),
        report.assets,
        content.len()
    );
    let pack = write_pack(
        &project,
        content_dir,
        &content,
        profile,
        &units,
        on_event,
        cancelled,
    )?;
    Ok(PackContentReport {
        pack,
        warnings: report.warnings,
        classes: report.classes.len(),
        levels: report.levels.len(),
        assets: report.assets,
    })
}

// The editor build's pack step (`pulsar_content::packer`): this crate is the
// host that can cook, so it is the packer of any binary that links it.
pulsar_plugins::inventory::submit! {
    pulsar_content::ContentPacker {
        origin: pulsar_plugins::engine_origin!(),
        pack: pack_for_build,
    }
}

fn pack_for_build(job: &pulsar_content::PackJob<'_>) -> Result<String, String> {
    let profile = if job.shipping {
        BuildProfile::Shipping
    } else {
        BuildProfile::Dev
    };
    (job.progress)(0.0, "Cooking content".into());
    // Where the textures the editor cooked are, if no scene was opened yet.
    engine_backend::scene::install_derived_cache();
    let report = pack_content(
        job.project_root,
        job.content_dir,
        profile,
        job.target,
        &mut |event| match event {
            PackEvent::Planned {
                changed, reused, ..
            } => (job.progress)(
                0.3,
                format!("Packing {changed} changed entries ({reused} unchanged)"),
            ),
            PackEvent::Packed { done, total } => (job.progress)(
                0.3 + 0.7 * (*done as f32 / (*total).max(1) as f32),
                format!("Packed {:.1} of {:.1} MiB", mib(*done), mib(*total)),
            ),
            PackEvent::ContainerWritten { .. } | PackEvent::Removed { .. } => {}
        },
        job.cancelled,
    )
    .map_err(|e| e.to_string())?;
    (job.progress)(1.0, String::new());
    Ok(format!(
        "{} entries in {} containers, {:.1} MiB ({} written, {} reused)",
        report.pack.entries,
        report.pack.containers.len(),
        mib(report.pack.total_stored),
        report.pack.written,
        report.pack.reused
    ))
}

fn pack_settings(profile: BuildProfile) -> PackSettings {
    match profile {
        BuildProfile::Dev => PackSettings::DEV,
        BuildProfile::Shipping => PackSettings::SHIPPING,
    }
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

fn log_pack_event(event: &PackEvent) {
    match event {
        PackEvent::Planned {
            entries,
            reused,
            changed,
            changed_bytes,
            rewrite,
        } => match rewrite {
            Some(why) => tracing::info!(
                target: "pack",
                "Packing all {entries} entries ({:.1} MiB): {why}",
                mib(*changed_bytes)
            ),
            None => tracing::info!(
                target: "pack",
                "Packing {changed} changed entries ({:.1} MiB); {reused} unchanged stay in place",
                mib(*changed_bytes)
            ),
        },
        PackEvent::Packed { done, total } => {
            tracing::info!(target: "pack", "Packed {:.1} of {:.1} MiB", mib(*done), mib(*total))
        }
        PackEvent::ContainerWritten { file, bytes } => {
            tracing::info!(target: "pack", "Wrote {file} ({:.1} MiB)", mib(*bytes))
        }
        PackEvent::Removed { file } => tracing::info!(target: "pack", "Removed {file}"),
    }
}

fn log_pack_report(pack: &PackReport) {
    tracing::info!(
        target: "pack",
        "Pak set: {} entries in {} containers, {:.1} MiB ({} written, {} reused{})",
        pack.entries,
        pack.containers.len(),
        mib(pack.total_stored),
        pack.written,
        pack.reused,
        if pack.rewritten { ", rewritten whole" } else { "" }
    );
}

/// Put a pak set made elsewhere in place of what `content_dir` holds, the
/// table of contents last.
// std::fs allowed: see the module's entry in architecture/std-fs-allowed.txt
#[expect(clippy::disallowed_methods)]
fn write_pak_files(content_dir: &Path, files: &[(String, Vec<u8>)]) -> std::io::Result<()> {
    // The names come from another machine: each must stay in the folder.
    let plain = |name: &str| {
        let mut parts = Path::new(name).components();
        matches!(parts.next(), Some(std::path::Component::Normal(part)) if part == name)
            && parts.next().is_none()
    };
    if !files.iter().all(|(name, _)| plain(name)) {
        return Err(std::io::Error::other("the pak set names a file outside it"));
    }
    reset_output_dir(content_dir)?;
    let mut files: Vec<_> = files.iter().collect();
    files.sort_by_key(|(name, _)| name == pulsar_content::TOC_FILE_NAME);
    for (name, bytes) in files {
        std::fs::write(content_dir.join(name), bytes)?;
    }
    Ok(())
}

// std::fs allowed: the packaged game's output folder is the user's chosen real machine path,
// not a project file (and not under the project's provider)
#[expect(clippy::disallowed_methods)]
fn reset_output_dir(content_dir: &Path) -> std::io::Result<()> {
    if content_dir.exists() {
        std::fs::remove_dir_all(content_dir)?;
    }
    std::fs::create_dir_all(content_dir)
}

// std::fs allowed: writes into the packaged game's output folder, a real machine path
#[expect(clippy::disallowed_methods)]
fn write_loose(content_dir: &Path, rel: &str, bytes: &[u8]) -> Result<(), PackageError> {
    let path = content_dir.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| PackageError::Write(format!("{}: {e}", parent.display())))?;
    }
    std::fs::write(&path, bytes)
        .map_err(|e| PackageError::Write(format!("{}: {e}", path.display())))
}

/// The project's game program, built by Cargo where Cargo puts it.
struct BuiltProgram {
    platform: TargetPlatform,
    preparation: pulsar_platforms::Preparation,
    bin: String,
    exe_name: String,
    /// The folder of this target and profile.
    dir: PathBuf,
    target_dir: PathBuf,
}

/// The platform of a target triple; this machine's without one.
fn platform_of(target: Option<&str>) -> Option<TargetPlatform> {
    match target {
        Some(triple) => TargetPlatform::ALL
            .iter()
            .copied()
            .find(|platform| platform.triple() == Some(triple)),
        None => TargetPlatform::host(),
    }
}

/// What makes a release build of the game a Shipping one: the same as the
/// editor's Build & Run gives it.
fn shipping_env(target: Option<&str>) -> impl Iterator<Item = (String, String)> {
    let msvc = target.map_or(cfg!(target_env = "msvc"), |t| t.ends_with("-msvc"));
    engine_state::build_config::BuildProfile::Shipping
        .cargo_env_for(msvc)
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
}

/// `cargo build` of the project's game binary.
fn build_program(
    project: &Path,
    target: Option<&str>,
    release: bool,
    server: bool,
    shipping: bool,
) -> Result<BuiltProgram, PackageError> {
    // The project holds no program: the platform producing it gives the game
    // its entry point.
    let platform = platform_of(target)
        .ok_or_else(|| PackageError::Build("no platform builds this target".into()))?;
    let prepare = pulsar_platforms::support_for(platform)
        .and_then(|support| match server {
            // The same program on every platform that runs a program.
            true => Some(pulsar_platforms::entry::prepare_server as _),
            false => support.prepare,
        })
        .ok_or_else(|| {
            PackageError::Build(format!(
                "no enabled platform plugin gives a game its entry point for {}",
                platform.label()
            ))
        })?;
    let context = pulsar_platforms::TargetContext {
        platform,
        project_root: project,
    };
    let preparation = prepare(&context).map_err(PackageError::Build)?;
    // A platform's package is resolved on its own: check that too.
    pulsar_project::package_plugins::check_build(
        project,
        &preparation.manifest,
        &pulsar_project::local_plugins::TrustStore::user(),
    )
    .map_err(PackageError::Build)?;
    // What the platform has every Cargo command of it told (Linux: where the
    // program looks for its libraries).
    let mut settings = pulsar_platforms::build_settings(&context).map_err(PackageError::Build)?;
    // A Shipping game is what players get: its program names no folder of this
    // machine.
    let mut paths_args = Vec::new();
    if shipping {
        paths_args = pulsar_platforms::keep_paths_out(platform, project, &mut settings.env);
        settings.env.extend(shipping_env(target));
    }
    let manifest = virtual_fs::read_to_string(&preparation.manifest)
        .map_err(|e| PackageError::Build(format!("{}: {e}", preparation.manifest.display())))?;
    let doc: toml::Table = manifest
        .parse()
        .map_err(|e| PackageError::Build(format!("{}: {e}", preparation.manifest.display())))?;
    let bin = doc
        .get("bin")
        .and_then(|bins| bins.get(0)?.get("name")?.as_str().map(str::to_owned))
        .ok_or_else(|| {
            PackageError::Build(format!("{} is not built as a program", platform.label()))
        })?;

    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut command = Command::new(cargo);
    command
        .arg("build")
        // With a cluster configured, the game compiles on it.
        .envs(pulsar_nebula::cargo_env())
        .args(release.then_some("--release"))
        .args(preparation.cargo_args())
        .args(paths_args)
        .envs(settings.env)
        .current_dir(project);
    if let Some(target) = target {
        command.arg("--target").arg(target);
    }
    // GUI launches on macOS may have no valid stdin/stdout/stderr file
    // descriptors. Do not let Cargo inherit those descriptors: posix_spawn
    // can fail with EBADF before Cargo starts. Capture output so the CLI and
    // editor can still report Cargo's diagnostics through the package result.
    command.stdin(Stdio::null());
    tracing::info!(bin = %bin, release, "Building the game binary (cargo build)");
    let output = command
        .output()
        .map_err(|e| PackageError::Build(format!("cannot run cargo: {e}")))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    if !stdout.trim().is_empty() {
        tracing::info!(cargo_stdout = %stdout, "cargo build output");
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stderr.trim().is_empty() {
        tracing::warn!(cargo_stderr = %stderr, "cargo build diagnostics");
    }
    if !output.status.success() {
        return Err(PackageError::Build(format!(
            "cargo build exited with {}{}",
            output.status,
            if stderr.trim().is_empty() {
                String::new()
            } else {
                format!(":\n{stderr}")
            }
        )));
    }

    let target_dir = preparation.target_dir.clone();
    let mut dir = target_dir.clone();
    if let Some(target) = target {
        dir.push(target);
    }
    dir.push(if release { "release" } else { "debug" });
    let exe_name = if target.map_or(cfg!(windows), |t| t.contains("windows")) {
        format!("{bin}.exe")
    } else {
        bin.clone()
    };
    Ok(BuiltProgram {
        platform,
        preparation,
        bin,
        exe_name,
        dir,
        target_dir,
    })
}

/// What no build makes and `project`'s game has beside its program: the files
/// of its plugins' vendors, and those its plugins find on this machine.
fn beside_game(project: &Path, platform: TargetPlatform) -> Vec<(PathBuf, String)> {
    let mut beside = pulsar_project::external::beside_game(
        project,
        &pulsar_project::local_plugins::TrustStore::user(),
        platform.family().os(),
    );
    // Where those are is in the project's settings.
    pulsar_settings::register_all_settings(engine_state::settings::global_config());
    if let Some(settings) = engine_state::settings::ProjectSettings::new(project) {
        settings.load_all();
    }
    beside.extend(pulsar_platforms::shipped_files(project, platform));
    beside
}

/// `cargo build --release` of the project's game binary, copied to `out`.
fn build_game(
    project: &Path,
    out: &Path,
    target: Option<&str>,
    server: bool,
    shipping: bool,
) -> Result<PathBuf, PackageError> {
    let BuiltProgram {
        platform,
        preparation,
        bin,
        exe_name,
        dir: built,
        target_dir: _,
    } = build_program(project, target, true, server, shipping)?;
    // What the program loads travels with it, and what the project's plugins
    // ship. Only this machine's naming is known here: other targets are packaged
    // by their platform in the editor.
    if platform == TargetPlatform::host().unwrap_or(platform) {
        let request = pulsar_platforms::PackageRequest {
            platform,
            project_root: project.to_path_buf(),
            profile: engine_state::build_config::BuildProfile::Release,
            cargo_args: Vec::new(),
            manifest: Some(preparation.manifest),
            build_dir: built,
            game: pulsar_platforms::GamePackage {
                binaries: vec![bin],
                // A dedicated server has no plugin's client side.
                beside: match server {
                    true => Vec::new(),
                    false => beside_game(project, platform),
                },
                ..Default::default()
            },
            content_dir: None,
            output_dir: out.to_path_buf(),
        };
        let found = smol::block_on(pulsar_platforms::folder::program(
            &request,
            pulsar_platforms::folder::Naming::HOST,
        ))
        .map_err(PackageError::Build)?;
        pulsar_platforms::folder::assemble(&request, &found, &exe_name, out, out)
            .map_err(PackageError::Build)
    } else {
        tracing::warn!(
            "The libraries of a {} build were not copied",
            platform.label()
        );
        let (source, dest) = (built.join(&exe_name), out.join(&exe_name));
        copy_executable(&source, &dest)
            .map_err(|e| PackageError::Build(format!("copy {}: {e}", source.display())))?;
        Ok(dest)
    }
}

// std::fs allowed: copies the built game executable from cargo's target dir into the output
// folder, both real machine paths, not project files
#[expect(clippy::disallowed_methods)]
fn copy_executable(built: &Path, dest: &Path) -> std::io::Result<u64> {
    std::fs::copy(built, dest)
}

#[cfg(test)]
mod inside_tests {
    use std::path::{Path, PathBuf};

    #[test]
    fn a_verbatim_prefix_does_not_put_a_file_outside() {
        let file = Path::new(r"C:\p/plugins/ui/a.widget");
        let base = Path::new(r"\\?\C:\p");
        assert_eq!(
            super::inside(file, base),
            Some(PathBuf::from("plugins/ui/a.widget"))
        );
        assert_eq!(
            super::inside(Path::new("/p/a"), Path::new("/p")),
            Some("a".into())
        );
        assert_eq!(super::inside(Path::new("/q/a"), Path::new("/p")), None);
    }
}

#[cfg(test)]
mod shipping_tests {
    use super::shipping_env;

    #[test]
    fn a_shipping_build_is_optimized_as_the_editors_is() {
        let env = |target| shipping_env(Some(target)).collect::<std::collections::BTreeMap<_, _>>();
        let linux = env("x86_64-unknown-linux-gnu");
        assert_eq!(linux["CARGO_PROFILE_RELEASE_LTO"], "fat");
        assert_eq!(linux["CARGO_PROFILE_RELEASE_CODEGEN_UNITS"], "1");
        assert_eq!(linux["CARGO_PROFILE_RELEASE_STRIP"], "symbols");
        // With MSVC the symbols are a file of their own, and crash reports need
        // it. A game built with link-time optimisation does not link there.
        let windows = env("x86_64-pc-windows-msvc");
        assert_eq!(windows["CARGO_PROFILE_RELEASE_CODEGEN_UNITS"], "1");
        assert!(!windows.contains_key("CARGO_PROFILE_RELEASE_LTO"));
        assert!(!windows.contains_key("CARGO_PROFILE_RELEASE_STRIP"));
    }
}
