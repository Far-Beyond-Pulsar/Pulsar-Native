//! Running a build's builder jobs on a Nebula cluster.
//!
//! [`run`] sends the builder jobs that depend on no closure as one cluster
//! build with the caller's [`BuildId`](nebula_proto::BuildId), tells their
//! events into the local build, and downloads their outputs. Every other job
//! runs here. A job that the [`BuildPolicy`] keeps on this machine runs here
//! too, and so does one that the cluster cannot take or finish, unless the
//! policy has it fail. The job's log says why.

use std::collections::HashSet;
use std::net::{TcpStream, ToSocketAddrs as _};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use nebula_client::Keys;
use nebula_client::blocking::Client;
use nebula_proto::wire::{JobState, Requirements, Submission, Verdict};
use nebula_proto::{BuilderRef, EventKind, Graph, JobId, JobSpec, Outcome};
use parking_lot::Mutex;

use crate::build::{Build, BuilderTask};
use crate::local::{Local, Remote, Report};
use crate::{BuildPolicy, ClusterConfig, Fallback};

mod monitor;

pub use monitor::Monitor;

/// How often a cancellation is looked for.
const CANCEL_POLL: Duration = Duration::from_millis(100);

/// The pause after the first failed connect or submit; each further one is twice
/// as long, up to [`LONGEST_PAUSE`]. An election takes seconds, and so does a
/// port of this machine to become free again.
const PAUSE: Duration = Duration::from_secs(1);
const LONGEST_PAUSE: Duration = Duration::from_secs(10);

/// How long the coordinators are asked for a connection.
const ANSWER: Duration = Duration::from_secs(3);

/// How long one address of it has, before the next is asked.
const ONE_ANSWER: Duration = Duration::from_millis(700);

/// How long the cluster is not asked again after no try reached it: the jobs
/// of one build would each wait as long to find out the same.
const UNREACHABLE: Duration = Duration::from_secs(120);

/// How a job ends that was given up before it ran.
const CANCELLED: &str = "cancelled";

/// What an attempt to send a build failed on.
enum Refusal {
    /// Another try may do.
    Passing(String),
    /// The answer will not change.
    Final(String),
}

impl From<nebula_client::Error> for Refusal {
    fn from(error: nebula_client::Error) -> Self {
        use nebula_client::Error;
        let why = error.to_string();
        match error {
            Error::Denied | Error::MissingKey(_) => Self::Final(why),
            Error::Refused(answer) if !answer.mismatches.is_empty() => Self::Final(why),
            _ => Self::Passing(why),
        }
    }
}

/// Try `what` up to `tries` times, until it does or its answer is final.
fn retry<T>(
    tries: u32,
    cancelled: &dyn Fn() -> bool,
    mut what: impl FnMut() -> Result<T, Refusal>,
) -> Result<T, String> {
    let mut left = tries.max(1);
    let mut pause = PAUSE;
    loop {
        if cancelled() {
            return Err(CANCELLED.to_owned());
        }
        let why = match what() {
            Ok(done) => return Ok(done),
            Err(Refusal::Final(why)) => return Err(why),
            Err(Refusal::Passing(why)) => why,
        };
        left -= 1;
        if left == 0 {
            return Err(why);
        }
        tracing::info!("the build cluster did not take it ({why}); trying again in {pause:?}");
        let until = Instant::now() + pause;
        while Instant::now() < until && !cancelled() {
            std::thread::sleep(CANCEL_POLL);
        }
        pause = (pause * 2).min(LONGEST_PAUSE);
    }
}

/// The connection that the builds of this process share, or why there is none.
/// A client for each build would leave a few ports waiting every time, and a
/// cook of many assets would run out of them.
struct Connection {
    config: ClusterConfig,
    client: Result<Arc<Client>, (Instant, String)>,
}

static CONNECTION: Mutex<Option<Connection>> = Mutex::new(None);

/// Whether any coordinator takes a connection. Connecting a client waits much
/// longer, for an election, which is wasted on a cluster that is switched off.
fn answers(config: &ClusterConfig, cancelled: &dyn Fn() -> bool) -> Result<(), String> {
    let until = Instant::now() + ANSWER;
    while Instant::now() < until {
        for address in &config.coordinators {
            if cancelled() {
                return Err(CANCELLED.to_owned());
            }
            let mut addresses = address.to_socket_addrs().into_iter().flatten();
            if addresses.any(|at| TcpStream::connect_timeout(&at, ONE_ANSWER).is_ok()) {
                return Ok(());
            }
        }
        std::thread::sleep(CANCEL_POLL);
    }
    Err(format!(
        "no coordinator answers at {}",
        config.coordinators.join(", ")
    ))
}

/// The shared client of `config`'s cluster, made when there is none yet. Builds
/// that ask meanwhile wait for the same attempt.
fn shared(config: &ClusterConfig, cancelled: &dyn Fn() -> bool) -> Result<Arc<Client>, String> {
    let mut connection = loop {
        if let Some(connection) = CONNECTION.try_lock_for(CANCEL_POLL) {
            break connection;
        }
        if cancelled() {
            return Err(CANCELLED.to_owned());
        }
    };
    if let Some(known) = connection.as_ref().filter(|known| known.config == *config) {
        match &known.client {
            Ok(client) => return Ok(client.clone()),
            Err((at, why)) if at.elapsed() < UNREACHABLE => return Err(why.clone()),
            Err(_) => {}
        }
    }
    // Connecting waits for a leader by itself, so one try is enough.
    let made = answers(config, cancelled)
        .and_then(|()| connect(config))
        .map(Arc::new);
    if made.is_ok() || !cancelled() {
        *connection = Some(Connection {
            config: config.clone(),
            client: made.clone().map_err(|why| (Instant::now(), why)),
        });
    }
    made
}

/// Connect anew for the next build: `client`'s cluster went away.
fn forget(client: &Arc<Client>) {
    let mut connection = CONNECTION.lock();
    let same = |known: &Connection| matches!(&known.client, Ok(c) if Arc::ptr_eq(c, client));
    if connection.as_ref().is_some_and(same) {
        *connection = None;
    }
}

/// Ask a cluster again that could not be reached a moment ago.
pub(crate) fn forget_failure() {
    // Held only while somebody connects, which is asking again.
    if let Some(mut connection) = CONNECTION.try_lock()
        && connection
            .as_ref()
            .is_some_and(|known| known.client.is_err())
    {
        *connection = None;
    }
}

/// The keys a client of `config`'s cluster has.
fn keys(config: &ClusterConfig) -> Result<Keys, String> {
    Ok(Keys {
        submit: Some(
            config
                .submit_key
                .parse()
                .map_err(|why| format!("the submit key: {why}"))?,
        ),
        ..Keys::default()
    })
}

/// A client of `config`'s cluster. Fails when no coordinator leads in time.
pub fn connect(config: &ClusterConfig) -> Result<Client, String> {
    Client::connect_with(config.coordinators.clone(), &keys(config)?, config.patience)
        .map_err(|e| e.to_string())
}

/// The CPU lanes of the agents that `policy` lets work, or why they are not
/// known.
pub(crate) fn cpu_lanes(config: &ClusterConfig, policy: &BuildPolicy) -> Result<u32, String> {
    let client = shared(config, &|| false)?;
    let machines = policy.submission();
    let status = client.cluster().map_err(|e| e.to_string())?;
    Ok(status
        .agents
        .iter()
        .filter(|agent| agent.alive && !agent.paused && machines.allows(&agent.name))
        .map(|agent| agent.cpu_lanes)
        .sum())
}

/// Run `build`, its builder jobs on the cluster where `policy` and the cluster
/// let it.
pub(crate) fn run(
    local: &Local,
    config: Option<&ClusterConfig>,
    policy: BuildPolicy,
    build: Build<'_>,
) -> Report {
    let graph = build.graph.clone();
    let requirements = build.requirements.clone();
    let label = build.label.clone();
    let cancelled = build.cancelled;
    let id = build.id;
    local.run_split(
        build,
        Some(Box::new(move |jobs, remote| {
            let plan = Plan {
                config,
                policy,
                graph: &graph,
                requirements: &requirements,
                label,
                cancelled,
                id,
            };
            plan.run(jobs, remote);
        })),
    )
}

struct Plan<'p> {
    config: Option<&'p ClusterConfig>,
    policy: BuildPolicy,
    graph: &'p Graph,
    requirements: &'p [Requirements],
    label: String,
    cancelled: Option<&'p (dyn Fn() -> bool + Sync)>,
    id: nebula_proto::BuildId,
}

/// A job on its way to the cluster. `task` is taken when the job has ended or
/// was given back.
struct Sent<'a> {
    job: JobId,
    task: Option<BuilderTask<'a>>,
}

/// Which of a build's jobs run, as its events tell it.
struct Lanes {
    running: HashSet<JobId>,
    /// When the last one ended, or the build was sent.
    idle_since: Instant,
}

/// What the thread that follows a build shares with the one that watches it.
struct Watch {
    lanes: Mutex<Lanes>,
    /// No agent took a job in time, and the build was cancelled for it.
    gave_up: AtomicBool,
}

impl Plan<'_> {
    fn cancelled(&self) -> bool {
        self.cancelled.is_some_and(|cancelled| cancelled())
    }

    fn title(&self) -> String {
        match (&self.label, self.graph.jobs().first()) {
            (label, _) if !label.is_empty() => label.clone(),
            (_, Some(job)) => job.title.clone(),
            _ => "build".to_owned(),
        }
    }

    /// Say why jobs run here, and give them back.
    fn keep<'a>(&self, jobs: Vec<(JobId, BuilderTask<'a>)>, remote: &Remote<'_, 'a>, why: &str) {
        for (job, _) in &jobs {
            remote.event(
                *job,
                EventKind::Log(format!("Kept on this PC: {why}")),
                crate::local::now_ns(),
            );
        }
        remote.give_back(jobs);
    }

    /// The cluster does not do the jobs that have not ended: run them here, or
    /// fail them where the policy says so.
    fn here<'a>(&self, sent: Vec<Sent<'a>>, remote: &Remote<'_, 'a>, why: &str) {
        let jobs: Vec<_> = sent
            .into_iter()
            .filter_map(|sent| Some((sent.job, sent.task?)))
            .collect();
        if jobs.is_empty() {
            return;
        }
        let failure = if self.cancelled() {
            CANCELLED.to_owned()
        } else if self.policy.fallback == Fallback::Fail {
            format!(
                "the build cluster did not do this job ({why}), and the build configuration \
                 does not let it run on this PC instead"
            )
        } else {
            tracing::warn!(
                "the cluster cannot run `{}` ({why}); running {} job(s) on this machine",
                self.title(),
                jobs.len()
            );
            return self.keep(jobs, remote, why);
        };
        for (job, _) in jobs {
            remote.finish(job, Outcome::Failed(failure.clone()), None);
        }
    }

    /// Give back what the policy keeps here, with the jobs that read its
    /// outputs, and return the rest.
    fn divide<'a>(
        &self,
        jobs: Vec<(JobId, BuilderTask<'a>)>,
        remote: &Remote<'_, 'a>,
    ) -> Vec<(JobId, BuilderTask<'a>)> {
        let mut kept = HashSet::new();
        let (mut by_policy, mut after_kept, mut away) = (Vec::new(), Vec::new(), Vec::new());
        // A job comes after those it needs.
        for (job, task) in jobs {
            let spec = &self.graph.jobs()[job.0 as usize];
            let list = if !self.policy.sends(&spec.kind) {
                &mut by_policy
            } else if spec.needs.iter().any(|need| kept.contains(need)) {
                &mut after_kept
            } else {
                away.push((job, task));
                continue;
            };
            kept.insert(job);
            list.push((job, task));
        }
        self.keep(by_policy, remote, "the build configuration says so");
        self.keep(after_kept, remote, "it needs a job that runs here");
        away
    }

    fn run<'a>(&self, jobs: Vec<(JobId, BuilderTask<'a>)>, remote: &Remote<'_, 'a>) {
        let jobs = self.divide(jobs, remote);
        let needed: HashSet<JobId> = jobs
            .iter()
            .flat_map(|(job, _)| self.graph.jobs()[job.0 as usize].needs.iter().copied())
            .collect();
        let mut sent = Vec::new();
        for (job, mut task) in jobs {
            let input = match task.input.bytes() {
                Ok(input) => input,
                Err(why) => {
                    remote.finish(job, Outcome::Failed(why), None);
                    continue;
                }
            };
            // A stored output needs no cluster. One that another job reads is
            // sent all the same, since that job reads it there.
            if !needed.contains(&job)
                && self.graph.jobs()[job.0 as usize].needs.is_empty()
                && let Some(store) = task.store
                && let Some(found) = store.read(&task.builder.key(input))
            {
                remote.finish(job, Outcome::Cached, Some((found, task.output)));
                continue;
            }
            sent.push(Sent {
                job,
                task: Some(task),
            });
        }
        if sent.is_empty() {
            return;
        }
        let Some(config) = self.config else {
            let why = "no build cluster is set up in Editor Settings > Build Cluster";
            return self.here(sent, remote, why);
        };
        let cancelled = || self.cancelled();
        let client = match shared(config, &cancelled) {
            Ok(client) => client,
            Err(why) => return self.here(sent, remote, &why),
        };
        match retry(self.policy.tries, &cancelled, || {
            self.submit(&client, &mut sent)
        }) {
            Ok(()) => self.follow(&client, sent, remote),
            Err(why) => {
                forget(&client);
                self.here(sent, remote, &why);
            }
        }
    }

    fn submit(&self, client: &Client, sent: &mut [Sent<'_>]) -> Result<(), Refusal> {
        let mut graph = Graph::new();
        let mut requirements = Vec::new();
        let mut builders = Vec::new();
        for entry in sent.iter() {
            let spec = &self.graph.jobs()[entry.job.0 as usize];
            let mut away = JobSpec::new(spec.title.clone(), spec.kind.clone(), spec.lane);
            away.version = spec.version;
            away.expected_ms = spec.expected_ms;
            for need in &spec.needs {
                let at = sent
                    .iter()
                    .position(|other| other.job == *need)
                    .ok_or_else(|| Refusal::Final("a job needs one that was not sent".into()))?;
                away.needs.push(JobId(at as u32));
            }
            graph.add(away).map_err(|e| Refusal::Final(e.to_string()))?;
            requirements.push(self.requirements[entry.job.0 as usize].clone());
            builders.push(BuilderRef {
                id: spec.kind.clone(),
                version: spec.version,
            });
        }
        let answer = client.check_build(builders, requirements.clone())?;
        match &answer.verdict {
            Verdict::WillNot(reasons) => {
                let why = format!("it would not run: {}", reasons.join("; "));
                // Agents take a moment to join a new leader. A builder that is
                // missing stays so.
                return Err(if answer.mismatches.is_empty() {
                    Refusal::Passing(why)
                } else {
                    Refusal::Final(why)
                });
            }
            Verdict::Slowly(reasons) => tracing::info!("the cluster is short: {reasons:?}"),
            Verdict::WillRun => {}
        }
        let mut inputs = Vec::new();
        for entry in sent.iter_mut() {
            let Some(task) = entry.task.as_mut() else {
                return Err(Refusal::Final("a job without its work".into()));
            };
            let input = task.input.bytes().map_err(Refusal::Final)?.to_vec();
            inputs.push(
                client
                    .upload(input)
                    .map_err(|e| Refusal::Passing(format!("uploading an input: {e}")))?,
            );
        }
        client.submit(&Submission {
            build: self.id,
            label: self.title(),
            graph,
            inputs,
            requirements,
            policy: self.policy.submission(),
        })?;
        Ok(())
    }

    /// Until the other end of `over` is dropped: cancel the build when the
    /// caller does, or when no agent ran any of it for as long as the policy
    /// waits.
    fn watch(&self, client: &Client, watch: &Watch, over: &Receiver<()>) {
        let wait = Duration::from_secs(u64::from(self.policy.wait_minutes) * 60);
        while over.recv_timeout(CANCEL_POLL) == Err(RecvTimeoutError::Timeout) {
            let cancelled = self.cancelled();
            let waited = {
                let lanes = watch.lanes.lock();
                lanes.running.is_empty() && lanes.idle_since.elapsed() >= wait
            };
            if cancelled || waited {
                watch.gave_up.store(!cancelled, Ordering::Release);
                if let Err(e) = client.cancel(self.id) {
                    tracing::warn!("the cluster build was not cancelled: {e}");
                }
                return;
            }
        }
    }

    fn follow<'a>(&self, client: &Arc<Client>, mut sent: Vec<Sent<'a>>, remote: &Remote<'_, 'a>) {
        let watch = Watch {
            lanes: Mutex::new(Lanes {
                running: HashSet::new(),
                idle_since: Instant::now(),
            }),
            gave_up: AtomicBool::new(false),
        };
        let told = std::thread::scope(|scope| {
            let (_over, ended) = channel();
            let watch = &watch;
            scope.spawn(move || self.watch(client, watch, &ended));
            self.tell(client, &mut sent, remote, watch)
        });
        let why = match told {
            Err(why) => {
                let _ = client.cancel(self.id);
                forget(client);
                why
            }
            Ok(()) if watch.gave_up.load(Ordering::Acquire) => format!(
                "no agent was free for {} minute(s)",
                self.policy.wait_minutes
            ),
            // A job the cluster never told the end of, or whose output could
            // not be fetched.
            Ok(()) => "its result could not be fetched".to_owned(),
        };
        self.here(sent, remote, &why);
    }

    /// Tell the build's events until it ends, taking each job's output.
    fn tell<'a>(
        &self,
        client: &Client,
        sent: &mut [Sent<'a>],
        remote: &Remote<'_, 'a>,
        watch: &Watch,
    ) -> Result<(), String> {
        let mut machines: Vec<String> = Vec::new();
        for event in client.follow(self.id) {
            let event = event.map_err(|e| e.to_string())?;
            let Some(entry) = sent.get_mut(event.job.0 as usize) else {
                continue;
            };
            let job = entry.job;
            if entry.task.is_none() {
                continue;
            }
            match &event.kind {
                EventKind::Started { .. } => {
                    watch.lanes.lock().running.insert(job);
                }
                EventKind::Finished(_) => {
                    let mut lanes = watch.lanes.lock();
                    lanes.running.remove(&job);
                    lanes.idle_since = Instant::now();
                }
                EventKind::Step(_) | EventKind::Log(_) => {}
            }
            match event.kind {
                EventKind::Started {
                    machine,
                    lane,
                    index,
                } => {
                    let at = machine.0 as usize;
                    if at >= machines.len() {
                        machines = client.status(self.id).map_err(|e| e.to_string())?.machines;
                    }
                    let name = machines
                        .get(at)
                        .map_or_else(|| format!("cluster machine {at}"), Clone::clone);
                    let started = EventKind::Started {
                        machine: crate::machines::id_of(&name),
                        lane,
                        index,
                    };
                    remote.event(job, started, event.at_ns);
                }
                kind @ (EventKind::Step(_) | EventKind::Log(_)) => {
                    remote.event(job, kind, event.at_ns);
                }
                EventKind::Finished(outcome) if outcome.is_success() => {
                    let status = client.status(self.id).map_err(|e| e.to_string())?;
                    let Some(JobState::Done {
                        output: Some(blob), ..
                    }) = status.jobs.get(event.job.0 as usize)
                    else {
                        continue;
                    };
                    let bytes = match client.download(*blob) {
                        Ok(bytes) => bytes,
                        Err(e) => {
                            tracing::warn!("an output was not downloaded: {e}");
                            continue;
                        }
                    };
                    let Some(mut task) = entry.task.take() else {
                        continue;
                    };
                    if let Some(store) = task.store
                        && self.graph.jobs()[job.0 as usize].needs.is_empty()
                        && let Ok(input) = task.input.bytes()
                        && let Err(e) = store.write(&task.builder.key(input), &bytes)
                    {
                        tracing::warn!("an output was not stored: {e}");
                    }
                    remote.finish(job, outcome, Some((bytes, task.output)));
                }
                // Cancelled for want of an agent: `follow` says what is next.
                EventKind::Finished(_) if watch.gave_up.load(Ordering::Acquire) => {}
                EventKind::Finished(outcome) => {
                    entry.task = None;
                    remote.finish(job, outcome, None);
                }
            }
        }
        Ok(())
    }
}
