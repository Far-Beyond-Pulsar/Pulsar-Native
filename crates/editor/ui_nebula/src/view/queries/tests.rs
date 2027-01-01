use std::sync::Arc;

use pulsar_nebula::proto::{JobSpec, Step};
use pulsar_nebula::record::Recorder;
use pulsar_nebula::{Build, Lanes, Local, Status};

use super::*;

const MS: std::time::Duration = std::time::Duration::from_millis(1);

/// One CPU job, then two that wait for it (one fails) and one that is
/// skipped.
fn run(executor: &Local) -> BuildId {
    let id = BuildId::new();
    let mut build = Build::new(id);
    let spec = |title: &str, lane| JobSpec::new(title, "test.kind", lane);
    let first = build
        .job(spec("Compile: a", LaneKind::Cpu), |context| {
            context.step(Step::Run);
            context.log("compiling a");
            std::thread::sleep(5 * MS);
            Ok(Status::Done)
        })
        .unwrap();
    build
        .job(spec("Compile: b", LaneKind::Cpu).after(first), |_| {
            Ok(Status::Cached)
        })
        .unwrap();
    let broken = build
        .job(spec("Bake: c", LaneKind::Gpu).after(first), |_| {
            std::thread::sleep(5 * MS);
            Err("out of memory".to_owned())
        })
        .unwrap();
    build
        .job(spec("Link: d", LaneKind::Cpu).after(broken), |_| {
            Ok(Status::Done)
        })
        .unwrap();
    executor.run(build);
    id
}

#[test]
fn builds_are_read_as_they_are_written() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("builds.pprec");
    let lanes = Lanes { cpu: 2, gpu: 1 };
    let recorder = Arc::new(Recorder::create(lanes, &path));
    let executor = Local::new(lanes);
    executor.observe(recorder.clone());
    let first = run(&executor);
    let recording = Recording::open(&path).unwrap();
    let mut model = Model::default();
    assert!(model.absorb(&recording, &Progress::default()).unwrap());
    let build = model.build(first).unwrap();
    assert_eq!(build.title, "Compile: a");
    assert_eq!(
        (
            build.jobs,
            build.ran,
            build.cached,
            build.failed,
            build.skipped
        ),
        (4, 3, 1, 1, 1)
    );
    assert!(build.finished());
    assert!(build.critical_ns >= 10_000_000, "a then c");
    assert!(build.efficiency() > 0.0 && build.efficiency() <= 1.0);
    assert_eq!(model.failures.len(), 2);
    assert_eq!(model.failures.iter().filter(|f| f.skipped).count(), 1);
    assert_eq!(model.log.len, 1);

    // What was already read is not counted again.
    let second = run(&executor);
    let recording = recording.refresh().unwrap().unwrap();
    assert!(model.absorb(&recording, &Progress::default()).unwrap());
    assert_eq!(model.builds.len(), 2);
    assert_eq!(model.build(first).unwrap().ran, 3);
    assert_eq!(model.build(second).unwrap().ran, 3);
    assert_eq!(model.log.len, 2);

    let slow = *model
        .build(first)
        .unwrap()
        .slowest
        .iter()
        .find(|j| recording.string(j.name) == "Compile: a")
        .unwrap();
    let details = details(&recording, slow).unwrap();
    assert_eq!(details.steps.len(), 1);
    assert_eq!(details.log[0].1, "compiling a");
    assert_eq!(details.record.unwrap().outcome, Outcome::Succeeded);
    let line = loop {
        match model.log.line(&recording, 0).unwrap() {
            Ok(line) => break line,
            Err(request) => recording.load(&request).unwrap(),
        }
    };
    assert_eq!(line.job, "Compile: a");

    let info = model.build(first).unwrap();
    let load = load(
        &recording,
        info.first_ns,
        info.last_ns,
        10,
        &Progress::default(),
    )
    .unwrap()
    .unwrap();
    let busy: f32 = load.buckets.iter().sum::<f32>() * info.wall_ns() as f32 / 10.0;
    let taken = (info.busy_ns[0] + info.busy_ns[1]) as f32;
    assert!((busy - taken).abs() < taken * 0.05, "{busy} {taken}");
}
