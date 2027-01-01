//! A project whose world two servers share, `west` with what is below x = 0 and
//! `east` with the rest.

use std::sync::{Arc, MutexGuard};
use std::time::Duration;

use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::net::Gateway;
use pulsar_game::standalone::HEADLESS_STEP;
use pulsar_game::tick::TickLoop;
use pulsar_game::zones::ZoneMap;
use serde_json::json;

use super::blueprint_game::write;
use super::session::session;

const SECRET: &str = "secret for this test";

fn new_game() -> TickLoop {
    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    game.enable_project_scripting().expect("scripting starts");
    game.set_session_kind(pulsar_world_registry::SessionKind::Headless);
    game.set_blocking_level_loads(true);
    game
}

/// The game of the server of `zone`.
fn server(root: &std::path::Path, map: &Arc<ZoneMap>, zone: &str, level: &str) -> TickLoop {
    let mut game = new_game();
    let store = root.join(format!("{zone}.world"));
    let known = game
        .keep_world(store.to_str().expect("a path"), Duration::from_secs(1))
        .expect("a store");
    let me = map.named(zone).expect("a zone of the map");
    game.serve_zone(Arc::clone(map), me, SECRET, None)
        .expect("listens");
    // One that was here before goes on with what its store has.
    if !(known && game.request_kept_world()) {
        game.request_level(level);
    }
    game.process_level_requests().expect("the level loads");
    game
}

fn free_address() -> String {
    let free = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    free.local_addr().expect("its address").to_string()
}

/// A project that two servers share.
pub struct Shared {
    folder: tempfile::TempDir,
    map: Arc<ZoneMap>,
    /// The level the servers begin with.
    level: &'static str,
    /// The project is the process's: one test at a time has one.
    _alone: MutexGuard<'static, ()>,
}

impl Shared {
    /// `write_level` writes `scene/a.level` into the project.
    pub fn new(write_level: impl FnOnce(&std::path::Path)) -> Self {
        Self::with_frames(json!({}), write_level)
    }

    /// With zones on moving frames too: `frames` of the map.
    pub fn with_frames(
        frames: serde_json::Value,
        write_level: impl FnOnce(&std::path::Path),
    ) -> Self {
        let map = json!({
            "zones": { "west": free_address(), "east": free_address() },
            "ground": { "x": 0.0, "below": "west", "above": "east" },
            "border": 20.0,
            "frames": frames,
        });
        Self::open(map, "scene/a.level", |root| {
            write(&root.join("Pulsar.toml"), "[project]\nname = \"t\"\n");
            write_level(root);
        })
    }

    /// The project `write_project` writes, divided as `map` says, starting
    /// with `level`. The zones listen on free ports of this machine instead of
    /// the ones the map names.
    pub fn open(
        mut map: serde_json::Value,
        level: &'static str,
        write_project: impl FnOnce(&std::path::Path),
    ) -> Self {
        // Who was cut off and why, beside a test that fails.
        let _ = tracing_subscriber::fmt()
            .with_env_filter("warn,pulsar_game::net=info,pulsar_game::zones=info")
            .with_test_writer()
            .try_init();
        let alone = session();
        let folder = tempfile::tempdir().expect("a folder");
        let root = folder.path();
        write_project(root);
        engine_state::EngineContext::new().set_global();
        engine_state::set_project_path(root.to_string_lossy().into_owned());
        engine_fs::virtual_fs::mount_project(root);
        pulsar_content::set_current(Some(ContentRoot::project(root)));
        for address in map["zones"].as_object_mut().expect("zones").values_mut() {
            *address = json!(free_address());
        }
        let map = Arc::new(ZoneMap::read(&map.to_string()).expect("a map"));
        Self {
            folder,
            map,
            level,
            _alone: alone,
        }
    }

    pub fn server(&self, zone: &str) -> TickLoop {
        server(self.folder.path(), &self.map, zone, self.level)
    }

    /// What players of the world connect to.
    pub fn gateway(&self) -> Gateway {
        let local = ([127, 0, 0, 1], 0).into();
        Gateway::open(1, &self.map, SECRET, local, None, None, Default::default()).expect("listens")
    }

    /// The game of a player who joins at `gateway`.
    pub fn player(&self, gateway: &Gateway) -> TickLoop {
        let mut game = new_game();
        let address = gateway.address().to_string();
        game.connect(&address, None).expect("connects");
        game
    }
}
