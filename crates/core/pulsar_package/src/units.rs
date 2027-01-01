//! The parts of a package build, each a Nebula job of one build, so that its
//! state, time and log can be read in the Nebula window.

use pulsar_nebula::proto::{BuildId, JobSpec, LaneKind};
use pulsar_nebula::{Live, Status};

use crate::PackageError;

/// The build the parts of one package build go in.
pub(crate) fn open() -> Live<'static> {
    pulsar_nebula::local().open(BuildId::new())
}

/// Do `work` on this thread, as a job of `units`. It fails the job as it fails.
pub(crate) fn unit<T>(
    units: &Live<'_>,
    kind: &str,
    title: String,
    work: impl FnOnce() -> Result<T, PackageError>,
) -> Result<T, PackageError> {
    let mut done = None;
    units.run(JobSpec::new(title.clone(), kind, LaneKind::Cpu), |_| {
        let result = work();
        let status = match &result {
            Ok(_) => Ok(Status::Done),
            Err(error) => Err(error.to_string()),
        };
        done = Some(result);
        status
    });
    // Nothing was done only when the work panicked, which the job holds.
    done.unwrap_or_else(|| Err(PackageError::Cook(format!("`{title}` did not finish"))))
}
