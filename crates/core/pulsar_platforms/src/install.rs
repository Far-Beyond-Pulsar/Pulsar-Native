//! What a platform plugin offers to install for a requirement: what it is,
//! where it comes from, how large it is and under which licence, so that the
//! user can decide, and the function that does it.
//!
//! Nothing here installs by itself. The editor runs [`Install::run`] when the
//! user asks for it (never on a check or a build) and checks the platform's
//! requirements again afterwards.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use engine_fs::FsProvider as _;

type Run = dyn Fn(&mut dyn FnMut(u64)) -> Result<(), String> + Send + Sync;

/// Something the user may install for a [`crate::Requirement`].
#[derive(Clone)]
pub struct Install {
    /// What it is, with its version.
    pub name: String,
    /// Where it is downloaded from.
    pub source: String,
    /// The size of the download, in bytes.
    pub size: u64,
    /// The licence it comes under.
    pub licence: String,
    run: Arc<Run>,
}

impl Install {
    /// `run` downloads and installs it, telling its argument how many bytes
    /// have arrived. It may take minutes and blocks. The error is what to show
    /// the user.
    pub fn new(
        name: impl Into<String>,
        source: impl Into<String>,
        size: u64,
        licence: impl Into<String>,
        run: impl Fn(&mut dyn FnMut(u64)) -> Result<(), String> + Send + Sync + 'static,
    ) -> Self {
        Self {
            name: name.into(),
            source: source.into(),
            size,
            licence: licence.into(),
            run: Arc::new(run),
        }
    }

    /// Install it: the user has asked. Call off the UI thread.
    pub fn run(&self, received: &mut dyn FnMut(u64)) -> Result<(), String> {
        (self.run)(received)
    }
}

impl fmt::Debug for Install {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Install")
            .field("name", &self.name)
            .field("source", &self.source)
            .field("size", &self.size)
            .field("licence", &self.licence)
            .finish_non_exhaustive()
    }
}

/// Download the installer at `url` into a folder of this user's own, as a
/// program that can be run. `check` refuses bytes that are not the expected
/// ones. The caller deletes it when the install has run.
pub fn downloaded_program(
    url: &str,
    received: &mut dyn FnMut(u64),
    check: impl FnOnce(&[u8]) -> Result<(), String>,
) -> Result<PathBuf, String> {
    let bytes = pulsar_download::fetch_with(url, received)?;
    check(&bytes).map_err(|error| format!("Refusing {url}: {error}"))?;
    let name = url.rsplit('/').next().unwrap_or("installer");
    let path = installers_folder().join(format!("{}-{name}", std::process::id()));
    let disk = engine_fs::LocalFsProvider::new();
    let failed = |error: &dyn fmt::Display| format!("{}: {error}", path.display());
    if disk.exists(&path).map_err(|error| failed(&error))? {
        disk.delete_path(&path).map_err(|error| failed(&error))?;
    }
    disk.create_executable_file(&path, &bytes)
        .map_err(|error| failed(&error))?;
    Ok(path)
}

/// Where installers are put to run. The temporary folder is this user's own
/// except on Linux and the BSDs, where every user can write it.
fn installers_folder() -> PathBuf {
    let own = cfg!(all(unix, not(target_os = "macos")))
        .then(|| std::env::var_os("HOME"))
        .flatten()
        .filter(|home| !home.is_empty());
    match own {
        Some(home) => PathBuf::from(home).join(".cache").join("pulsar-installers"),
        None => std::env::temp_dir().join("pulsar-installers"),
    }
}

/// The same offer: what it says, whatever does it.
impl PartialEq for Install {
    fn eq(&self, other: &Self) -> bool {
        (&self.name, &self.source, self.size, &self.licence)
            == (&other.name, &other.source, other.size, &other.licence)
    }
}

impl Eq for Install {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Requirement, RequirementState};

    #[test]
    fn a_requirement_carries_an_offer_that_runs_only_when_asked() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let runs = Arc::new(AtomicUsize::new(0));
        let counted = runs.clone();
        let offer = Install::new("Tool 1", "https://x/tool", 3, "MIT", move |received| {
            counted.fetch_add(1, Ordering::SeqCst);
            received(3);
            Ok(())
        });
        let requirement = Requirement::unknown("Tool", "not there").with_install(offer);
        assert!(matches!(requirement.state, RequirementState::Unknown(_)));
        assert_eq!(requirement, requirement.clone());
        assert_eq!(runs.load(Ordering::SeqCst), 0);

        let mut received = 0;
        let offer = requirement.install.expect("an offer");
        offer.run(&mut |bytes| received = bytes).unwrap();
        assert_eq!((received, runs.load(Ordering::SeqCst)), (3, 1));
    }
}
