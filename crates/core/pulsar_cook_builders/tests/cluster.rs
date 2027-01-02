//! The same on a cluster: a coordinator and an agent in this process.

mod support;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine_fs::{FsProvider as _, LocalFsProvider};
use nebula_agent::{Builtin, BuiltinJob};
use nebula_coordinator::Coordinator;
use nebula_net::{Key, Keys};
use pulsar_content::PackSettings;
use pulsar_cook_builders::COMPRESS;
use pulsar_nebula::proto::{BuildId, BuilderRef, Event, EventKind, Graph, LaneKind, Outcome};
use pulsar_nebula::{ClusterConfig, JobContext, Observer, Resources};

use support::{content, same_set, small};

struct Compress;

impl Builtin for Compress {
    fn builder(&self) -> BuilderRef {
        COMPRESS.reference()
    }

    fn lane(&self) -> LaneKind {
        COMPRESS.lane
    }

    fn run(&self, job: BuiltinJob<'_>) -> Result<(), String> {
        let disk = LocalFsProvider::new();
        let input = disk.read_file(job.input).map_err(|e| e.to_string())?;
        let lines = Mutex::new(Vec::new());
        let log = |line| lines.lock().unwrap().push(line);
        let context = JobContext::new(&|_| {}, &log, &[]);
        let made = (COMPRESS.build)(&context, &Resources::default(), &input)?;
        for line in lines.into_inner().unwrap() {
            (job.log)(&line);
        }
        disk.write_file(job.output, &made)
            .map_err(|e| e.to_string())
    }
}

/// Where each shard job ran and how it ended.
#[derive(Default)]
struct Seen(Mutex<Vec<u32>>, Mutex<Vec<Outcome>>);

impl Observer for Seen {
    fn event(&self, _: BuildId, graph: &Graph, event: &Event) {
        if graph.jobs()[event.job.0 as usize].version == 0 {
            return;
        }
        match &event.kind {
            EventKind::Started { machine, .. } => self.0.lock().unwrap().push(machine.0),
            EventKind::Finished(outcome) => self.1.lock().unwrap().push(outcome.clone()),
            _ => {}
        }
    }
}

static CONFIG: Mutex<Option<ClusterConfig>> = Mutex::new(None);

#[test]
fn the_shards_of_a_cluster_write_the_set_that_one_job_writes() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let keys = Keys {
        cluster: Some(Key::generate()),
        submit: Some(Key::generate()),
        admin: Some(Key::generate()),
    };
    let (coordinator, address) = runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let peers = BTreeMap::from([(1, address.clone())]);
        let data = dir.path().join("coordinator");
        let config = nebula_coordinator::Config::new(1, peers, data, keys.clone());
        (Coordinator::start(config, listener).await.unwrap(), address)
    });
    let mut agent = nebula_agent::Config::new(
        "test-agent".into(),
        vec![address.clone()],
        keys.clone(),
        dir.path().join("agent"),
    );
    agent.blob_listen = "127.0.0.1:0".into();
    agent.cpu_lanes = 4;
    agent.gpus = Vec::new();
    agent.min_free_memory = 0;
    agent.builtins = vec![Arc::new(Compress)];
    let stop = Arc::new(tokio::sync::Notify::new());
    let stopped = stop.clone();
    runtime.spawn(async move {
        nebula_agent::run(agent, async move { stopped.notified().await })
            .await
            .unwrap();
    });
    let submit = keys.submit.unwrap().to_hex();
    let config = ClusterConfig::parse(&address, &submit).unwrap();
    *CONFIG.lock().unwrap() = Some(config.clone());
    pulsar_nebula::set_cluster_source(|| CONFIG.lock().unwrap().clone());
    let client = pulsar_nebula::cluster::connect(&config).unwrap();
    assert!((0..200).any(|_| {
        std::thread::sleep(Duration::from_millis(100));
        client.cluster().unwrap().agents.iter().any(|a| a.alive)
    }));
    let seen = Arc::new(Seen::default());
    pulsar_nebula::local().observe(seen.clone());

    let files = content(2);
    same_set(&files, small(PackSettings::SHIPPING), 128 * 1024);
    let first = seen.1.lock().unwrap().len();
    assert!(first > 5, "{first} shards");
    assert!(seen.0.lock().unwrap().iter().all(|machine| *machine != 0));
    assert!(
        seen.1
            .lock()
            .unwrap()
            .iter()
            .all(|o| *o == Outcome::Succeeded)
    );

    // The cluster has made every one of these shards already.
    same_set(&files, small(PackSettings::SHIPPING), 128 * 1024);
    let ended = seen.1.lock().unwrap();
    assert_eq!(ended.len(), 2 * first);
    assert!(
        ended[first..].iter().all(|o| *o == Outcome::Cached),
        "{ended:?}"
    );
    drop(ended);

    stop.notify_one();
    runtime.block_on(coordinator.shutdown());
}
