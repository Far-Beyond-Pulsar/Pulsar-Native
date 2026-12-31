//! The `assets/examples/long_road` sample, packaged and played headless to the
//! end: three levels that stream follow each other through their tunnels, the
//! player keeps their place in them, and after the win the road starts again.
//! At the gates the levels load across ticks and in real time, as in a window.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use installed_plugins as _;

use engine_backend::scene::{hierarchy_transform, SceneWorldExt, Transform};
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_events::builtin::{KeyDown, KeyUp};
use pulsar_game::standalone::{self, HeadlessHooks, HEADLESS_STEP};
use pulsar_game::tick::TickLoop;
use pulsar_traits::builtin::PLAYER_CHARACTER_ROLE;

use crate::common::blueprint_game::package_loose;
use crate::common::session::session;

/// The gate is in the middle of the tunnel at the end of a level.
const GATE: f64 = -350.0;
/// Where the green pad of the last level begins.
const PAD: f64 = -315.0;
const FORWARD: &str = "Keyboard.KeyW";
/// Ticks a place may take before the run is called stuck.
const BUDGET: u64 = 400;

const PLACES: [&str; 3] = [
    "scene/valley.level",
    "scene/canyon.level",
    "scene/ice.level",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    /// Just begun: the player stands in the tunnel.
    Arrives,
    /// The road is walked in strides, to see the cells come and go.
    OnTheRoad(u8),
    /// The key is held until the next level is there, or the match is won.
    WalksOn,
    Done,
}

struct Walk {
    place: usize,
    step: Step,
    ticks: u64,
    /// Where the player was in the tick before.
    last: [f64; 3],
    /// Since when nobody plays, while a level's objects are made.
    still: Option<Instant>,
    /// The longest time that the game stood still at a gate.
    stood_still: Duration,
}

fn at(game: &TickLoop) -> Option<[f64; 3]> {
    let pawn = game
        .scripts
        .as_ref()?
        .lock()
        .unwrap()
        .role_entity(PLAYER_CHARACTER_ROLE)?;
    let store = game.scene_store.read();
    let transform = store.world.get::<Transform>(pawn)?;
    Some(transform.load().position.map(f64::from))
}

fn stand(game: &TickLoop, z: f64) {
    let pawn = game
        .scripts
        .as_ref()
        .expect("scripting")
        .lock()
        .unwrap()
        .role_entity(PLAYER_CHARACTER_ROLE)
        .expect("a character");
    let store = game.scene_store.write();
    let transform = store.world.get::<Transform>(pawn).expect("a transform");
    let mut pose = transform.load();
    pose.position = [0.0, 1.0, z].map(|v| v as _);
    hierarchy_transform::set_world_transform(&store.world, pawn, pose);
}

fn has(game: &TickLoop, id: &str) -> bool {
    game.scene_store.read().world.entity_for(id).is_some()
}

fn forward() -> i64 {
    use installed_plugins::input_plugin::keys;
    match keys::catalog().get(FORWARD).expect("a known key").source {
        keys::Source::Keyboard(code) => code,
        other => panic!("not a keyboard key: {other:?}"),
    }
}

impl Walk {
    fn to(&mut self, step: Step) {
        self.step = step;
        self.ticks = 0;
    }

    fn play(&mut self, game: &mut TickLoop) {
        if self.step == Step::Done {
            return;
        }
        self.ticks += 1;
        let place = PLACES[self.place];
        assert!(self.ticks < BUDGET, "stuck in {place}: {:?}", self);
        if matches!(self.step, Step::Arrives | Step::WalksOn) {
            std::thread::sleep(HEADLESS_STEP);
        }
        let Some(here) = at(game) else {
            self.still.get_or_insert_with(Instant::now);
            return;
        };
        if let Some(since) = self.still.take() {
            self.stood_still = self.stood_still.max(since.elapsed());
        }
        // As the renderer does with each frame.
        game.scene_store.write().world.set_asset_focus(here);
        assert!(here[1] > 0.5, "the player fell in {place}: {here:?}");
        match self.step {
            // The key is still held from the level before.
            Step::Arrives => {
                if self.ticks == 1 {
                    assert!(here[2].abs() < 1.0, "in the middle of the tunnel: {here:?}");
                }
                if self.place > 0 && self.ticks == 20 {
                    assert!(here[2] < -0.5, "still walking: {here:?}");
                    game.publish_input(KeyUp { key: forward() });
                }
                if self.ticks == 40 {
                    assert!(has(game, "thing_0_0") && !has(game, "thing_14_0"));
                    self.next_stride(game, 0);
                }
            }
            Step::OnTheRoad(stride) => {
                if self.ticks < 40 {
                    return;
                }
                let row = usize::from(stride) * 5 + 2;
                assert!(has(game, &format!("ground_{row}_2")), "ground below");
                let (loaded, cells) = game.level_streaming().expect("it streams").cells();
                assert!(loaded < cells, "all {cells} cells are in");
                if stride < 2 {
                    self.next_stride(game, stride + 1);
                    return;
                }
                assert!(has(game, "thing_14_0"), "what is ahead has come");
                assert!(!has(game, "thing_0_0"), "what is behind has left");
                let last = self.place + 1 == PLACES.len();
                stand(game, if last { PAD + 5.0 } else { GATE + 2.0 });
                game.set_blocking_level_loads(false);
                game.publish_input(KeyDown { key: forward() });
                self.to(Step::WalksOn);
            }
            Step::WalksOn => {
                if self.place + 1 == PLACES.len() {
                    let scripts = game.scripts.as_ref().unwrap();
                    if scripts.lock().unwrap().match_result() == Some(true) {
                        game.publish_input(KeyUp { key: forward() });
                        self.to(Step::Done);
                    }
                } else if here[2] > GATE / 2.0 {
                    let past = GATE - self.last[2];
                    assert!((-1.0..4.0).contains(&past), "left {past} m past the gate");
                    self.place += 1;
                    self.to(Step::Arrives);
                    self.play(game);
                }
            }
            Step::Done => {}
        }
        self.last = here;
    }

    /// Stand on the third ground of the next five.
    fn next_stride(&mut self, game: &TickLoop, stride: u8) {
        stand(game, -35.0 - 20.0 * f64::from(stride * 5 + 2));
        self.to(Step::OnTheRoad(stride));
    }
}

impl std::fmt::Debug for Walk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?} at {:?}", self.step, self.last)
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
fn the_long_road_is_walked_through_three_levels() {
    let _one = session();
    let source = tempfile::tempdir().unwrap();
    copy(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/examples/long_road"),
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
    let walk = Arc::new(Mutex::new(Walk {
        place: 0,
        step: Step::Arrives,
        ticks: 0,
        last: [0.0; 3],
        still: None,
        stood_still: Duration::ZERO,
    }));
    let playing = Arc::clone(&walk);
    let report = standalone::run_headless_with(
        &mut game,
        &content,
        1500,
        HeadlessHooks {
            after_load: None,
            after_tick: Some(Box::new(move |game: &mut TickLoop, _| {
                installed_plugins::physics_plugin::wait_idle(game.session());
                playing.lock().unwrap().play(game);
            })),
        },
    )
    .expect("the headless run completes");
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    let walk = walk.lock().unwrap();
    assert_eq!(walk.step, Step::Done, "{walk:?}");
    println!("stood still for {:?} at a gate", walk.stood_still);
    assert_eq!(
        report.levels_loaded,
        [PLACES[0], PLACES[1], PLACES[2], PLACES[0]],
        "one after the other, and the first again after the win"
    );
}
