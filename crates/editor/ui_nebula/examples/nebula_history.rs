//! Write a history of many builds, as a large cluster would leave it, and time
//! what the Nebula window asks of it:
//!
//! ```text
//! cargo run --release -p ui_nebula --example nebula_history -- <out.pprec> [jobs]
//! ```
//!
//! The history goes through the same [`Recorder`] as a real build, fed with
//! the events a scheduler of 32 machines would send.

#![expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "an example run from a terminal: what it prints is its report"
)]
#![expect(clippy::disallowed_methods)]

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use profiling_store::{coalesce, Fetch, Item, Progress, Recording};
use pulsar_nebula::proto::{
    BuildId, Event, EventKind, Graph, JobId, JobSpec, LaneKind, MachineId, Outcome, Step,
};
use pulsar_nebula::record::Recorder;
use pulsar_nebula::{Lanes, Observer};
use ui_nebula::view::{layout, queries};

const MACHINES: u32 = 32;
const CPU_LANES: u32 = 32;
const GPU_LANES: u32 = 2;
const JOBS_PER_BUILD: u32 = 50_000;

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        // xorshift64
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
}

/// Lanes of one kind, the first to be free on top.
type Free = BinaryHeap<Reverse<(u64, u32, u32)>>;

fn free_lanes(per_machine: u32) -> Free {
    (0..MACHINES)
        .flat_map(|m| (0..per_machine).map(move |i| Reverse((0, m, i))))
        .collect()
}

fn generate(path: &Path, jobs: u32) -> std::io::Result<()> {
    let recorder = Recorder::create(
        Lanes {
            cpu: MACHINES * CPU_LANES,
            gpu: MACHINES * GPU_LANES,
        },
        path,
    );
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let mut now = 1_800_000_000_000_000_000u64;
    let mut left = jobs;
    while left > 0 {
        let count = left.min(JOBS_PER_BUILD);
        left -= count;
        let build = BuildId::new();
        let mut graph = Graph::new();
        for i in 0..count {
            let pick = random.below(100);
            let (kind, title, lane) = match pick {
                0..=69 => ("rust.compile", "Compile", LaneKind::Cpu),
                70..=89 => ("shader.compile", "Shader", LaneKind::Cpu),
                90..=95 => ("asset.cook", "Cook", LaneKind::Cpu),
                _ => ("bake.lightmap", "Lightmap", LaneKind::Gpu),
            };
            let mut spec = JobSpec::new(format!("{title}: unit_{i}"), kind, lane);
            // Most jobs wait for an earlier one now and then.
            if i > 100 && random.below(10) == 0 {
                spec = spec.after(JobId(i - 1 - random.below(100) as u32));
            }
            graph.add(spec).map_err(std::io::Error::other)?;
        }
        let mut cpu = free_lanes(CPU_LANES);
        let mut gpu = free_lanes(GPU_LANES);
        let mut ends = vec![0u64; count as usize];
        let mut failed = vec![false; count as usize];
        let mut last = now;
        let mut seq = 0;
        let mut send = |job: u32, at_ns: u64, kind: EventKind| {
            seq += 1;
            let event = Event {
                seq,
                at_ns,
                job: JobId(job),
                kind,
            };
            recorder.event(build, &graph, &event);
        };
        for (i, spec) in graph.jobs().iter().enumerate() {
            let id = i as u32;
            if spec.needs.iter().any(|n| failed[n.0 as usize]) {
                failed[i] = true;
                send(id, last, EventKind::Finished(Outcome::Skipped));
                continue;
            }
            let lanes = match spec.lane {
                LaneKind::Cpu => &mut cpu,
                LaneKind::Gpu => &mut gpu,
            };
            let Some(Reverse((free, machine, index))) = lanes.pop() else {
                continue;
            };
            let needed = spec
                .needs
                .iter()
                .map(|n| ends[n.0 as usize])
                .max()
                .unwrap_or(0);
            let start = now.max(free).max(needed);
            let cached = random.below(10) < 3;
            // A few milliseconds mostly, now and then a long one.
            let ms = match random.below(100) {
                _ if cached => 2 + random.below(20),
                0..=79 => 50 + random.below(800),
                80..=97 => 800 + random.below(5_000),
                _ => 5_000 + random.below(40_000),
            };
            let end = start + ms * 1_000_000;
            send(
                id,
                start,
                EventKind::Started {
                    machine: MachineId(machine),
                    lane: spec.lane,
                    index,
                },
            );
            let tenth = (end - start) / 10;
            send(id, start, EventKind::Step(Step::Fetch));
            send(id, start + tenth, EventKind::Step(Step::Run));
            send(id, end - tenth, EventKind::Step(Step::Upload));
            if random.below(100) == 0 {
                let line = format!("warning: unit_{i} uses a deprecated item");
                send(id, start + tenth, EventKind::Log(line));
            }
            let outcome = if random.below(20_000) == 0 {
                failed[i] = true;
                Outcome::Failed("error[E0308]: mismatched types".to_owned())
            } else if cached {
                Outcome::Cached
            } else {
                Outcome::Succeeded
            };
            send(id, end, EventKind::Finished(outcome));
            ends[i] = end;
            last = last.max(end);
            lanes.push(Reverse((end, machine, index)));
        }
        now = last + 30_000_000_000;
    }
    recorder.finish()?;
    Ok(())
}

fn timed<T>(what: &str, work: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let out = work();
    println!("{what}: {:.1} ms", start.elapsed().as_secs_f64() * 1000.0);
    out
}

/// What one paint of 30 lanes asks for at a window, loading what is missing.
fn screen(recording: &Recording, tracks: &[u32], t0: u64, t1: u64, fetch: Fetch) -> usize {
    let ns_per_px = (t1 - t0) as f64 / 1_200.0;
    let mut items: Vec<Item> = Vec::new();
    let mut missing = Vec::new();
    let mut drawn = 0;
    for &track in tracks {
        items.clear();
        let seen = recording.visible(track, t0, t1, ns_per_px, fetch, &mut items, &mut missing);
        if let Err(e) = seen {
            eprintln!("{e}");
        }
        coalesce(&mut items, ns_per_px, 2.5);
        drawn += items.len();
    }
    drawn
}

fn main() -> std::io::Result<()> {
    let mut args = std::env::args().skip(1);
    let path = PathBuf::from(args.next().unwrap_or_else(|| "history.pprec".to_owned()));
    let jobs = args
        .next()
        .and_then(|a| a.parse().ok())
        .unwrap_or(1_000_000);
    if !path.exists() {
        timed("write the history", || generate(&path, jobs))?;
    }
    println!(
        "file: {} MB",
        std::fs::metadata(&path)?.len() / (1024 * 1024)
    );
    let recording = timed("open", || {
        let recording = Recording::open(&path)?;
        recording.load_overview()?;
        std::io::Result::Ok(recording)
    })?;
    let mut model = queries::Model::default();
    timed("read builds", || {
        model.absorb(&recording, &Progress::default())
    })?;
    let ran: u64 = model.builds.iter().map(|b| u64::from(b.ran)).sum();
    println!(
        "{} builds, {ran} jobs run, {} alerts, {} log lines",
        model.builds.len(),
        model.failures.len(),
        model.log.len
    );
    let shown = timed("lay the lanes out", || {
        layout::build(&recording, &[], &HashSet::new())
    });
    println!("{} rows", shown.rows.len());
    let (t0, t1) = (recording.totals.t_min, recording.totals.t_max);
    timed("load strip, whole history", || {
        queries::load(&recording, t0, t1, 1_200, &Progress::default())
    })?;
    if let Some(build) = model.builds.first() {
        timed("load strip, one build", || {
            queries::load(
                &recording,
                build.first_ns,
                build.last_ns,
                1_200,
                &Progress::default(),
            )
        })?;
    }
    let tracks: Vec<u32> = shown
        .rows
        .iter()
        .filter_map(|r| match &r.kind {
            layout::RowKind::Lane(lane) => lane.jobs,
            _ => None,
        })
        .take(30)
        .collect();
    for part in [1u64, 20, 400, 10_000] {
        let span = (t1 - t0) / part;
        // The middle of the first build.
        let from = t0 + model.builds.first().map_or(0, |b| b.wall_ns() / 3);
        let from = if part == 1 { t0 } else { from };
        recording.clear_cache();
        let first = Instant::now();
        screen(&recording, &tracks, from, from + span, Fetch::Read);
        let cold = first.elapsed().as_secs_f64() * 1000.0;
        // A drag across half the window, as the UI thread draws it.
        let mut worst = 0.0f64;
        let mut drawn = 0;
        for step in 0..60 {
            let at = from + span / 120 * step;
            screen(&recording, &tracks, at, at + span, Fetch::Read);
            let frame = Instant::now();
            drawn = screen(&recording, &tracks, at, at + span, Fetch::CacheOnly);
            worst = worst.max(frame.elapsed().as_secs_f64() * 1000.0);
        }
        println!(
            "window 1/{part}: first read {cold:.1} ms, worst of 60 panned frames {worst:.2} ms, \
             {drawn} boxes"
        );
    }
    if let Some(&job) = model.builds.first().and_then(|b| b.slowest.first()) {
        timed("details of a job", || queries::details(&recording, job))?;
    }
    Ok(())
}
