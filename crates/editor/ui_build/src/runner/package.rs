//! Packaging a finished build into what a device installs.
//!
//! What that is belongs to the target's platform plugin
//! (`PlatformSupport::package`): this gathers what the build left and hands it
//! over. A target whose platform has no `package` is left as Cargo built it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use engine_state::build_config::{BuildProfile, TargetPlatform};
use pulsar_platforms::{PackageRequest, Packaging, support_for};
use rust_i18n::t;

use super::cargo::{Progress, StepError};
use super::hot_reload::Followed;
use super::output::{CargoLayout, output_dir, resolve_layout};
use crate::text::platform_label;

/// The folder, in a platform's build output, artifacts are made in.
const PACKAGE_DIR: &str = "package";

/// How often a packaging is checked for a cancelled build.
const CANCEL_POLL: Duration = Duration::from_millis(200);

/// One platform's finished build: what a run of it needs.
#[derive(Clone, Debug)]
pub(crate) struct Built {
    /// The target Cargo was given; `None` for a build for this machine.
    pub triple: Option<TargetPlatform>,
    /// The platform whose plugin built it.
    pub platform: TargetPlatform,
    /// The manifest the platform had built, when it prepares one.
    pub manifest: Option<PathBuf>,
    /// What the platform packaged it as, when it packages.
    pub artifact: Option<PathBuf>,
    /// Its code, when the game it runs as takes changes of it.
    pub followed: Option<Followed>,
    /// Where Cargo put it and what it is called, when already known.
    pub layout: Option<CargoLayout>,
}

/// The `package` of `platform`'s support, when it has one.
pub(crate) fn packager(platform: TargetPlatform) -> Option<fn(PackageRequest) -> Packaging> {
    support_for(platform).and_then(|support| support.package)
}

/// Return once the running build is asked to stop.
pub(super) async fn until_cancelled(cancel: &AtomicBool) {
    while !cancel.load(Ordering::Acquire) {
        smol::Timer::after(CANCEL_POLL).await;
    }
}

/// Package the build of `platform` with `package`, on the calling (worker)
/// thread. `packed` is whether this build packed its content.
pub(crate) fn run(
    package: fn(PackageRequest) -> Packaging,
    platform: TargetPlatform,
    // The target Cargo was given; `None` for a build for this machine.
    triple: Option<TargetPlatform>,
    profile: BuildProfile,
    cargo_args: &[String],
    manifest: Option<PathBuf>,
    known: Option<&CargoLayout>,
    packed: bool,
    project_root: &Path,
    progress: &Progress,
    cancel: &Arc<AtomicBool>,
) -> Result<PathBuf, StepError> {
    progress.status(t!("Build.Progress.FindingOutput"));
    let layout =
        resolve_layout(project_root, manifest.as_deref(), known).map_err(StepError::Failed)?;
    let build_dir = output_dir(&layout.target_directory, triple, profile);
    let mut game = layout.package;
    game.beside = pulsar_project::external::beside_game(
        project_root,
        &pulsar_project::local_plugins::TrustStore::user(),
        platform.family().os(),
    );
    game.beside
        .extend(pulsar_platforms::shipped_files(project_root, platform));
    let request = PackageRequest {
        platform,
        project_root: project_root.to_path_buf(),
        profile,
        cargo_args: cargo_args.to_vec(),
        manifest,
        content_dir: packed.then(|| build_dir.join(pulsar_content::CONTENT_DIR_NAME)),
        output_dir: build_dir.join(PACKAGE_DIR),
        build_dir,
        game,
    };
    progress.status(t!(
        "Build.Progress.Packaging",
        platform = platform_label(platform)
    ));
    let cancelled = async {
        until_cancelled(cancel).await;
        Err(StepError::Cancelled)
    };
    let packaging = package(request);
    let packaged = async {
        packaging.await.map_err(|error| {
            tracing::error!(target: "package", "{error}");
            StepError::Failed(error)
        })
    };
    let path = smol::block_on(smol::future::or(packaged, cancelled))?;
    tracing::info!(target: "package", "Packaged {}", path.display());
    Ok(path)
}
