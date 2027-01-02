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
    /// `nebula-rustc`, where the one found by itself is not the right one.
    pub nebula_rustc: Option<PathBuf>,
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
            nebula_rustc: None,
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

/// `nebula-rustc`: the file the settings name, else the one `NEBULA_RUSTC`
/// names, else the one beside this program, else the one on `PATH`. Or why
/// there is none.
fn rustc_wrapper(config: &ClusterConfig) -> Result<PathBuf, String> {
    // A program installed on this machine, not a file of a project's provider.
    let disk = LocalFsProvider::new();
    let is_file = |path: &PathBuf| disk.metadata(path).is_ok_and(|found| !found.is_dir);
    let named = config
        .nebula_rustc
        .clone()
        .or_else(|| std::env::var_os("NEBULA_RUSTC").map(PathBuf::from));
    if let Some(path) = named {
        return if is_file(&path) {
            Ok(path)
        } else {
            Err(format!("nebula-rustc is not at {}", path.display()))
        };
    }
    let name = format!("nebula-rustc{}", std::env::consts::EXE_SUFFIX);
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.join(&name)));
    let on_path = std::env::var_os("PATH").unwrap_or_default();
    beside
        .into_iter()
        .chain(std::env::split_paths(&on_path).map(|dir| dir.join(&name)))
        .find(is_file)
        .ok_or_else(|| {
            format!(
                "{name}, which sends compiles to the cluster, is not beside the editor. \
                 `just release` builds it with the editor, and Editor Settings > Build Cluster \
                 can name another one"
            )
        })
}

/// Where a `cargo` command compiles.
pub enum Compiles {
    /// On the cluster, with these variables. They hold the submit key, which
    /// must not reach a log.
    OnCluster(Vec<(&'static str, String)>),
    /// Here, as it was asked to.
    Here(&'static str),
    /// Here, though it was to compile on the cluster.
    Cannot(String),
}

/// Where a `cargo` command compiles under the [`policy`](crate::policy).
pub fn compiles() -> Compiles {
    let policy = crate::policy();
    if !policy.compiles_away() {
        return Compiles::Here("the build configuration says so");
    }
    let Some(config) = cluster_config() else {
        let why = "no build cluster is set up in Editor Settings > Build Cluster";
        return match policy.fallback {
            crate::Fallback::RunHere => Compiles::Here(why),
            crate::Fallback::Fail => Compiles::Cannot(why.to_owned()),
        };
    };
    if std::env::var_os("RUSTC_WRAPPER").is_some() {
        return Compiles::Cannot("RUSTC_WRAPPER already names another program".to_owned());
    }
    let wrapper = match rustc_wrapper(&config) {
        Ok(wrapper) => wrapper,
        Err(why) => return Compiles::Cannot(why),
    };
    let jobs = match compiles_at_once(&config, &policy) {
        Ok(jobs) => jobs,
        Err(why) => return Compiles::Cannot(why),
    };
    let mut env = policy.compile_env();
    // A variable, so that the configuration's own `--jobs` still counts.
    env.extend(jobs.map(|jobs| ("CARGO_BUILD_JOBS", jobs.to_string())));
    env.extend([
        ("RUSTC_WRAPPER", wrapper.to_string_lossy().into_owned()),
        ("NEBULA_COORDINATORS", config.coordinators.join(",")),
        ("NEBULA_SUBMIT_KEY", config.submit_key),
        // What is sent compiles whole, so what is kept would only fill the disk.
        ("CARGO_INCREMENTAL", "0".to_owned()),
    ]);
    Compiles::OnCluster(env)
}

/// The variables that have a `cargo` command compile where [`compiles`] says,
/// for a caller that only logs why compiles stay here. An error when they must
/// not.
pub fn cargo_env() -> Result<Vec<(&'static str, String)>, String> {
    match compiles() {
        Compiles::OnCluster(env) => Ok(env),
        Compiles::Here(_) => Ok(Vec::new()),
        Compiles::Cannot(why) if crate::policy().fallback == crate::Fallback::Fail => Err(why),
        Compiles::Cannot(why) => {
            tracing::warn!("compiling here, not on the build cluster: {why}");
            Ok(Vec::new())
        }
    }
}

/// How many compiles to start at once for a build on the cluster: what the
/// policy says, else as many as the cluster has lanes and this machine has
/// threads, whichever is more. An error when the cluster cannot compile: it is
/// asked once here, and not by every compile.
#[cfg(feature = "cluster")]
fn compiles_at_once(
    config: &ClusterConfig,
    policy: &crate::BuildPolicy,
) -> Result<Option<u32>, String> {
    let lanes = crate::cluster::cpu_lanes(config, policy)?;
    if lanes == 0 {
        return Err("no machine that may do the work is on the cluster now".to_owned());
    }
    let wanted = match policy.jobs {
        0 => lanes.max(crate::Lanes::of_this_machine().cpu),
        jobs => jobs,
    };
    Ok(Some(wanted))
}

/// Without cluster support only `nebula-rustc` asks the cluster.
#[cfg(not(feature = "cluster"))]
fn compiles_at_once(_: &ClusterConfig, policy: &crate::BuildPolicy) -> Result<Option<u32>, String> {
    Ok((policy.jobs > 0).then_some(policy.jobs))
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
