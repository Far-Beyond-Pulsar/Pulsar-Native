//! `pulsar_nebula::run` against a real cluster: three coordinators and an
//! agent, in this process. The agent runs the test's builders as built-ins, in
//! place of a builder host.

#![expect(clippy::disallowed_methods)]

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nebula_agent::{Builtin, BuiltinJob};
use nebula_coordinator::Coordinator;
use nebula_net::{Key, Keys};
use pulsar_nebula::proto::wire::Gpu;
use pulsar_nebula::proto::{
    BuildId, BuilderRef, Event, EventKind, Graph, JobSpec, LaneKind, Outcome,
};
use pulsar_nebula::{
    Build, BuildPolicy, Builder, BuilderJob, ClusterConfig, Fallback, Input, JobContext, Observer,
    Place, Resources, Status, StepPlace, set_policy,
};

/// The input twice over, then what the needed jobs made.
fn twice(input: &[u8], needed: &[Vec<u8>]) -> Vec<u8> {
    let mut out = input.repeat(2);
    needed.iter().for_each(|n| out.extend_from_slice(n));
    out
}

fn build_twice(job: &JobContext<'_>, _: &Resources, input: &[u8]) -> Result<Vec<u8>, String> {
    let needed: Vec<Vec<u8>> = job.needed().iter().map(|n| n.to_vec()).collect();
    Ok(twice(input, &needed))
}

pulsar_nebula::inventory::submit! {
    Builder {
        origin: "engine:pulsar_nebula",
        id: "test.twice",
        version: 1,
        lane: LaneKind::Cpu,
        build: build_twice,
    }
}

pulsar_nebula::inventory::submit! {
    Builder {
        origin: "engine:pulsar_nebula",
        id: "pack.twice",
        version: 1,
        lane: LaneKind::Cpu,
        build: build_twice,
    }
}

/// The agent's side of one of the builders: slow, so that a coordinator can be stopped
/// while it runs.
struct Twice(&'static str);

impl Builtin for Twice {
    fn builder(&self) -> BuilderRef {
        BuilderRef {
            id: self.0.into(),
            version: 1,
        }
    }

    fn lane(&self) -> LaneKind {
        LaneKind::Cpu
    }

    fn run(&self, job: BuiltinJob<'_>) -> Result<(), String> {
        let read = |path: &std::path::Path| std::fs::read(path).map_err(|e| e.to_string());
        let input = read(job.input)?;
        let needed = job
            .needed
            .iter()
            .map(|p| read(p))
            .collect::<Result<Vec<_>, _>>()?;
        (job.log)("on the agent");
        std::thread::sleep(Duration::from_millis(1500));
        std::fs::write(job.output, twice(&input, &needed)).map_err(|e| e.to_string())
    }
}

#[derive(Default)]
struct Seen {
    events: Mutex<Vec<(BuildId, Event)>>,
}

impl Seen {
    fn of(&self, build: BuildId) -> Vec<Event> {
        let events = self.events.lock().unwrap();
        events
            .iter()
            .filter(|(b, _)| *b == build)
            .map(|(_, e)| e.clone())
            .collect()
    }
}

impl Observer for Seen {
    fn event(&self, build: BuildId, _: &Graph, event: &Event) {
        self.events.lock().unwrap().push((build, event.clone()));
    }
}

static CONFIG: Mutex<Option<ClusterConfig>> = Mutex::new(None);

fn configured() -> Option<ClusterConfig> {
    CONFIG.lock().unwrap().clone()
}

struct Swarm {
    runtime: tokio::runtime::Runtime,
    coordinators: Vec<Option<Coordinator>>,
    stop_agent: Arc<tokio::sync::Notify>,
    _dir: tempfile::TempDir,
}

fn swarm() -> (Swarm, ClusterConfig) {
    let dir = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let keys = Keys {
        cluster: Some(Key::generate()),
        submit: Some(Key::generate()),
        admin: Some(Key::generate()),
    };
    let (coordinators, addresses) = runtime.block_on(async {
        let mut listeners = Vec::new();
        let mut peers = BTreeMap::new();
        for id in 1..=3u64 {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            peers.insert(id, listener.local_addr().unwrap().to_string());
            listeners.push((id, listener));
        }
        let mut coordinators = Vec::new();
        for (id, listener) in listeners {
            let data = dir.path().join(format!("coordinator-{id}"));
            let config = nebula_coordinator::Config::new(id, peers.clone(), data, keys.clone());
            coordinators.push(Some(Coordinator::start(config, listener).await.unwrap()));
        }
        (coordinators, peers.into_values().collect::<Vec<_>>())
    });
    let mut agent = nebula_agent::Config::new(
        "test-agent".into(),
        addresses.clone(),
        keys.clone(),
        dir.path().join("agent"),
    );
    agent.blob_listen = "127.0.0.1:0".into();
    agent.cpu_lanes = 2;
    agent.gpus = Vec::<Gpu>::new();
    agent.min_free_memory = 0;
    agent.builtins = vec![Arc::new(Twice("test.twice")), Arc::new(Twice("pack.twice"))];
    let stop_agent = Arc::new(tokio::sync::Notify::new());
    let stop = stop_agent.clone();
    runtime.spawn(async move {
        nebula_agent::run(agent, async move { stop.notified().await })
            .await
            .unwrap();
    });
    let mut config =
        ClusterConfig::parse(&addresses.join(","), &keys.submit.unwrap().to_hex()).unwrap();
    config.patience = Duration::from_secs(20);
    (
        Swarm {
            runtime,
            coordinators,
            stop_agent,
            _dir: dir,
        },
        config,
    )
}

/// Wait until the agent is connected.
fn wait_for_agent(config: &ClusterConfig) {
    let client = pulsar_nebula::cluster::connect(config).unwrap();
    for _ in 0..200 {
        if client.cluster().unwrap().agents.iter().any(|a| a.alive) {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("the agent never joined");
}

fn stop_leader(swarm: &mut Swarm) {
    let leader = swarm
        .coordinators
        .iter()
        .position(|c| c.as_ref().is_some_and(Coordinator::is_leader))
        .expect("a leader");
    let coordinator = swarm.coordinators[leader].take().unwrap();
    swarm.runtime.block_on(coordinator.shutdown());
}

struct Run {
    outcomes: Vec<Outcome>,
    first: Option<Vec<u8>>,
    second: Option<Vec<u8>>,
    joined: Option<Vec<u8>>,
    local: Option<Vec<u8>>,
}

/// Two builder jobs, a third that reads their outputs and a closure after it.
fn run(id: BuildId, salt: &str, midway: impl FnOnce() + Send, seen: &Arc<Seen>) -> Run {
    let builder = Builder::find("test.twice").unwrap();
    let (mut first, mut second, mut joined, mut local) = (None, None, None, None);
    let mut build = Build::new(id).label("test");
    let mut add = |name: &str, needs: &[_], output| {
        build
            .builder_job(
                BuilderJob {
                    title: name.into(),
                    builder,
                    input: Input::from(format!("{name}{salt};").into_bytes()),
                    store: None,
                    resources: Resources::default(),
                    output,
                },
                needs,
            )
            .unwrap()
    };
    let a = add("a", &[], &mut first);
    let b = add("b", &[], &mut second);
    let c = add("c", &[a, b], &mut joined);
    build
        .job(
            JobSpec::new("here", "test", LaneKind::Cpu).after(c),
            |job| {
                local = job.needed().first().map(|n| n.to_vec());
                Ok(Status::Done)
            },
        )
        .unwrap();
    let over = AtomicBool::new(false);
    let report = std::thread::scope(|scope| {
        scope.spawn(|| {
            while !over.load(Ordering::Acquire) {
                let running = seen
                    .of(id)
                    .iter()
                    .any(|e| matches!(e.kind, EventKind::Log(_)));
                if running {
                    midway();
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let report = pulsar_nebula::run(build);
        over.store(true, Ordering::Release);
        report
    });
    Run {
        outcomes: report.outcomes,
        first,
        second,
        joined,
        // The closure needs only a builder job, whose output it is given.
        local: local.clone(),
    }
}

fn check(run: &Run, salt: &str) {
    assert!(
        run.outcomes.iter().all(Outcome::is_success),
        "{:?}",
        run.outcomes
    );
    let a = twice(format!("a{salt};").as_bytes(), &[]);
    let b = twice(format!("b{salt};").as_bytes(), &[]);
    let c = twice(format!("c{salt};").as_bytes(), &[a.clone(), b.clone()]);
    assert_eq!(run.first.as_deref(), Some(a.as_slice()));
    assert_eq!(run.second.as_deref(), Some(b.as_slice()));
    assert_eq!(run.joined.as_deref(), Some(c.as_slice()));
    assert_eq!(run.local.as_deref(), Some(c.as_slice()));
}

/// The machines that started the build's jobs, in job order.
fn machines(seen: &Seen, id: BuildId) -> Vec<(u32, u32)> {
    let mut started: Vec<(u32, u32)> = seen
        .of(id)
        .iter()
        .filter_map(|e| match e.kind {
            EventKind::Started { machine, .. } => Some((e.job.0, machine.0)),
            _ => None,
        })
        .collect();
    started.sort_unstable();
    started.dedup();
    started
}

/// The jobs of a build that say why they stayed here, in job order.
fn kept(seen: &Seen, id: BuildId) -> Vec<(u32, String)> {
    let mut kept: Vec<(u32, String)> = seen
        .of(id)
        .into_iter()
        .filter_map(|e| match e.kind {
            EventKind::Log(line) => {
                Some((e.job.0, line.strip_prefix("Kept on this PC: ")?.to_owned()))
            }
            _ => None,
        })
        .collect();
    kept.sort();
    kept
}

/// A build of one job of each of `builders`, which need nothing.
fn each(id: BuildId, builders: &[&str], cancelled: bool) -> Vec<Outcome> {
    let mut outputs = vec![None; builders.len()];
    let cancelled = || cancelled;
    let mut build = Build::new(id).label("each");
    build.cancel_when(&cancelled);
    for (name, output) in builders.iter().zip(&mut outputs) {
        build
            .builder_job(
                BuilderJob {
                    title: (*name).into(),
                    builder: Builder::find(name).unwrap(),
                    input: Input::from(format!("{id:?}{name}").into_bytes()),
                    store: None,
                    resources: Resources::default(),
                    output,
                },
                &[],
            )
            .unwrap();
    }
    pulsar_nebula::run(build).outcomes
}

/// What the policy keeps here runs here and says so, while the cluster is up.
fn policies_choose_the_machine(seen: &Arc<Seen>) {
    let policy = BuildPolicy {
        place: Place::ThisPc,
        ..BuildPolicy::default()
    };
    let id = BuildId::new();
    {
        let _policy = set_policy(policy);
        check(&run(id, "-here", || {}, seen), "-here");
    }
    assert!(machines(seen, id).iter().all(|(_, m)| *m == 0));
    let why = "the build configuration says so".to_owned();
    assert_eq!(
        kept(seen, id),
        [(0, why.clone()), (1, why.clone()), (2, why.clone())]
    );

    let policy = BuildPolicy {
        place: Place::Mixed,
        pack: StepPlace::ThisPc,
        ..BuildPolicy::default()
    };
    let id = BuildId::new();
    {
        let _policy = set_policy(policy);
        let outcomes = each(id, &["test.twice", "pack.twice"], false);
        assert!(outcomes.iter().all(Outcome::is_success), "{outcomes:?}");
    }
    let started = machines(seen, id);
    assert!(
        started[0].1 != 0 && started[1].1 == 0,
        "the cook went and the pack stayed: {started:?}"
    );
    assert_eq!(kept(seen, id), [(1, why)]);

    // With both lanes of the agent taken, a build that does not wait runs here.
    let busy = BuildId::new();
    std::thread::scope(|scope| {
        scope.spawn(|| each(busy, &["test.twice", "pack.twice"], false));
        while machines(seen, busy).len() < 2 {
            std::thread::sleep(Duration::from_millis(10));
        }
        let _policy = set_policy(BuildPolicy {
            wait_minutes: 0,
            ..BuildPolicy::default()
        });
        let id = BuildId::new();
        let outcomes = each(id, &["test.twice"], false);
        assert!(outcomes.iter().all(Outcome::is_success), "{outcomes:?}");
        assert_eq!(machines(seen, id), [(0, 0)]);
        assert_eq!(
            kept(seen, id),
            [(0, "no agent was free for 0 minute(s)".to_owned())]
        );
    });
}

/// Without a cluster to run them, jobs that must not run here fail.
fn a_policy_can_fail_instead(seen: &Arc<Seen>, why: &str) {
    let _policy = set_policy(BuildPolicy {
        fallback: Fallback::Fail,
        ..BuildPolicy::default()
    });
    let id = BuildId::new();
    let outcomes = each(id, &["test.twice"], false);
    let [Outcome::Failed(reason)] = outcomes.as_slice() else {
        panic!("{outcomes:?}");
    };
    assert!(
        reason.contains("does not let it run on this PC") && reason.contains(why),
        "{reason}"
    );
    assert!(machines(seen, id).is_empty(), "nothing started");
}

#[test]
fn builds_run_on_the_cluster_survive_its_leader_and_fall_back_without_it() {
    let seen = Arc::new(Seen::default());
    pulsar_nebula::local().observe(seen.clone());
    let (mut swarm, mut config) = swarm();
    *CONFIG.lock().unwrap() = Some(config.clone());
    pulsar_nebula::set_cluster_source(configured);
    wait_for_agent(&config);

    // On the cluster, with the leader stopped while the jobs run.
    let id = BuildId::new();
    let done = run(id, "-one", || stop_leader(&mut swarm), &seen);
    check(&done, "-one");
    let started = machines(&seen, id);
    assert!(
        started
            .iter()
            .filter(|(job, _)| *job < 3)
            .all(|(_, m)| *m != 0),
        "a builder job ran here: {started:?}"
    );
    assert!(
        started.contains(&(3, 0)),
        "the closure ran here: {started:?}"
    );
    let machine = pulsar_nebula::proto::MachineId(started[0].1);
    assert_eq!(
        pulsar_nebula::machine_name(machine).as_deref(),
        Some("test-agent")
    );
    assert!(
        swarm.coordinators.iter().any(Option::is_none),
        "the leader was stopped"
    );

    policies_choose_the_machine(&seen);

    // With no cluster left, the same build runs here.
    swarm.stop_agent.notify_one();
    for coordinator in swarm.coordinators.iter_mut().filter_map(Option::take) {
        swarm.runtime.block_on(coordinator.shutdown());
    }
    // A changed configuration takes a new connection.
    config.patience = Duration::from_secs(1);
    *CONFIG.lock().unwrap() = Some(config);
    let id = BuildId::new();
    let done = run(id, "-two", || {}, &seen);
    check(&done, "-two");
    assert_eq!(kept(&seen, id).len(), 3, "each job says why");
    assert!(
        machines(&seen, id).iter().all(|(_, m)| *m == 0),
        "nothing is left to run it elsewhere"
    );

    a_policy_can_fail_instead(&seen, "");
    // A cancelled build asks nobody and runs nowhere.
    let start = Instant::now();
    let outcomes = each(BuildId::new(), &["test.twice"], true);
    assert_eq!(outcomes, [Outcome::Failed("cancelled".into())]);
    assert!(start.elapsed() < Duration::from_secs(1));
    *CONFIG.lock().unwrap() = None;
    a_policy_can_fail_instead(&seen, "no build cluster is set up");
}
