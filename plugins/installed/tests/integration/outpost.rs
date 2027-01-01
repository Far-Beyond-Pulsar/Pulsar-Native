//! The `assets/examples/outpost` sample, packaged and played headless to the
//! end: voxel ground holds the player and a falling crate, a guard walks about
//! on it, three beacons ring and count, and F1 makes the player a spectator.

use std::path::Path;
use std::sync::{Arc, Mutex};

use installed_plugins as _;
use installed_plugins::audio_plugin::audio_component::system;

use engine_backend::scene::{hierarchy_transform, SceneWorldExt, Transform};
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_events::builtin::{KeyDown, KeyUp};
use pulsar_game::standalone::{self, HeadlessHooks, HEADLESS_STEP};
use pulsar_game::tick::TickLoop;
use pulsar_traits::builtin::PLAYER_CHARACTER_ROLE;

use crate::common::blueprint_game::package_loose;
use crate::common::session::session;

const BEACONS: [[f64; 2]; 3] = [[0.0, 4.0], [-7.0, -3.0], [6.0, -8.0]];
/// The F1 key (`pulsar_events::keycodes`).
const SPECTATE_KEY: i64 = 159;

#[derive(Default)]
struct Run {
    tick: u64,
    guard_start: Option<[f64; 3]>,
    guard_went: f64,
    crate_height: f64,
    player_height: f64,
    loudest: usize,
    spectated: bool,
    looked_back: bool,
    won: bool,
}

fn position(game: &TickLoop, id: &str) -> Option<[f64; 3]> {
    let store = game.scene_store.read();
    let object = store.world.entity_for(id)?;
    let transform = store.world.get::<Transform>(object)?;
    Some(transform.load().position.map(f64::from))
}

impl Run {
    fn play(&mut self, game: &mut TickLoop) {
        self.tick += 1;
        let pawn = game
            .scripts
            .as_ref()
            .and_then(|s| s.lock().unwrap().role_entity(PLAYER_CHARACTER_ROLE));
        let Some(pawn) = pawn else { return };
        if let Some(at) = position(game, "guard") {
            let start = *self.guard_start.get_or_insert(at);
            let went = (at[0] - start[0]).hypot(at[2] - start[2]);
            self.guard_went = self.guard_went.max(went);
        }
        if let Some(at) = position(game, "crate") {
            self.crate_height = at[1];
        }
        let playing = system::stats(game.session().scope()).map_or(0, |stats| stats.playing);
        self.loudest = self.loudest.max(playing);
        if game
            .scripts
            .as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .match_result()
            == Some(true)
        {
            self.won = true;
        }
        // Stand a while, then go to one beacon after another.
        if let Some(to) = match self.tick {
            240 => Some(BEACONS[0]),
            300 => Some(BEACONS[1]),
            360 => Some(BEACONS[2]),
            _ => None,
        } {
            let store = game.scene_store.write();
            let mut pose = store.world.get::<Transform>(pawn).unwrap().load();
            self.player_height = pose.position[1];
            pose.position[0] = to[0] as _;
            pose.position[2] = to[1] as _;
            hierarchy_transform::set_world_transform(&store.world, pawn, pose);
        }
        if self.tick == 420 || self.tick == 450 {
            game.publish_input(KeyDown { key: SPECTATE_KEY });
            game.publish_input(KeyUp { key: SPECTATE_KEY });
        }
        if self.tick == 440 {
            self.spectated = game.control().is_spectating();
        }
        if self.tick == 470 {
            self.looked_back = !game.control().is_spectating();
        }
    }
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            // Not what an editor session left behind.
            if entry.file_name() != "target" {
                copy(&entry.path(), &target);
            }
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

#[test]
fn outpost_is_played_to_the_end() {
    let _one = session();
    let source = tempfile::tempdir().unwrap();
    copy(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/examples/outpost"),
        source.path(),
    );
    let out = tempfile::tempdir().unwrap();
    package_loose(source.path(), out.path());
    let content = ContentRoot::open(out.path().join("Content")).unwrap();
    content.install();

    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    game.enable_project_scripting().expect("scripting starts");
    let saves = tempfile::tempdir().unwrap();
    game.set_save_dir(saves.path());
    let run = Arc::new(Mutex::new(Run::default()));
    let playing = Arc::clone(&run);
    let report = standalone::run_headless_with(
        &mut game,
        &content,
        480,
        HeadlessHooks {
            after_load: None,
            after_tick: Some(Box::new(move |game: &mut TickLoop, _| {
                installed_plugins::physics_plugin::wait_idle(game.session());
                // The voxel ground and the navmesh are made on worker threads.
                std::thread::sleep(std::time::Duration::from_millis(8));
                playing.lock().unwrap().play(game);
            })),
        },
    )
    .expect("the headless run completes");
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    let run = run.lock().unwrap();
    assert!(run.guard_went > 0.5, "the guard walked {}", run.guard_went);
    assert!(
        (0.3..0.8).contains(&run.crate_height),
        "the crate rests on the ground: {}",
        run.crate_height
    );
    assert!(
        (0.6..1.3).contains(&run.player_height),
        "the player stands on the ground: {}",
        run.player_height
    );
    assert!(run.loudest > 0, "a beacon rang");
    assert!(run.won, "three beacons are lit");
    assert!(run.spectated && run.looked_back, "F1 and F1 again");
}

/// The engine's primitives are 200 units across, so a level scales them down.
/// Left at a scale of one they bury the camera and shade the whole ground
/// black (#4000).
#[test]
fn the_outposts_primitives_are_a_few_metres_at_most() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets/examples/outpost/scene/default.level");
    let level: serde_json::Value =
        serde_json::from_slice(&std::fs::read(path).expect("the level")).expect("json");
    for object in level["objects"].as_array().expect("objects") {
        let id = object["id"].as_str().expect("an id");
        let is_primitive = level["components"][id]
            .as_array()
            .into_iter()
            .flatten()
            .any(|component| {
                let mesh = component["data"]["mesh_asset"].as_str();
                mesh.is_some_and(|mesh| mesh.starts_with("meshes/primitives/"))
            });
        if is_primitive {
            for scale in object["transform"]["scale"].as_array().expect("a scale") {
                let metres = scale.as_f64().expect("a number") * 200.0;
                assert!(metres <= 5.0, "{id} is {metres} m across");
            }
        }
    }
}

/// The edit viewport previews the widget's defaults, so they say what Play
/// shows before a beacon is lit.
#[test]
fn the_outposts_hud_previews_what_play_shows() {
    let hud = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/examples/outpost");
    let hud = std::fs::read_to_string(hud.join("ui/HUD.widget")).unwrap();
    let hud: serde_json::Value = serde_json::from_str(&hud).unwrap();
    let default = |name: &str| {
        let parameters = hud["parameters"].as_array().unwrap();
        let parameter = parameters.iter().find(|p| p["name"] == name);
        parameter.unwrap()["default"].as_str().unwrap().to_owned()
    };
    assert_eq!(default("Coins"), "Beacons 0 / 3");
    assert_eq!(default("Lives"), "");
}
