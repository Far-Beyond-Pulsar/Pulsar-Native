//! Files of a plugin's that a packaged game has beside its program and that no
//! descriptor can name, because where they are is this machine's: a library
//! from a vendor's kit that the user has. Files a vendor lets anyone download
//! are the descriptor's instead (`pulsar_plugins::External`).

use std::path::{Path, PathBuf};

use crate::TargetPlatform;

/// A plugin's files for a packaged game. A dedicated server gets none.
pub struct ShippedFilesRegistration {
    /// The package that submitted it (`PluginBuilder::origin`).
    pub origin: &'static str,
    /// Its stable id in the plugin catalog (`<kind>.<what>`).
    pub name: &'static str,
    /// The files that the game of the project at the path has on the platform,
    /// each with its path beside the program. They exist: what is missing is
    /// left out with a warning (`tracing` target `package`, which the build
    /// shows). The project's settings are loaded. Called off the UI thread.
    pub files: fn(&Path, TargetPlatform) -> Vec<(PathBuf, String)>,
}

impl pulsar_plugins::Contribution for ShippedFilesRegistration {
    const CATEGORY: &'static str = "build.shipped_files";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.into()
    }
}

pulsar_plugins::registration!(ShippedFilesRegistration);

/// What the enabled plugins put beside the game of `project_root` on `platform`.
pub fn shipped_files(project_root: &Path, platform: TargetPlatform) -> Vec<(PathBuf, String)> {
    pulsar_plugins::registered::<ShippedFilesRegistration>()
        .flat_map(|registration| (registration.files)(project_root, platform))
        .collect()
}
