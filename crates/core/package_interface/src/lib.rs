//! What a crate that builds a project's packages needs of `package_manager`,
//! without depending on it: the data it reads, and the two operations on a
//! project's `Pulsar.lock`, which `package_manager` submits here. A change to
//! `package_manager` then does not rebuild `pulsar_project` and what is above it.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use pulsar_plugins::External;

pub use semver::Version;

/// Where a project's downloaded packages are, below the project.
pub const STORE_DIR: &str = ".pulsar/packages";

/// The committed record of a project's packages.
pub const LOCK_FILE: &str = "Pulsar.lock";

/// The version of the engine this crate was built with, which a package's
/// `engine` is compared against. The engine's own manifest is the one place it
/// is written; this crate's version is not the engine's.
pub fn engine_version() -> Version {
    const ENGINE_MANIFEST: &str = include_str!("../../engine/Cargo.toml");
    toml::from_str::<toml::Table>(ENGINE_MANIFEST)
        .ok()
        .and_then(|manifest| {
            manifest
                .get("package")?
                .get("version")?
                .as_str()
                .and_then(|v| Version::parse(v).ok())
        })
        .unwrap_or_else(|| Version::new(0, 0, 0))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalListing {
    pub name: String,
    pub vendor: String,
    pub version: String,
    pub host: String,
    pub bytes: u64,
}

impl ExternalListing {
    pub fn of(external: &External) -> Self {
        Self {
            name: external.name.clone(),
            vendor: external.vendor.clone(),
            version: external.version.clone(),
            host: external.host().to_owned(),
            bytes: external
                .files
                .iter()
                .fold(external.license.size, |sum, f| sum.saturating_add(f.size)),
        }
    }
}

/// The host the code at `source` comes from, when that is neither github.com
/// nor crates.io. `source` is a git address, or a source as a `Cargo.lock`
/// writes it (`git+https://…`, `registry+https://…`).
pub fn other_host(source: &str) -> Option<&str> {
    // crates.io by its git index and by its sparse one.
    const KNOWN: [&str; 2] = ["github.com", "index.crates.io"];
    let address = source.split_once("://").map_or(source, |(_, rest)| rest);
    let host = address.split(['/', '?', '#']).next().unwrap_or(address);
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
    (!KNOWN.iter().any(|known| host.eq_ignore_ascii_case(known))).then_some(host)
}

/// A downloaded package with plugins, whose files are here and were verified
/// on this machine. It says nothing about whether they are allowed to be built.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodePackage {
    pub id: String,
    pub version: String,
    /// `owner/repository` on GitHub.
    pub github: String,
    /// The commit `Pulsar.lock` names, whole.
    pub commit: String,
    /// Of all its files, as in `Pulsar.lock`: what a permission is for.
    pub sha256: String,
    /// Its folder in the store.
    pub folder: PathBuf,
    /// The same, relative to the project, `/` separated.
    pub relative: String,
    /// The folders, in the package, that each hold a `pulsar-plugin.toml`.
    pub plugins: Vec<String>,
    /// The folders of every crate of those plugins, their own included.
    pub crates: Vec<String>,
    /// The crates from outside the engine that `Pulsar.lock` records for these
    /// files (`package_manager::LockedPackage::crates`).
    pub locked_crates: BTreeSet<String>,
    /// The oldest engine the package says it works with.
    pub engine: Option<semver::Version>,
    /// The folders, in the package, that are content or samples: no crate is
    /// in them.
    pub data: Vec<String>,
}

/// The operations `package_manager` does for crates below it. It submits one.
pub struct Provider {
    pub code_packages: fn(&Path, &Path) -> Result<Vec<CodePackage>, String>,
    pub record_crates: fn(&Path, &str, &str, &BTreeSet<String>) -> Result<(), String>,
}

inventory::collect!(Provider);

fn provider() -> Result<&'static Provider, String> {
    inventory::iter::<Provider>
        .into_iter()
        .next()
        .ok_or_else(|| {
            format!(
                "this program was built without the package manager, so it cannot read {LOCK_FILE}"
            )
        })
}

/// The installed packages of `project` that have plugins
/// (`package_manager::code_packages`). A project without a `Pulsar.lock` has
/// none, whatever is linked.
pub fn code_packages(cache: &Path, project: &Path) -> Result<Vec<CodePackage>, String> {
    if !engine_fs::virtual_fs::is_file(&project.join(LOCK_FILE)) {
        return Ok(Vec::new());
    }
    (provider()?.code_packages)(cache, project)
}

/// `package_manager::record_crates`.
pub fn record_crates(
    project: &Path,
    id: &str,
    sha256: &str,
    crates: &BTreeSet<String>,
) -> Result<(), String> {
    (provider()?.record_crates)(project, id, sha256, crates)
}
