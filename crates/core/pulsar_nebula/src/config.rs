//! Where the cluster is, if there is one: the coordinators' addresses and the
//! key clients submit with. Neither is ever written into a project.
//!
//! A host says where to look with [`set_cluster_source`] (the editor reads its
//! settings there). Without one, or when it has nothing, the environment is
//! read: `NEBULA_COORDINATORS` (addresses separated by commas) and
//! `NEBULA_SUBMIT_KEY`, the same variables the `nebula` command and
//! `nebula-rustc` use.

use std::path::PathBuf;
use std::time::Duration;

use engine_fs::{FsProvider as _, LocalFsProvider};
use parking_lot::RwLock;

/// How long a request waits for a coordinator to answer before the build runs
/// here instead.
const PATIENCE: Duration = Duration::from_secs(15);

/// A cluster to build on.
#[derive(Clone, PartialEq, Eq)]
pub struct ClusterConfig {
    /// Every coordinator's address.
    pub coordinators: Vec<String>,
    /// The submit key, as `nebula keygen` prints it.
    pub submit_key: String,
    /// How long a request waits for a leader.
    pub patience: Duration,
}

// The key must not reach a log.
impl std::fmt::Debug for ClusterConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClusterConfig")
            .field("coordinators", &self.coordinators)
            .finish_non_exhaustive()
    }
}

impl ClusterConfig {
    /// The cluster that `coordinators` (addresses separated by commas) and
    /// `submit_key` name; `None` when either is empty.
    pub fn parse(coordinators: &str, submit_key: &str) -> Option<Self> {
        let coordinators: Vec<String> = coordinators
            .split(',')
            .map(str::trim)
            .filter(|address| !address.is_empty())
            .map(str::to_owned)
            .collect();
        let submit_key = submit_key.trim();
        (!coordinators.is_empty() && !submit_key.is_empty()).then(|| Self {
            coordinators,
            submit_key: submit_key.to_owned(),
            patience: PATIENCE,
        })
    }

    /// The cluster the environment names.
    pub fn from_env() -> Option<Self> {
        let var = |name| std::env::var(name).unwrap_or_default();
        Self::parse(&var("NEBULA_COORDINATORS"), &var("NEBULA_SUBMIT_KEY"))
    }
}

type Source = fn() -> Option<ClusterConfig>;

static SOURCE: RwLock<Option<Source>> = RwLock::new(None);

/// Where a host keeps the cluster's address; asked at each build, so that a
/// change applies to the next one.
pub fn set_cluster_source(source: fn() -> Option<ClusterConfig>) {
    *SOURCE.write() = Some(source);
}

/// The cluster to build on, if one is configured.
pub fn cluster_config() -> Option<ClusterConfig> {
    let source = *SOURCE.read();
    source
        .and_then(|source| source())
        .or_else(ClusterConfig::from_env)
}

/// Whether builds of this program go to a cluster: one is configured, and the
/// program was built with cluster support (feature `cluster`).
pub fn cluster_available() -> bool {
    cfg!(feature = "cluster") && cluster_config().is_some()
}

/// `nebula-rustc`: the file `NEBULA_RUSTC` names, else the one beside this
/// program, else the one on `PATH`.
fn rustc_wrapper() -> Option<PathBuf> {
    let name = format!("nebula-rustc{}", std::env::consts::EXE_SUFFIX);
    if let Some(path) = std::env::var_os("NEBULA_RUSTC") {
        return Some(path.into());
    }
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.join(&name)));
    let on_path = std::env::var_os("PATH").unwrap_or_default();
    // A program installed on this machine, not a file of a project's provider.
    let disk = LocalFsProvider::new();
    beside
        .into_iter()
        .chain(std::env::split_paths(&on_path).map(|dir| dir.join(&name)))
        .find(|path| disk.metadata(path).is_ok_and(|found| !found.is_dir))
}

/// What a `cargo` command is given so that it compiles on the cluster: nothing
/// when no cluster is configured, when `RUSTC_WRAPPER` is already set or when
/// `nebula-rustc` is not found, which is logged.
pub fn cargo_env() -> Vec<(&'static str, String)> {
    let Some(config) = cluster_config() else {
        return Vec::new();
    };
    if std::env::var_os("RUSTC_WRAPPER").is_some() {
        tracing::info!("RUSTC_WRAPPER is set already, so cargo does not compile on the cluster");
        return Vec::new();
    }
    let Some(wrapper) = rustc_wrapper() else {
        tracing::warn!(
            "a build cluster is configured but nebula-rustc was not found (set NEBULA_RUSTC); \
             compiling here"
        );
        return Vec::new();
    };
    vec![
        ("RUSTC_WRAPPER", wrapper.to_string_lossy().into_owned()),
        ("NEBULA_COORDINATORS", config.coordinators.join(",")),
        ("NEBULA_SUBMIT_KEY", config.submit_key),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cluster_needs_addresses_and_a_key_and_hides_the_key() {
        assert_eq!(ClusterConfig::parse("", "key"), None);
        assert_eq!(ClusterConfig::parse("a:1", " "), None);
        let config = ClusterConfig::parse("a:1, b:2,", "secret").unwrap();
        assert_eq!(config.coordinators, ["a:1", "b:2"]);
        assert!(!format!("{config:?}").contains("secret"));
    }
}
