//! Somebody walks through snow in a game: it slows them down, and
//! their tracks are there again when the game is loaded.

use std::path::Path;

use installed_plugins as _;

use engine_backend::scene::SceneWorldExt;
use glam::DVec3;
use installed_plugins::loose_ground_plugin::loose_ground_component::marks::{Lies, Marks};
use installed_plugins::physics_plugin::wait_idle;
use installed_plugins::physics_plugin::CharacterControllerComponent;
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::{self, HeadlessHooks, HEADLESS_STEP};
use pulsar_game::tick::TickLoop;
use serde_json::json;

use crate::common::blueprint_game::{component, level, object, write};
use crate::common::session::session;

/// Metres a second it is told to walk.
const WALKS: f32 = 3.0;
const STARTS: u64 = 60;
const SAVED: u64 = 240;
const LOADED: u64 = 300;

/// A floor with 25 cm of snow, and somebody on it.
fn project(root: &Path) -> ContentRoot {
    write(
        &root.join("Pulsar.toml"),
        "[project]\nname = \"Tracks\"\nengine_version = \"nightly\"\n",
    );
    write(
        &root.join("Pulsar/project.json"),
        r#"{ "startup_level": "scene/a.level" }"#,
    );
    let mut hero = object("hero", 0.0);
    hero["transform"]["position"] = json!([0.0, 1.5, 0.0]);
    let components = json!({
        "floor": [
            component("ColliderComponent", json!({ "half_extents": [40.0, 0.5, 40.0] })),
            component("LooseGroundComponent", json!({ "depth": 0.25 })),
        ],
        "hero": [component("CharacterControllerComponent", json!({}))],
    });
    write(
        &root.join("scene/a.level"),
        &level(vec![object("floor", 0.0), hero], components, json!({})),
    );
    let content = ContentRoot::project(root);
    content.install();
    content
}

fn go(game: &mut TickLoop, speed: f32) {
    let mut store = game.scene_store.write();
    let walkers = store.world.query::<&CharacterControllerComponent>();
    let walkers: Vec<_> = walkers.map(|(walker, _)| walker).collect();
    for walker in walkers {
        let mut walker = store.world.get_mut::<CharacterControllerComponent>(walker);
        walker.as_mut().unwrap().desired_velocity = [speed, 0.0, 0.0];
    }
}

/// How far along the way it is.
fn along(game: &TickLoop) -> f64 {
    let store = game.scene_store.read();
    let hero = store.world.entity_for("hero").unwrap();
    let at = pulsar_scene_model::hierarchy_transform::world_transform_of(&store.world, hero);
    at.unwrap().position[0]
}

/// What lies along the way it goes, under the left foot.
fn track(game: &TickLoop) -> Vec<Option<Lies>> {
    let store = game.scene_store.read();
    let Some((_, marks)) = store.world.query::<&Marks>().next() else {
        return Vec::new();
    };
    (0..240)
        .map(|n| marks.at(DVec3::new(f64::from(n) * 0.025, 0.5, -0.1)))
        .collect()
}

#[test]
fn a_saved_game_has_the_tracks_of_who_waded_there() {
    let _session = session();
    let source = tempfile::tempdir().unwrap();
    let content = project(source.path());
    let saves = tempfile::tempdir().unwrap();
    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    game.set_save_dir(saves.path());
    let (mut went, mut before, mut after) = (Vec::new(), Vec::new(), Vec::new());
    let report = standalone::run_headless_with(
        &mut game,
        &content,
        LOADED + 30,
        HeadlessHooks {
            after_load: None,
            after_tick: Some(Box::new(|game: &mut TickLoop, frame| {
                wait_idle(game.session());
                // The ground is worked out beside the game, and gets the time a
                // frame takes in one.
                std::thread::sleep(HEADLESS_STEP);
                went.push(along(game));
                match frame {
                    STARTS => go(game, WALKS),
                    // Standing, it leaves no more tracks.
                    180 => go(game, 0.0),
                    SAVED => {
                        before = track(game);
                        game.save_game("tracks");
                    }
                    260 => go(game, -WALKS),
                    LOADED => game.load_game("tracks"),
                    _ if frame == LOADED + 25 => after = track(game),
                    _ => {}
                }
            })),
        },
    )
    .expect("the headless run completes");
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    let seconds = 60.0 * HEADLESS_STEP.as_secs_f64();
    let speed = (went[170] - went[110]) / seconds;
    println!("{speed:.2} m/s in snow, told {WALKS}");
    assert!((1.7..2.4).contains(&speed), "{speed} m/s");
    let prints = |track: &[Option<Lies>]| {
        let deep = track.iter().flatten().filter(|lies| lies.firmness > 0.2);
        deep.count()
    };
    assert!(prints(&before) > 20, "{} cells trodden", prints(&before));
    assert!(
        before == after,
        "{} then, {} now",
        prints(&before),
        prints(&after)
    );
}
