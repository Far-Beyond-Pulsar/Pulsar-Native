use std::sync::Arc;

use nebula_proto::JobSpec;
use profiling_store::Recording;

use super::*;
use crate::{Build, Lanes, Local, Status};

#[test]
fn a_build_reads_back_as_lanes_with_jobs_and_steps() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("build.pprec");
    let lanes = Lanes { cpu: 1, gpu: 1 };
    let recorder = Arc::new(Recorder::create(lanes, &path));
    let executor = Local::new(lanes);
    executor.observe(recorder.clone());
    let mut build = Build::new(BuildId::new());
    build
        .job(
            JobSpec::new("Lightmap", "bake.lightmap", LaneKind::Gpu),
            |context| {
                context.step(Step::Run);
                context.log("baking");
                context.step(Step::Upload);
                Ok(Status::Done)
            },
        )
        .unwrap();
    assert!(executor.run(build).succeeded());
    assert!(recorder.running().is_empty());
    let stats = recorder.finish().unwrap().unwrap();
    // The build, the job, its two steps and its log line.
    assert_eq!(stats.events, 5);
    let recording = Recording::open(&path).unwrap();
    assert!(!recording.recovered);
    let mut threads: Vec<u64> = recording.lanes.iter().map(|l| l.thread_id).collect();
    threads.sort_unstable();
    let gpu = lane_thread_id(LaneKind::Gpu, 0);
    assert_eq!(threads, [LOG_THREAD_ID, gpu, BUILD_THREAD_ID]);
    assert_eq!(lane_of_thread(gpu), Some((LaneKind::Gpu, 0)));
    assert_eq!(
        recording
            .processes
            .values()
            .map(|&n| recording.string(n))
            .collect::<Vec<_>>(),
        ["This machine"]
    );
}

fn one_job(outcome: Result<Status, String>) -> Build<'static> {
    let mut build = Build::new(BuildId::new());
    let first = build
        .job(JobSpec::new("First", "test", LaneKind::Cpu), move |_| {
            outcome
        })
        .unwrap();
    build
        .job(
            JobSpec::new("Second", "test", LaneKind::Cpu).after(first),
            |_| Ok(Status::Done),
        )
        .unwrap();
    build
}

/// The names and metadata of one thread's scopes.
fn scopes(recording: &Recording, thread_id: u64) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (track, at) in recording.tracks.iter().enumerate() {
        let lane = &recording.lanes[at.lane as usize];
        if lane.thread_id != thread_id || at.depth != 0 {
            continue;
        }
        for &chunk in &recording.index[track].raw.chunks {
            let raw = recording.raw(chunk).unwrap();
            for row in &raw.rows {
                out.push((
                    recording.string(row.name).to_owned(),
                    raw.metadata_of(row).unwrap_or_default().to_owned(),
                ));
            }
        }
    }
    out
}

#[test]
fn a_job_that_was_skipped_is_recorded_and_the_build_is_on_disk_at_its_end() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("build.pprec");
    let lanes = Lanes { cpu: 1, gpu: 1 };
    let recorder = Arc::new(Recorder::create(lanes, &path));
    let executor = Local::new(lanes);
    executor.observe(recorder.clone());
    assert!(Recording::open(&path).is_err(), "nothing is built yet");
    let mut build = one_job(Err("no".to_owned()));
    let opened = path.clone();
    build
        .job(
            JobSpec::new("Third", "test", LaneKind::Gpu),
            move |_| match Recording::open(&opened) {
                Ok(_) => Ok(Status::Done),
                Err(e) => panic!("the file cannot be opened while building: {e}"),
            },
        )
        .unwrap();
    let report = executor.run(build);
    assert_eq!(report.outcome(JobId(2)), Some(&Outcome::Succeeded));
    // Read without finishing, as a viewer of a running editor does.
    let recording = Recording::open(&path).unwrap();
    assert!(recording.recovered);
    let build: BuildRecord =
        serde_json::from_str(&scopes(&recording, BUILD_THREAD_ID)[0].1).unwrap();
    assert_eq!((build.jobs, build.cpu_lanes, build.gpu_lanes), (3, 1, 1));
    let skipped = scopes(&recording, SKIPPED_THREAD_ID);
    assert_eq!(skipped[0].0, "Second");
    let job: JobRecord = serde_json::from_str(&skipped[0].1).unwrap();
    assert_eq!(job.outcome, Outcome::Skipped);
    assert_eq!(job.needs, [JobId(0)]);
}

#[test]
fn an_open_build_records_every_job_it_gains() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("build.pprec");
    let lanes = Lanes { cpu: 1, gpu: 1 };
    let recorder = Arc::new(Recorder::create(lanes, &path));
    let executor = Local::new(lanes);
    executor.observe(recorder.clone());
    let id = BuildId::new();
    let live = executor.open(id);
    let first = live.run(JobSpec::new("First", "test", LaneKind::Cpu), |_| {
        Ok(Status::Done)
    });
    let second = live.run(JobSpec::new("Second", "test", LaneKind::Cpu), |job| {
        job.log("half way");
        Err("no".to_owned())
    });
    drop(live);
    assert_eq!(first, Outcome::Succeeded);
    assert_eq!(second, Outcome::Failed("no".to_owned()));
    let report = executor.run(Build::new(id));
    assert_eq!(report.outcomes, [first, second]);
    let recording = Recording::open(&path).unwrap();
    let builds = scopes(&recording, BUILD_THREAD_ID);
    let last: BuildRecord = serde_json::from_str(&builds.last().unwrap().1).unwrap();
    assert_eq!((last.build, last.jobs), (id, 2));
}

#[test]
fn a_large_file_is_finished_before_the_next_build() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().to_owned();
    let made = std::sync::atomic::AtomicU32::new(0);
    let lanes = Lanes { cpu: 1, gpu: 1 };
    let recorder = Arc::new(
        Recorder::new(lanes, move || {
            let n = made.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(folder.join(format!("{n}.pprec")))
        })
        .roll_at(1),
    );
    let executor = Local::new(lanes);
    executor.observe(recorder.clone());
    executor.run(one_job(Ok(Status::Done)));
    executor.run(one_job(Ok(Status::Done)));
    recorder.finish().unwrap();
    for name in ["0.pprec", "1.pprec"] {
        let recording = Recording::open(&dir.path().join(name)).unwrap();
        assert!(!recording.recovered);
        assert_eq!(scopes(&recording, BUILD_THREAD_ID).len(), 1);
    }
}
