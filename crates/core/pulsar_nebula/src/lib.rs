//! The engine's one way to Nebula.
//!
//! A [`Build`] is a graph of jobs, each with the work it does. [`Local`] runs
//! builds on this machine, in CPU lanes and GPU lanes that hold one job each;
//! [`local`] is the one the whole process shares, so two builds do not both
//! take the graphics card. What happens is a numbered stream of
//! [`Event`]s, which [`Local::events`] reads from any point and an
//! [`Observer`] is told as it happens.
//!
//! The crate knows no object kind: whoever owns a kind of work names it in
//! [`JobSpec::kind`] and gives the job its closure.
//!
//! [`Event`]: nebula_proto::Event
//! [`JobSpec::kind`]: nebula_proto::JobSpec

mod build;
mod local;
#[cfg(feature = "record")]
pub mod record;

pub use build::{Build, JobContext, Status};
pub use local::{Lanes, Local, Observer, Report, local};

/// The bakers.
#[cfg(feature = "bake")]
pub use nebula as bakers;
pub use nebula_proto as proto;
