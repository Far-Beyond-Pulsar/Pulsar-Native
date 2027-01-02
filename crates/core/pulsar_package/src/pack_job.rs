//! The final pack as Nebula jobs. Here, it is one job of the package build,
//! written into the `Content/` folder and keeping what the set there holds.
//! With a cluster, the whole set is written: jobs there compress the content in
//! shards, and one job here assembles them ([`pulsar_cook_builders::pack`]).

use std::path::Path;

use pulsar_content::{
    write_pak_set_from, ContentKey, PackEvent, PackReport, PackSettings, PakError,
};
use pulsar_cook_builders::pack::Pack;
use pulsar_nebula::proto::{JobSpec, LaneKind};
use pulsar_nebula::{Live, Status};

use crate::shipped::Content;

const TITLE: &str = "Pack: content";

/// Why the pak set was not written.
pub(crate) enum Failed {
    /// This file was edited between the cook and the write.
    Changed(String),
    Cancelled,
    Write(String),
}

/// Pack on this machine, on the calling thread.
pub(crate) fn here(
    units: &Live<'_>,
    content_dir: &Path,
    content: &Content,
    key: ContentKey,
    settings: PackSettings,
    on_event: &mut dyn FnMut(PackEvent),
    cancelled: &dyn Fn() -> bool,
) -> Result<PackReport, Failed> {
    let inputs = content
        .iter()
        .map(|(rel, file)| (rel.as_str(), file.pak_input()))
        .collect();
    let mut written = None;
    units.run(JobSpec::new(TITLE, "pack.content", LaneKind::Cpu), |job| {
        let result = write_pak_set_from(content_dir, &inputs, key, settings, on_event, cancelled);
        let outcome = result
            .as_ref()
            .map(|_| Status::Done)
            .map_err(ToString::to_string);
        if let Ok(report) = &result {
            job.log(format!("{} entries", report.entries));
        }
        written = Some(result);
        outcome
    });
    match written {
        Some(Ok(report)) => Ok(report),
        Some(Err(PakError::Changed(rel))) => Err(Failed::Changed(rel)),
        Some(Err(error)) => Err(Failed::Write(error.to_string())),
        None => Err(Failed::Write("the pack job did not run".to_owned())),
    }
}

/// Pack with the compression cut into [`pulsar_cook_builders::COMPRESS`] jobs,
/// which a cluster runs side by side, and write the set in place of the one in
/// `content_dir`.
pub(crate) fn on_cluster(
    content_dir: &Path,
    content: &Content,
    key: ContentKey,
    settings: PackSettings,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<PackReport, Failed> {
    let total = content.values().map(|file| file.len).sum();
    let mut pack = Pack::new(settings, total);
    for (rel, file) in content {
        if cancelled() {
            return Err(Failed::Cancelled);
        }
        let bytes = file.load().map_err(|e| Failed::Write(e.to_string()))?;
        if !file.is(&bytes) {
            return Err(Failed::Changed(rel.clone()));
        }
        pack.add(rel.clone(), &bytes).map_err(Failed::Write)?;
    }
    pack.write(
        content_dir,
        key,
        || crate::reset_output_dir(content_dir),
        cancelled,
    )
    .map_err(|why| {
        if cancelled() {
            Failed::Cancelled
        } else {
            Failed::Write(why)
        }
    })
}
