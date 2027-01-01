//! What the views ask of a recording: the builds in it and their jobs (a
//! [`Model`], taken in chunk by chunk), how busy the lanes were over a range
//! ([`load`]), and one job in full ([`details`]).
//!
//! All of it reads the file, so it runs in background tasks.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io;
use std::sync::atomic::Ordering;

use profiling_store::{ChunkRef, Fetch, Progress, Recording, Request, StrId};
use pulsar_nebula::proto::{BuildId, LaneKind, Outcome};
use pulsar_nebula::record::{
    self, BuildRecord, JobRecord, BUILD_THREAD_ID, LOG_THREAD_ID, SKIPPED_THREAD_ID,
};

/// The slowest jobs kept for each build.
pub const SLOWEST: usize = 50;
/// The failed and skipped jobs listed; the counts go on past it.
pub const KEPT_FAILURES: usize = 10_000;
/// Log lines and steps shown for one job.
const KEPT_LINES: usize = 200;

/// A job as the recording holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JobRef {
    pub track: u32,
    pub scope_id: u64,
    pub start_ns: u64,
    pub duration_ns: u64,
    /// Its title.
    pub name: StrId,
    pub process: u32,
    /// `None` for a job that was skipped, which had no lane.
    pub lane: Option<(LaneKind, u32)>,
}

impl JobRef {
    pub fn end_ns(&self) -> u64 {
        self.start_ns + self.duration_ns
    }
}

/// A job that failed or was skipped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub job: JobRef,
    pub build: BuildId,
    /// Why it failed; empty for a skipped job.
    pub message: String,
    pub skipped: bool,
}

/// The jobs of one kind within a build.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KindStat {
    pub jobs: u32,
    pub busy_ns: u64,
}

/// One build of the recording.
#[derive(Clone, Debug)]
pub struct BuildInfo {
    pub id: BuildId,
    /// The title of its first job.
    pub title: String,
    /// How many jobs it has; 0 until its own record has been read.
    pub jobs: u32,
    pub cpu_lanes: u32,
    pub gpu_lanes: u32,
    /// When its first event happened.
    pub first_ns: u64,
    /// When the last of its recorded jobs ended.
    pub last_ns: u64,
    /// Jobs that ran to an end, of any outcome.
    pub ran: u32,
    pub cached: u32,
    pub failed: u32,
    pub skipped: u32,
    /// Lane time taken, by CPU and GPU lanes.
    pub busy_ns: [u64; 2],
    pub kinds: BTreeMap<String, KindStat>,
    /// The longest jobs, longest first.
    pub slowest: Vec<JobRef>,
    /// The longest chain of jobs that waited on one another.
    pub critical_ns: u64,
    /// Each job's duration, by job id.
    durations: Vec<u64>,
    /// (job, a job it waited for).
    needs: Vec<(u32, u32)>,
}

fn kind_at(kind: LaneKind) -> usize {
    match kind {
        LaneKind::Cpu => 0,
        LaneKind::Gpu => 1,
    }
}

impl BuildInfo {
    fn new(id: BuildId) -> Self {
        Self {
            id,
            title: String::new(),
            jobs: 0,
            cpu_lanes: 0,
            gpu_lanes: 0,
            first_ns: u64::MAX,
            last_ns: 0,
            ran: 0,
            cached: 0,
            failed: 0,
            skipped: 0,
            busy_ns: [0; 2],
            kinds: BTreeMap::new(),
            slowest: Vec::new(),
            critical_ns: 0,
            durations: Vec::new(),
            needs: Vec::new(),
        }
    }

    pub fn ended(&self) -> u32 {
        self.ran + self.skipped
    }

    pub fn finished(&self) -> bool {
        self.jobs > 0 && self.ended() >= self.jobs
    }

    /// From its first event to the end of its last recorded job.
    pub fn wall_ns(&self) -> u64 {
        self.last_ns.saturating_sub(self.first_ns)
    }

    fn lanes(&self, kind: LaneKind) -> u32 {
        match kind {
            LaneKind::Cpu => self.cpu_lanes,
            LaneKind::Gpu => self.gpu_lanes,
        }
    }

    /// The share of its wall time that the lanes of `kind` were taken by it.
    pub fn utilisation(&self, kind: LaneKind) -> f64 {
        let available = u64::from(self.lanes(kind)).saturating_mul(self.wall_ns());
        if available == 0 {
            return 0.0;
        }
        self.busy_ns[kind_at(kind)] as f64 / available as f64
    }

    /// No schedule of these jobs on these lanes ends sooner: the longest chain
    /// of jobs, or the work of a kind of lane shared among all of them.
    pub fn shortest_ns(&self) -> u64 {
        [LaneKind::Cpu, LaneKind::Gpu]
            .into_iter()
            .map(|kind| self.busy_ns[kind_at(kind)] / u64::from(self.lanes(kind).max(1)))
            .fold(self.critical_ns, u64::max)
    }

    /// [`Self::shortest_ns`] as a share of the wall time: 1 is a schedule that
    /// could not have been shorter.
    pub fn efficiency(&self) -> f64 {
        match self.wall_ns() {
            0 => 0.0,
            wall => (self.shortest_ns() as f64 / wall as f64).min(1.0),
        }
    }

    fn add_slow(&mut self, job: JobRef) {
        let at = self
            .slowest
            .partition_point(|s| s.duration_ns >= job.duration_ns);
        if at < SLOWEST {
            self.slowest.insert(at, job);
            self.slowest.truncate(SLOWEST);
        }
    }

    fn chain(&mut self) {
        self.needs.sort_unstable();
        let mut chain = vec![0u64; self.durations.len()];
        let mut next = 0;
        // A job only waits for jobs before it, so one pass in id order sees
        // each chain it extends.
        for job in 0..chain.len() {
            let mut before = 0;
            while let Some(&(_, need)) = self.needs.get(next).filter(|n| n.0 as usize == job) {
                before = before.max(chain.get(need as usize).copied().unwrap_or(0));
                next += 1;
            }
            chain[job] = before + self.durations[job];
        }
        self.critical_ns = chain.into_iter().max().unwrap_or(0);
    }
}

/// What the recording says about one machine.
#[derive(Clone, Debug, Default)]
pub struct MachineStat {
    pub jobs: u32,
    pub failed: u32,
    pub busy_ns: u64,
    /// The lanes that ran a job.
    pub lanes: BTreeSet<(LaneKind, u32)>,
    pub last_ns: u64,
}

/// One log line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogLine {
    pub t_ns: u64,
    pub process: u32,
    pub job: String,
    pub text: String,
}

/// Where the log lines are, so a list reads only the ones it shows.
#[derive(Clone, Debug, Default)]
pub struct LogIndex {
    /// (track, process, chunk), in time order.
    chunks: Vec<(u32, u32, ChunkRef)>,
    /// The lines before each chunk.
    before: Vec<usize>,
    pub len: usize,
}

impl LogIndex {
    fn of(recording: &Recording) -> Self {
        let mut chunks = Vec::new();
        for (track, at) in recording.tracks.iter().enumerate() {
            let lane = &recording.lanes[at.lane as usize];
            if lane.thread_id == LOG_THREAD_ID {
                let all = &recording.index[track].raw.chunks;
                chunks.extend(all.iter().map(|&c| (track as u32, lane.process_id, c)));
            }
        }
        chunks.sort_by_key(|c| c.2.t_min);
        let mut len = 0;
        let before = chunks
            .iter()
            .map(|c| {
                let at = len;
                len += c.2.count as usize;
                at
            })
            .collect();
        Self {
            chunks,
            before,
            len,
        }
    }

    /// The `i`th line; `Err` names what to load first when it is not in
    /// memory.
    pub fn line(&self, recording: &Recording, i: usize) -> Option<Result<LogLine, Request>> {
        if i >= self.len {
            return None;
        }
        let at = self.before.partition_point(|&b| b <= i) - 1;
        let (track, process, chunk) = self.chunks[at];
        let Some(raw) = recording.cached_raw(chunk) else {
            return Some(Err(Request {
                track,
                level: None,
                chunk,
            }));
        };
        let row = raw.rows.get(i - self.before[at])?;
        Some(Ok(LogLine {
            t_ns: row.start_ns,
            process,
            job: recording.string(row.parent_name).to_owned(),
            text: raw.metadata_of(row).unwrap_or_default().to_owned(),
        }))
    }
}

/// The builds and jobs of a recording.
#[derive(Clone, Debug, Default)]
pub struct Model {
    /// Blocks before this place in the file have been taken in.
    read_to: u64,
    /// In the order they were first seen.
    pub builds: Vec<BuildInfo>,
    by_id: HashMap<BuildId, usize>,
    pub failures: Vec<Failure>,
    pub machines: BTreeMap<u32, MachineStat>,
    /// Scope ids of the jobs whose result was already there.
    pub cached: HashSet<u64>,
    /// Scope ids of the jobs that failed.
    pub failed: HashSet<u64>,
    /// When the failed jobs of each track began.
    pub failed_at: HashMap<u32, Vec<u64>>,
    pub log: LogIndex,
}

impl Model {
    pub fn build(&self, id: BuildId) -> Option<&BuildInfo> {
        self.builds.get(*self.by_id.get(&id)?)
    }

    fn build_at(&mut self, id: BuildId) -> usize {
        let builds = &mut self.builds;
        *self.by_id.entry(id).or_insert_with(|| {
            builds.push(BuildInfo::new(id));
            builds.len() - 1
        })
    }

    /// Take in what the recording holds and this model does not. `false` when
    /// cancelled, which leaves the model part-read.
    pub fn absorb(&mut self, recording: &Recording, progress: &Progress) -> io::Result<bool> {
        let read_to = self.read_to;
        let new = |track: usize| {
            recording.index[track]
                .raw
                .chunks
                .iter()
                .copied()
                .filter(move |c| c.offset >= read_to)
        };
        // Jobs are at depth 0 of their threads; steps are deeper.
        let tracks: Vec<usize> = (0..recording.tracks.len())
            .filter(|&t| recording.tracks[t].depth == 0)
            .collect();
        let total = tracks.iter().map(|&t| new(t).count() as u64).sum();
        progress.total.store(total, Ordering::Relaxed);
        progress.done.store(0, Ordering::Relaxed);
        let mut touched = HashSet::new();
        for track in tracks {
            let lane = &recording.lanes[recording.tracks[track].lane as usize];
            let (thread, process) = (lane.thread_id, lane.process_id);
            for chunk in new(track) {
                if progress.cancelled() {
                    return Ok(false);
                }
                self.read_to = self.read_to.max(chunk.offset + 1);
                progress.done.fetch_add(1, Ordering::Relaxed);
                if thread == LOG_THREAD_ID {
                    continue;
                }
                let raw = recording.raw_uncached(chunk)?;
                for row in &raw.rows {
                    let Some(metadata) = raw.metadata_of(row) else {
                        continue;
                    };
                    if thread == BUILD_THREAD_ID {
                        let Ok(record) = serde_json::from_str::<BuildRecord>(metadata) else {
                            continue;
                        };
                        let at = self.build_at(record.build);
                        let build = &mut self.builds[at];
                        build.title = recording.string(row.name).to_owned();
                        build.jobs = record.jobs;
                        build.cpu_lanes = record.cpu_lanes;
                        build.gpu_lanes = record.gpu_lanes;
                        build.first_ns = build.first_ns.min(row.start_ns);
                        build.last_ns = build.last_ns.max(row.start_ns);
                        continue;
                    }
                    let Ok(record) = serde_json::from_str::<JobRecord>(metadata) else {
                        continue;
                    };
                    let job = JobRef {
                        track: track as u32,
                        scope_id: row.scope_id,
                        start_ns: row.start_ns,
                        duration_ns: row.duration_ns,
                        name: row.name,
                        process,
                        lane: record::lane_of_thread(thread),
                    };
                    let at = self.build_at(record.build);
                    touched.insert(at);
                    self.add_job(at, job, record, thread == SKIPPED_THREAD_ID);
                }
            }
        }
        for at in touched {
            self.builds[at].chain();
        }
        self.log = LogIndex::of(recording);
        Ok(true)
    }

    fn add_job(&mut self, at: usize, job: JobRef, record: JobRecord, skipped: bool) {
        let build = &mut self.builds[at];
        build.first_ns = build.first_ns.min(job.start_ns);
        build.last_ns = build.last_ns.max(job.end_ns());
        let failure = |message: String| Failure {
            job,
            build: record.build,
            message,
            skipped,
        };
        if skipped {
            build.skipped += 1;
            if self.failures.len() < KEPT_FAILURES {
                self.failures.push(failure(String::new()));
            }
            return;
        }
        build.ran += 1;
        build.busy_ns[kind_at(record.lane)] += job.duration_ns;
        let kind = build.kinds.entry(record.kind.clone()).or_default();
        kind.jobs += 1;
        kind.busy_ns += job.duration_ns;
        build.add_slow(job);
        let id = record.job.0 as usize;
        if build.durations.len() <= id {
            build.durations.resize(id + 1, 0);
        }
        build.durations[id] = job.duration_ns;
        build
            .needs
            .extend(record.needs.iter().map(|n| (record.job.0, n.0)));
        let machine = self.machines.entry(job.process).or_default();
        machine.jobs += 1;
        machine.busy_ns += job.duration_ns;
        machine.last_ns = machine.last_ns.max(job.end_ns());
        machine.lanes.extend(job.lane);
        match &record.outcome {
            Outcome::Cached => {
                build.cached += 1;
                self.cached.insert(job.scope_id);
            }
            Outcome::Failed(why) => {
                build.failed += 1;
                machine.failed += 1;
                self.failed.insert(job.scope_id);
                self.failed_at
                    .entry(job.track)
                    .or_default()
                    .push(job.start_ns);
                if self.failures.len() < KEPT_FAILURES {
                    self.failures.push(failure(why.clone()));
                }
            }
            Outcome::Succeeded | Outcome::Skipped => {}
        }
    }
}

/// How busy the lanes were over a range.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Load {
    pub t0: u64,
    pub t1: u64,
    /// The mean number of lanes taken in each equal part of the range.
    pub buckets: Vec<f32>,
    /// The share of its lanes' time each machine's lanes were taken.
    pub machines: HashMap<u32, f32>,
    /// The lanes there are.
    pub lanes: usize,
}

/// The load of `[t0, t1]` in `n` parts, read at the level of detail one part
/// needs, so its cost follows `n` and the lanes, not the jobs. `None` when
/// cancelled.
pub fn load(
    recording: &Recording,
    t0: u64,
    t1: u64,
    n: usize,
    progress: &Progress,
) -> io::Result<Option<Load>> {
    let span = t1.saturating_sub(t0).max(1) as f64;
    let width = span / n.max(1) as f64;
    let mut buckets = vec![0.0f64; n.max(1)];
    // Busy time and lanes of each machine.
    let mut machines: HashMap<u32, (f64, u32)> = HashMap::new();
    let mut items = Vec::new();
    let mut missing = Vec::new();
    let mut lanes = 0;
    for (id, lane) in recording.lanes.iter().enumerate() {
        if record::lane_of_thread(lane.thread_id).is_none() {
            continue;
        }
        let Some(track) = recording.track(id as u32, 0) else {
            continue;
        };
        if progress.cancelled() {
            return Ok(None);
        }
        lanes += 1;
        let machine = machines.entry(lane.process_id).or_default();
        machine.1 += 1;
        items.clear();
        recording.visible(track, t0, t1, width, Fetch::Read, &mut items, &mut missing)?;
        for item in &items {
            let length = item.end_ns.saturating_sub(item.start_ns).max(1) as f64;
            // A merged run spreads its busy time over the whole of itself.
            let share = (item.busy_ns as f64 / length).min(1.0);
            let from = (item.start_ns.max(t0) - t0) as f64;
            let to = item.end_ns.min(t1).saturating_sub(t0) as f64;
            if to <= from {
                continue;
            }
            machine.0 += (to - from) * share;
            let last = buckets.len() - 1;
            let first = ((from / width) as usize).min(last);
            for (i, bucket) in buckets.iter_mut().enumerate().skip(first) {
                let start = i as f64 * width;
                if start >= to {
                    break;
                }
                *bucket += (to.min(start + width) - from.max(start)).max(0.0) * share;
            }
        }
    }
    Ok(Some(Load {
        t0,
        t1,
        buckets: buckets.into_iter().map(|b| (b / width) as f32).collect(),
        machines: machines
            .into_iter()
            .map(|(p, (busy, lanes))| (p, (busy / (span * f64::from(lanes.max(1)))) as f32))
            .collect(),
        lanes,
    }))
}

/// One job in full.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Details {
    pub title: String,
    pub record: Option<JobRecord>,
    /// (step name, duration).
    pub steps: Vec<(String, u64)>,
    /// (time, line), the first [`KEPT_LINES`].
    pub log: Vec<(u64, String)>,
    pub log_cut: bool,
}

pub fn details(recording: &Recording, job: JobRef) -> io::Result<Details> {
    let mut out = Details {
        title: recording.string(job.name).to_owned(),
        ..Default::default()
    };
    let (t0, t1) = (job.start_ns, job.end_ns());
    if let Some(found) = recording.span_by_id(job.track, job.scope_id, t0, t1)? {
        out.record = found
            .chunk
            .metadata_of(&found.row())
            .and_then(|m| serde_json::from_str(m).ok());
    }
    let lane = recording.tracks[job.track as usize].lane;
    if let Some(steps) = recording.track(lane, 1) {
        for step in recording.spans_starting_in(steps, t0, t1, KEPT_LINES)? {
            let row = step.row();
            if row.parent_scope_id == job.scope_id {
                let name = recording.string(row.name).to_owned();
                out.steps.push((name, row.duration_ns));
            }
        }
    }
    let log = LogIndex::of(recording);
    for &(_, process, chunk) in &log.chunks {
        if process != job.process || chunk.t_max < t0 || chunk.t_min > t1 {
            continue;
        }
        let raw = recording.raw(chunk)?;
        for row in &raw.rows {
            if row.parent_scope_id != job.scope_id {
                continue;
            }
            if out.log.len() == KEPT_LINES {
                out.log_cut = true;
                return Ok(out);
            }
            let text = raw.metadata_of(row).unwrap_or_default().to_owned();
            out.log.push((row.start_ns, text));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
