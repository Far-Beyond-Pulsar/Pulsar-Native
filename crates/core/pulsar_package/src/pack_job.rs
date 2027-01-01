//! The final pack, one Nebula job: here, written into the `Content/` folder and
//! keeping what the set there holds, or on a cluster, which writes the whole set
//! from the content it is sent.

use std::path::Path;

use pulsar_content::{
    write_pak_set_from, ContentKey, PackEvent, PackReport, PackSettings, PakError, TOC_FILE_NAME,
};
use pulsar_cook_builders::{PackInput, PackOutput};
use pulsar_nebula::proto::{BuildId, JobSpec, LaneKind, Outcome};
use pulsar_nebula::{Build, BuilderJob, Input, Resources, Status};

use crate::shipped::Content;

const TITLE: &str = "Pack content";

/// Why the pak set was not written.
pub(crate) enum Failed {
    /// This file was edited between the cook and the write.
    Changed(String),
    Cancelled,
    Write(String),
}

/// Pack on this machine, on the calling thread.
pub(crate) fn here(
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
    pulsar_nebula::local().run_here(
        BuildId::new(),
        JobSpec::new(TITLE, "pack.content", LaneKind::Cpu),
        |job| {
            let result =
                write_pak_set_from(content_dir, &inputs, key, settings, on_event, cancelled);
            let outcome = result
                .as_ref()
                .map(|_| Status::Done)
                .map_err(ToString::to_string);
            if let Ok(report) = &result {
                job.log(format!("{} entries", report.entries));
            }
            written = Some(result);
            outcome
        },
    );
    match written {
        Some(Ok(report)) => Ok(report),
        Some(Err(PakError::Changed(rel))) => Err(Failed::Changed(rel)),
        Some(Err(error)) => Err(Failed::Write(error.to_string())),
        None => Err(Failed::Write("the pack job did not run".to_owned())),
    }
}

/// Pack as a [`pulsar_cook_builders::PACK`] job, then write the set it made in
/// place of the one in `content_dir`.
pub(crate) fn on_cluster(
    content_dir: &Path,
    content: &Content,
    key: ContentKey,
    shipping: bool,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<PackReport, Failed> {
    let mut files = Vec::with_capacity(content.len());
    for (rel, file) in content {
        if cancelled() {
            return Err(Failed::Cancelled);
        }
        let bytes = file.load().map_err(|e| Failed::Write(e.to_string()))?;
        if !file.is(&bytes) {
            return Err(Failed::Changed(rel.clone()));
        }
        files.push((rel.clone(), bytes.into_owned()));
    }
    let raw: u64 = files.iter().map(|(_, bytes)| bytes.len() as u64).sum();
    let entries = files.len();
    let input = pulsar_cook_builders::encode(&PackInput {
        key: key.0,
        shipping,
        files,
        needed: Vec::new(),
    })
    .map_err(Failed::Write)?;
    let mut output = None;
    let report = {
        let mut build = Build::new(BuildId::new()).label(TITLE);
        build.cancel_when(cancelled);
        let job = BuilderJob {
            title: TITLE.to_owned(),
            builder: &pulsar_cook_builders::PACK,
            input: Input::from(input),
            store: None,
            resources: Resources::default(),
            output: &mut output,
        };
        build
            .builder_job(job, &[])
            .map_err(|e| Failed::Write(e.to_string()))?;
        pulsar_nebula::run(build)
    };
    if cancelled() {
        return Err(Failed::Cancelled);
    }
    let Some(output) = output else {
        let why = report
            .outcomes
            .into_iter()
            .find_map(|outcome| match outcome {
                Outcome::Failed(why) => Some(why),
                _ => None,
            });
        return Err(Failed::Write(
            why.unwrap_or_else(|| "the pack job did not run".to_owned()),
        ));
    };
    let set: PackOutput = pulsar_cook_builders::decode(&output).map_err(Failed::Write)?;
    crate::write_pak_files(content_dir, &set.files).map_err(|e| Failed::Write(e.to_string()))?;
    let containers: Vec<_> = set
        .files
        .iter()
        .filter(|(name, _)| name != TOC_FILE_NAME)
        .collect();
    let total_stored = containers.iter().map(|(_, bytes)| bytes.len() as u64).sum();
    Ok(PackReport {
        entries,
        written: entries,
        rewritten: true,
        written_raw: raw,
        written_stored: total_stored,
        total_stored,
        containers: containers.iter().map(|(name, _)| name.clone()).collect(),
        ..Default::default()
    })
}
