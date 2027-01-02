//! The engine's one way to Nebula.
//!
//! A [`Build`] is a graph of jobs, each with the work it does. [`Local`] runs
//! builds on this machine, in CPU lanes and GPU lanes that hold one job each;
//! [`local`] is the one the whole process shares, so two builds do not both
//! take the graphics card. What happens is a numbered stream of
//! [`Event`]s, which [`Local::events`] reads from any point and an
//! [`Observer`] is told as it happens.
//!
//! [`run`] is how the engine runs a build: on the cluster that
//! [`cluster_config`] names (feature `cluster`), else in [`local`]'s lanes.
//! What of it may go to the cluster is the [`BuildPolicy`] that [`set_policy`]
//! put in place.
//!
//! The crate knows no object kind. A plugin that owns a kind of work
//! registers a [`Builder`] for it, and [`Build::builder_job`] runs one on
//! input bytes. Work that cannot leave the process is a closure
//! ([`Build::job`]).
//!
//! [`Event`]: nebula_proto::Event
//! [`JobSpec::kind`]: nebula_proto::JobSpec

#[cfg(feature = "bake")]
pub mod baking;
mod build;
mod builder;
#[cfg(feature = "cluster")]
pub mod cluster;
mod config;
mod job;
mod local;
mod machines;
mod named;
mod policy;
#[cfg(feature = "record")]
pub mod record;
pub mod share;
mod store;

pub use build::{Build, BuilderJob, Input, JobContext, Status};
pub use builder::{BUILDER_ABI, BuildFn, Builder, Resources, ResultStore, describe, installed};
pub use config::{
    ClusterConfig, Compiles, cargo_env, cluster_available, cluster_config, compiles,
    compiles_at_once, set_cluster_source,
};
/// For [`Builder`] registrations.
pub use inventory;
pub use job::{call, decode, encode, run_job};
pub use local::{Lanes, Live, Local, Observer, Ran, Report, local};
pub use machines::machine_name;
pub use named::{Work, WorkGuard, name_builds, work};
pub use policy::{BuildPolicy, Fallback, Place, PolicyGuard, StepPlace, policy, set_policy};
#[cfg(feature = "disk")]
pub use store::DirStore;
pub use store::{ByteStore, NamedOutput};

/// The bakers.
#[cfg(feature = "bake")]
pub use nebula as bakers;
pub use nebula_proto as proto;

/// Run `build` and wait for it: on the configured cluster when there is one and
/// it can run it, else on this machine, as the [`policy`] says. Closure jobs
/// always run here.
///
/// It blocks the calling thread.
pub fn run(build: Build<'_>) -> Report {
    share::run(build)
}

/// Run one job on the calling thread, once a lane of its kind is free on this
/// machine: [`Local::run_here`] of the process's executor, which a plugin
/// library reaches too. For work that cannot move to another thread.
///
/// It blocks the calling thread.
pub fn run_here(
    id: proto::BuildId,
    spec: proto::JobSpec,
    work: impl FnOnce(&JobContext<'_>) -> Result<Status, String>,
) -> proto::Outcome {
    share::run_here(id, spec, Box::new(work))
}

fn run_own(build: Build<'_>) -> Report {
    #[cfg(feature = "cluster")]
    {
        let (config, policy) = (cluster_config(), policy());
        // A build that must not fall back fails without a cluster too.
        if config.is_some() || policy.fallback == Fallback::Fail {
            return cluster::run(local(), config.as_ref(), policy, build);
        }
    }
    #[cfg(not(feature = "cluster"))]
    if cluster_config().is_some() && !build.builders().is_empty() {
        tracing::warn!(
            "a build cluster is configured but this program was built without cluster support; \
             building here"
        );
    }
    local().run(build)
}
