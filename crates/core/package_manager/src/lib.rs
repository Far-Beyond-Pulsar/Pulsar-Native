//! Packages from GitHub in a project.
//!
//! A project lists what it wants under `[packages]` in `Pulsar.toml`;
//! `Pulsar.lock` records the exact commit and a hash of the files of
//! everything that brings in. The files are kept in
//! `<project>/.pulsar/packages/<id>-<commit>/` and their content is shown,
//! read-only, at `plugins/<id>/`.
//!
//! A package the project is writing is listed by `path` instead: a folder of
//! the project, shown at `plugins/<id>/` and writable there
//! ([`new_in_project`], [`edit_in_project`]; [`plan_return`] goes back to
//! the published one). Downloaded packages stay read-only.
//!
//! **Nothing is built or run here.** Content holds no code. A package with
//! plugins is added only with [`plan_add_with_code`], and its source waits in
//! the store until `pulsar_project` has a permission for it ([`code_packages`]).
//! [`registry`] lists the packages that can be found without knowing where they are.
//! [`peek_add`] shows what a release says about itself before anything of it is
//! downloaded. [`preview_add`] reads a package with plugins and lists what it would add and
//! need, by reading its files: it writes nothing into the project and runs
//! nothing.
//!
//! **Everything in a package is untrusted.** Ids and paths are checked before
//! they reach the disk, files are written from git blobs (no checkout, so no
//! hooks, filters, links or submodules), and sizes are limited.
//!
//! Every change is planned first ([`plan_add`], [`plan_remove`],
//! [`plan_update`], [`plan_restore`], [`plan_return`]) and then applied
//! ([`apply`]), so a
//! window can show the [`Plan`] before anything in the project changes. All of
//! these block: call them off the UI thread. [`status`], [`installed`],
//! [`overview`] and [`mount_installed`] never use the network.

mod apply;
mod check;
mod code;
mod collisions;
mod content;
mod fetch;
mod git;
mod id;
mod lfs;
mod local;
mod lock;
mod manifest;
mod network;
mod open;
mod peek;
mod plan;
mod preview;
mod project;
mod registry;
mod resolve;
mod samples;
mod sign_in;
mod snapshot;
mod store;
mod trust;
mod uses;

use std::sync::atomic::{AtomicBool, Ordering};

/// The download cache's declared size limit, part of `disk_locations`' table.
pub const CACHE_BUDGET: engine_fs::disk_budget::Budget = engine_fs::disk_budget::Budget {
    max_bytes: 8 * 1024 * 1024 * 1024,
    max_entries: 512,
    keep_newest: 0,
    min_idle: std::time::Duration::from_secs(24 * 60 * 60),
};
pub use apply::{add, add_with_code, apply, record_crates, remove, restore, update};
pub use check::{check_package, new_package, CheckReport};
pub use code::{other_host, CrateListing, ExternalListing, GitCrate, PluginListing, RegistryCrate};
pub use content::Limits;
pub use git::Remotes;
pub use id::{check_package_id, GitHubRepo};
pub use local::{edit_in_project, local_folder, new_in_project};
pub use lock::{Lock, LockedPackage, LOCK_FILE};
pub use manifest::{Manifest, Sample, MANIFEST_FILE};
pub use network::{set_git_network_timeouts, GIT_CONNECT_TIMEOUT_MS, GIT_SERVER_TIMEOUT_MS};
pub use open::{
    code_packages, installed, mount_installed, mount_project_packages, overview, shown_is_stale,
    status, CodePackage, Installed, Overview, PackageInfo, Status,
};
pub use peek::{peek_add, Peek};
pub use plan::{
    available_updates, plan_add, plan_add_with_code, plan_remove, plan_restore, plan_return,
    plan_update, AddRequest, Change, Incoming, Plan,
};
pub use preview::{preview_add, Preview};
pub use registry::{registry, registry_of, Listing, Registry, REGISTRY};
pub use resolve::{resolve, Catalog, Chosen, Loaded, Requirement, Source, Want};
pub use samples::{copy_sample, sample_destination};
pub use semver::Version;
pub use store::{Lease, STORE_DIR};

/// The download cache below the per-user app data: a bare repository for each
/// GitHub repository, for a second project and for a restore without network.
pub fn user_cache_dir() -> std::path::PathBuf {
    pulsar_install_layout::appdata_dir().join("packages")
}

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

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The project or a package is not something this can be done with.
    #[error("{0}")]
    Refused(String),
    #[error("cancelled; the project was not changed")]
    Cancelled,
    #[error("cannot fetch {0}")]
    Fetch(String),
    #[error("not downloaded, and the network is not to be used: {0}")]
    Offline(String),
    #[error("{0}")]
    Disk(String),
    #[error("Pulsar.toml and Pulsar.lock disagree: {0}. Run `pulsar restore` without --locked")]
    Disagree(String),
}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn refused<T>(message: impl Into<String>) -> Result<T> {
    Err(Error::Refused(message.into()))
}

/// What an operation works with. The window passes its task's cancel flag and
/// progress line.
pub struct Context<'a> {
    pub remotes: Remotes,
    /// The running engine.
    pub engine: Version,
    pub limits: Limits,
    pub cancel: &'a AtomicBool,
    pub progress: &'a dyn Fn(&str),
}

impl Context<'_> {
    pub(crate) fn checkpoint(&self) -> Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        Ok(())
    }
}
