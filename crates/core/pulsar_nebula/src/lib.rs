//! The engine's one way to Nebula.
//!
//! A [`Build`] is a graph of jobs, each with the work it does. [`Local`] runs
//! builds on this machine, in CPU lanes and GPU lanes that hold one job each;
//! [`local`] is the one the whole process shares, so two builds do not both
//! take the graphics card. What happens is a numbered stream of
//! [`Event`]s, which [`Local::events`] reads from any point and an
//! [`Observer`] is told as it happens.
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
mod local;
#[cfg(feature = "record")]
pub mod record;
mod store;

pub use build::{Build, BuilderJob, JobContext, Status};
pub use builder::{BuildFn, Builder, Resources, ResultStore, installed};
/// For [`Builder`] registrations.
pub use inventory;
pub use local::{Lanes, Local, Observer, Report, local};
#[cfg(feature = "disk")]
pub use store::DirStore;
pub use store::{ByteStore, NamedOutput};

/// The bakers.
#[cfg(feature = "bake")]
pub use nebula as bakers;
pub use nebula_proto as proto;
