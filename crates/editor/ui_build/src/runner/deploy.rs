//! Running a finished build: putting it on a connected device, or on this
//! machine.
//!
//! How either is done is the platform's business: this finds what Cargo built
//! and hands it to the platform plugin that handles the target. Anything
//! missing comes back as an error the build notification shows.

use std::path::Path;

use engine_state::build_config::{BuildProfile, TargetPlatform};
use pulsar_platforms::{
    ConnectedDevice, LaunchRequest, RunningGame, ShipOutcome, Shipment, support_for,
};
use rust_i18n::t;

use super::output::{layout, output_dir, package_of};
use super::package::Built;
use crate::text::platform_label;

/// What became of a build that was run.
#[derive(Debug)]
pub(crate) struct Deployed {
    /// What to tell the user.
    pub message: Option<String>,
    /// The game the platform started, to watch.
    pub game: Option<RunningGame>,
}

/// Hand the build for `platform` to its plugin, to put on `device` and, with
/// `launch`, start. `built` is what the build made. Await it on a background
/// executor.
pub(crate) async fn ship(
    device: ConnectedDevice,
    platform: TargetPlatform,
    profile: BuildProfile,
    project_root: &Path,
    built: &[Built],
    launch: Option<LaunchRequest>,
) -> Result<Deployed, String> {
    let ship = support_for(platform)
        .and_then(|support| support.ship)
        .ok_or_else(|| {
            t!(
                "Build.Deploy.NoSupport",
                platform = platform_label(platform)
            )
            .to_string()
        })?;
    let built = built
        .iter()
        .find(|built| built.platform == platform)
        .ok_or_else(|| {
            t!("Build.Deploy.NotBuilt", platform = platform_label(platform)).to_string()
        })?;
    let mut layout = layout(project_root)?;
    if let Some(manifest) = &built.manifest {
        layout.package = package_of(project_root, manifest)?;
    }
    let here = device.is_this_device();
    let name = device.name.clone();
    let shipment = Shipment {
        project_root: project_root.to_path_buf(),
        artifact: built.artifact.clone(),
        device,
        platform,
        build_dir: output_dir(&layout.target_directory, built.triple, profile),
        host_dir: output_dir(&layout.target_directory, None, profile),
        names: layout.package.binaries,
        metadata: layout.package.metadata,
        launch,
    };
    tracing::info!("[deploy] {} -> {name}", shipment.build_dir.display());
    let (message, game) = match ship(shipment).await? {
        ShipOutcome::Running(game) if here => (None, Some(game)),
        ShipOutcome::Running(game) => {
            (Some(t!("Build.Deploy.Launched", device = name)), Some(game))
        }
        ShipOutcome::Installed if here => (None, None),
        ShipOutcome::Installed => (Some(t!("Build.Deploy.Installed", device = name)), None),
        ShipOutcome::NotLaunched(why) => (
            Some(t!(
                "Build.Deploy.InstalledNotLaunched",
                device = name,
                reason = why
            )),
            None,
        ),
    };
    Ok(Deployed {
        message: message.map(|message| message.to_string()),
        game,
    })
}
