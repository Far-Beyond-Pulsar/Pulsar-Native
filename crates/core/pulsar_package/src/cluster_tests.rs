//! Cooking textures and packing on a cluster, through this crate's own steps.
//!
//! By default the cluster is three coordinators and an agent in this process,
//! which runs the engine's cook builders as built-ins, and the leader is stopped
//! while the textures cook. With `PULSAR_TEST_CLUSTER=1` the cluster that
//! `NEBULA_COORDINATORS` and `NEBULA_SUBMIT_KEY` name is used instead, whose
//! agents run the builders in a builder host.
//!
//! The shared libraries must be of the same package selection as the test, so
//! run `cargo build` with these arguments first, then `cargo test` with them
//! and `cluster_tests`:
//!
//! `-p pulsar_package -p scenedb_impl -p scenedb_api -p wgpui_dylib
//! -p ui_dylib -p reflection_dylib -p profiling_impl -p pulsar_workspace_hack
//! --no-default-features --features pulsar_package/cluster,scenedb_impl/gpu
//! --lib`

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine_fs::virtual_fs;
use helio_textures::cooked_texture::TextureUse;
use helio_textures::shipped_textures::{plan, Prepared, ShippedImage};
use nebula_agent::{Builtin, BuiltinJob};
use nebula_coordinator::Coordinator;
use nebula_net::{Key, Keys};
use pulsar_content::{ContentKey, PackSettings, PakSet};
use pulsar_nebula::proto::{BuildId, BuilderRef, Event, EventKind, Graph, LaneKind};
use pulsar_nebula::{Builder, ClusterConfig, JobContext, Observer, Resources};

use crate::content::textures::{make_here, make_textures};
use crate::pack_job;
use crate::shipped::{Content, ShippedFile};

/// A cook builder as an agent's built-in.
struct Engine(&'static Builder);

impl Builtin for Engine {
    fn builder(&self) -> BuilderRef {
        BuilderRef {
            id: self.0.id.into(),
            version: self.0.version,
        }
    }

    fn lane(&self) -> LaneKind {
        self.0.lane
    }

    fn run(&self, job: BuiltinJob<'_>) -> Result<(), String> {
        let input = virtual_fs::read_file(job.input).map_err(|e| e.to_string())?;
        (job.log)(self.0.id);
        let context = JobContext::new(&|_| {}, &|_| {}, &[]);
        let made = (self.0.build)(&context, &Resources::default(), &input)?;
        virtual_fs::write_file(job.output, &made).map_err(|e| e.to_string())
    }
}

/// The builds seen, and the machine that started each of their builder jobs.
/// Other tests of this process package on the same executor at the same time:
/// their jobs are closures, which no builder runs.
#[derive(Default)]
struct Seen(Mutex<Vec<(BuildId, u32)>>);

impl Observer for Seen {
    fn event(&self, build: BuildId, graph: &Graph, event: &Event) {
        let builder = graph.jobs()[event.job.0 as usize].version != 0;
        match event.kind {
            EventKind::Started { machine, .. } if builder => {
                self.0.lock().unwrap().push((build, machine.0));
            }
            _ => {}
        }
    }
}

impl Seen {
    fn machines(&self) -> Vec<u32> {
        self.0.lock().unwrap().iter().map(|(_, m)| *m).collect()
    }
}

struct Swarm {
    runtime: tokio::runtime::Runtime,
    coordinators: Vec<Option<Coordinator>>,
    stop_agent: Arc<tokio::sync::Notify>,
    _dir: tempfile::TempDir,
}

static CONFIG: Mutex<Option<ClusterConfig>> = Mutex::new(None);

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
    agent.gpus = Vec::new();
    agent.min_free_memory = 0;
    agent.builtins = vec![
        Arc::new(Engine(&pulsar_cook_builders::TEXTURE)),
        Arc::new(Engine(&pulsar_cook_builders::COMPRESS)),
    ];
    let stop_agent = Arc::new(tokio::sync::Notify::new());
    let stop = stop_agent.clone();
    runtime.spawn(async move {
        nebula_agent::run(agent, async move { stop.notified().await })
            .await
            .unwrap();
    });
    let submit = keys.submit.unwrap().to_hex();
    let config = ClusterConfig::parse(&addresses.join(","), &submit).unwrap();
    let swarm = Swarm {
        runtime,
        coordinators,
        stop_agent,
        _dir: dir,
    };
    (swarm, config)
}

fn wait_for_agent(config: &ClusterConfig) {
    let client = pulsar_nebula::cluster::connect(config).unwrap();
    for _ in 0..200 {
        if client.cluster().unwrap().agents.iter().any(|a| a.alive) {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("no agent is alive");
}

/// Colour textures of `count` noisy images, the same ones for one `salt`.
fn textures(dir: &Path, count: u32, side: u32, salt: u32) -> Vec<(String, Prepared)> {
    let mut wanted = Vec::new();
    for at in 0..count {
        let path = dir.join(format!("image{at}.png"));
        image::RgbaImage::from_fn(side, side, |x, y| {
            let n =
                (x.wrapping_mul(73) ^ y.wrapping_mul(179) ^ (at + salt).wrapping_mul(283)) % 251;
            image::Rgba([n as u8, (x % 256) as u8, (y % 256) as u8, 255])
        })
        .save(&path)
        .unwrap();
        let image = ShippedImage {
            id: format!("assets/image{at}.png"),
            len: virtual_fs::metadata(&path).unwrap().size,
        };
        let files = plan(&path, &image, &[TextureUse::Color], &Default::default()).unwrap();
        let first = files.into_iter().next().expect("a file to make");
        wanted.push((image.id, first));
    }
    wanted
}

fn number(name: &str, default: u32) -> u32 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

#[test]
fn a_cook_and_a_pack_run_on_the_cluster() {
    let external = std::env::var_os("PULSAR_TEST_CLUSTER").is_some();
    let (mut swarm, config) = if external {
        (
            None,
            ClusterConfig::from_env().expect("a cluster in the environment"),
        )
    } else {
        let (swarm, config) = swarm();
        (Some(swarm), config)
    };
    *CONFIG.lock().unwrap() = Some(config.clone());
    pulsar_nebula::set_cluster_source(|| CONFIG.lock().unwrap().clone());
    wait_for_agent(&config);
    let seen = Arc::new(Seen::default());
    pulsar_nebula::local().observe(seen.clone());

    // Textures, with the in-process leader stopped after the first one starts.
    let dir = tempfile::tempdir().unwrap();
    // A salt of this run, so that the cluster has made none of them before.
    let salt = std::process::id();
    let wanted = textures(
        dir.path(),
        number("PULSAR_TEST_TEXTURES", 8),
        number("PULSAR_TEST_TEXTURE_SIDE", 256),
        salt,
    );
    let over = AtomicBool::new(false);
    let cooked = std::thread::scope(|scope| {
        if let Some(swarm) = swarm.as_mut() {
            scope.spawn(|| {
                while !over.load(Ordering::Acquire) && seen.machines().is_empty() {
                    std::thread::sleep(Duration::from_millis(5));
                }
                let leader = swarm
                    .coordinators
                    .iter()
                    .position(|c| c.as_ref().is_some_and(Coordinator::is_leader))
                    .expect("a leader");
                let coordinator = swarm.coordinators[leader].take().unwrap();
                swarm.runtime.block_on(coordinator.shutdown());
            });
        }
        let cooked = make_textures(&wanted, &|| false).unwrap();
        over.store(true, Ordering::Release);
        cooked
    });
    assert!(
        seen.machines().iter().all(|m| *m != 0),
        "a texture was made here: {:?}",
        seen.machines()
    );
    let here = make_here(&wanted, &|| false).unwrap();
    let mut content = Content::new();
    for (((id, file), cooked), here) in wanted.iter().zip(cooked).zip(here) {
        let cooked = cooked.unwrap_or_else(|e| panic!("{id}: {e}"));
        let here = here.unwrap_or_else(|e| panic!("{id}: {e}"));
        assert_eq!(cooked.hash, here.hash, "{id} differs on the cluster");
        content.insert(format!("assets/.textures/{}", file.name), cooked);
    }
    content.insert(
        "assets/note.txt".into(),
        ShippedFile::held(format!("run {salt}").into_bytes()),
    );

    // The pack.
    let before = seen.machines().len();
    let out = tempfile::tempdir().unwrap();
    let key = ContentKey([7; 32]);
    let report = match pack_job::on_cluster(out.path(), &content, key, PackSettings::DEV, &|| false)
    {
        Ok(report) => report,
        Err(pack_job::Failed::Write(why)) => panic!("{why}"),
        Err(_) => panic!("the pack did not run"),
    };
    assert!(seen.machines()[before..].iter().all(|m| *m != 0));
    assert_eq!(report.entries, content.len());
    let set = PakSet::open(out.path(), key).unwrap();
    for (path, file) in &content {
        assert_eq!(set.read(path).unwrap(), &*file.load().unwrap(), "{path}");
    }

    // The same content packed here is the same set, byte for byte.
    let local = tempfile::tempdir().unwrap();
    assert!(pack_job::here(
        &crate::units::open(),
        local.path(),
        &content,
        key,
        PackSettings::DEV,
        &mut |_| {},
        &|| false
    )
    .is_ok());
    for entry in virtual_fs::list_dir(local.path()).unwrap() {
        assert_eq!(
            virtual_fs::read_file(&out.path().join(&entry.name)).unwrap(),
            virtual_fs::read_file(&local.path().join(&entry.name)).unwrap(),
            "{}",
            entry.name
        );
    }

    if let Some(mut swarm) = swarm {
        assert!(swarm.coordinators.iter().any(Option::is_none));
        swarm.stop_agent.notify_one();
        for coordinator in swarm.coordinators.iter_mut().filter_map(Option::take) {
            swarm.runtime.block_on(coordinator.shutdown());
        }
    }
}
