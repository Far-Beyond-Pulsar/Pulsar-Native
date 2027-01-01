//! Running a build's builder jobs on a Nebula cluster.
//!
//! [`run`] sends the builder jobs that depend on no closure as one cluster
//! build with the caller's [`BuildId`](nebula_proto::BuildId), tells their
//! events into the local build, and downloads their outputs. Every other job
//! runs here. Whenever the cluster cannot take or finish a job, the job runs
//! here too and the log says why.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use nebula_client::Keys;
use nebula_client::blocking::Client;
use nebula_proto::wire::{CheckAnswer, JobState, Requirements, Submission, Verdict};
use nebula_proto::{BuilderRef, EventKind, Graph, JobId, JobSpec, Outcome, SetInfo};

use crate::build::{Build, BuilderTask};
use crate::local::{Local, Remote, Report};

/// How often a cancellation is looked for.
const CANCEL_POLL: Duration = Duration::from_millis(100);

/// A client of `config`'s cluster. Fails when no coordinator leads in time.
pub fn connect(config: &crate::ClusterConfig) -> Result<Client, String> {
    let keys = Keys {
        submit: Some(
            config
                .submit_key
                .parse()
                .map_err(|why| format!("the submit key: {why}"))?,
        ),
        ..Keys::default()
    };
    Client::connect_with(config.coordinators.clone(), &keys, config.patience)
        .map_err(|e| e.to_string())
}

/// Whether the cluster would run a build that needs these builders. Blocks, and
/// must not be called from inside an asynchronous runtime.
pub fn check_build(
    config: &crate::ClusterConfig,
    builders: Vec<BuilderRef>,
    requirements: Vec<Requirements>,
) -> Result<CheckAnswer, String> {
    connect(config)?
        .check_build(builders, requirements)
        .map_err(|e| e.to_string())
}

/// The cluster's current plugin set. Blocks, as [`check_build`] does.
pub fn list_plugins(config: &crate::ClusterConfig) -> Result<SetInfo, String> {
    connect(config)?.plugins().map_err(|e| e.to_string())
}

/// Run `build`, its builder jobs on the cluster where it can.
pub(crate) fn run(local: &Local, config: &crate::ClusterConfig, build: Build<'_>) -> Report {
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
    config: &'p crate::ClusterConfig,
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

impl Plan<'_> {
    fn title(&self) -> String {
        match (&self.label, self.graph.jobs().first()) {
            (label, _) if !label.is_empty() => label.clone(),
            (_, Some(job)) => job.title.clone(),
            _ => "build".to_owned(),
        }
    }

    /// Say why the jobs that have not ended run here, and give them back.
    fn here<'a>(&self, sent: Vec<Sent<'a>>, remote: &Remote<'_, 'a>, why: &str) {
        let jobs: Vec<_> = sent
            .into_iter()
            .filter_map(|sent| Some((sent.job, sent.task?)))
            .collect();
        if jobs.is_empty() {
            return;
        }
        tracing::warn!(
            "the cluster cannot run `{}` ({why}); running {} job(s) on this machine",
            self.title(),
            jobs.len()
        );
        for (job, _) in &jobs {
            remote.event(
                *job,
                EventKind::Log(format!("running here, not on the cluster: {why}")),
                crate::local::now_ns(),
            );
        }
        remote.give_back(jobs);
    }

    fn run<'a>(&self, jobs: Vec<(JobId, BuilderTask<'a>)>, remote: &Remote<'_, 'a>) {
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
        let client = match connect(self.config) {
            Ok(client) => client,
            Err(why) => return self.here(sent, remote, &why),
        };
        match self.submit(&client, &mut sent) {
            Ok(()) => self.follow(&client, sent, remote),
            Err(why) => self.here(sent, remote, &why),
        }
    }

    fn submit(&self, client: &Client, sent: &mut [Sent<'_>]) -> Result<(), String> {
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
                    .ok_or("a job needs one that was not sent")?;
                away.needs.push(JobId(at as u32));
            }
            graph.add(away).map_err(|e| e.to_string())?;
            requirements.push(self.requirements[entry.job.0 as usize].clone());
            builders.push(BuilderRef {
                id: spec.kind.clone(),
                version: spec.version,
            });
        }
        let answer = client
            .check_build(builders, requirements.clone())
            .map_err(|e| e.to_string())?;
        match &answer.verdict {
            Verdict::WillNot(reasons) => {
                return Err(format!("it would not run: {}", reasons.join("; ")));
            }
            Verdict::Slowly(reasons) => tracing::info!("the cluster is short: {reasons:?}"),
            Verdict::WillRun => {}
        }
        let mut inputs = Vec::new();
        for entry in sent.iter_mut() {
            let task = entry.task.as_mut().ok_or("a job without its work")?;
            let input = task.input.bytes()?.to_vec();
            inputs.push(
                client
                    .upload(input)
                    .map_err(|e| format!("uploading an input: {e}"))?,
            );
        }
        client
            .submit(&Submission {
                build: self.id,
                label: self.title(),
                graph,
                inputs,
                requirements,
            })
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn follow<'a>(&self, client: &Client, mut sent: Vec<Sent<'a>>, remote: &Remote<'_, 'a>) {
        let over = AtomicBool::new(false);
        let failed = std::thread::scope(|scope| {
            if let Some(cancelled) = self.cancelled {
                let over = &over;
                scope.spawn(move || {
                    while !over.load(Ordering::Acquire) {
                        if cancelled() {
                            if let Err(e) = client.cancel(self.id) {
                                tracing::warn!("the cluster build was not cancelled: {e}");
                            }
                            return;
                        }
                        std::thread::sleep(CANCEL_POLL);
                    }
                });
            }
            let failed = self.tell(client, &mut sent, remote);
            over.store(true, Ordering::Release);
            failed
        });
        if let Err(why) = failed {
            let _ = client.cancel(self.id);
            self.here(sent, remote, &why);
            return;
        }
        // A job the cluster never told the end of, or whose output could not
        // be fetched.
        self.here(sent, remote, "its result could not be fetched");
    }

    /// Tell the build's events until it ends, taking each job's output.
    fn tell<'a>(
        &self,
        client: &Client,
        sent: &mut [Sent<'a>],
        remote: &Remote<'_, 'a>,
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
                EventKind::Finished(outcome) => {
                    entry.task = None;
                    remote.finish(job, outcome, None);
                }
            }
        }
        Ok(())
    }
}
