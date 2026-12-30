use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use pulsar_content::ContentRoot;
use pulsar_scenedb::{AssetId, AssetPayload, AssetView, SceneStore};
use pulsar_script_vm::{Host, Type, Value};
use pulsar_traits::builtin::GAME_INSTANCE_TRAIT_ID;

use super::*;
use crate::scripting::test_fixtures::{driver_over, names, write_role_class};

/// A level of 40 plain objects.
fn plain_level() -> String {
    let objects: Vec<_> = (0..40)
        .map(|n| {
            serde_json::json!({
                "id": format!("o{n}"), "name": "Object", "object_type": "Empty",
                "transform": {
                    "position": [0.0, 0.0, 0.0],
                    "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0]
                },
                "visible": true, "locked": false, "props": {},
            })
        })
        .collect();
    serde_json::json!({
        "version": "2.3", "objects": objects, "components": {}, "metadata": {},
    })
    .to_string()
}

/// A game on a project with the levels `a` and `b`, that loads as little as it
/// can in each tick, behind a loading screen.
fn slow_game(project: &std::path::Path) -> TickLoop {
    for name in ["a", "b"] {
        std::fs::write(project.join(format!("{name}.level")), plain_level()).unwrap();
    }
    pulsar_content::set_current(Some(ContentRoot::project(project)));
    let mut game = TickLoop::new(crate::TickMode::default(), 0);
    game.set_loading_screen(true);
    game.levels.is_slow = true;
    game
}

fn screen(game: &TickLoop) -> Option<LoadingScreen> {
    presentation::get(&game.scene_store.read().world)?.loading()
}

/// Tick until no level is on its way; what `see` finds after each tick before.
fn play_until_loaded<T>(game: &mut TickLoop, mut see: impl FnMut(&TickLoop) -> T) -> Vec<T> {
    let started = std::time::Instant::now();
    let mut seen = Vec::new();
    loop {
        game.tick_once();
        if !game.level_load_pending() {
            return seen;
        }
        seen.push(see(game));
        assert!(started.elapsed().as_secs() < 30, "the level never came");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn rises(progress: &[f32]) -> bool {
    progress.windows(2).all(|pair| pair[0] <= pair[1])
}

/// The first level is covered from the request on, the next one once the level
/// before it is gone; scripts read the progress all along.
#[test]
fn a_level_loads_behind_a_loading_screen() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let before = pulsar_content::current();
    let project = tempfile::tempdir().unwrap();
    let mut game = slow_game(project.path());
    let runtime = crate::scripting::new_runtime();
    let native = |game: &TickLoop, name: &str| {
        let mut store = game.scene_store.write();
        let mut host = Host::new(&mut store.world, pulsar_scenedb::Entity::DANGLING);
        let native = runtime.natives().get(name).unwrap();
        native.call(&mut host, &mut []).unwrap()
    };
    let look = |game: &TickLoop| {
        let is_played = matches!(game.levels.stage, Stage::Idle | Stage::Preparing { .. });
        (is_played, screen(game), game.level_load_progress().unwrap())
    };

    game.tick_once();
    let idle = (screen(&game), native(&game, "game::is_loading"));
    game.request_level("a.level");
    let first = play_until_loaded(&mut game, |game| {
        let read = native(game, "game::load_progress");
        assert_eq!(native(game, "game::is_loading"), Value::Bool(true));
        (look(game), read)
    });
    let after = (screen(&game), native(&game, "game::load_progress"));
    game.request_level("b.level");
    let second = play_until_loaded(&mut game, look);
    let missing = {
        game.request_level("missing.level");
        play_until_loaded(&mut game, screen)
    };
    let failed = (screen(&game), native(&game, "game::is_loading"));
    pulsar_content::set_current(before);

    assert_eq!(idle, (None, Value::Bool(false)));
    let progress: Vec<f32> = first.iter().map(|((_, _, at), _)| *at).collect();
    assert!(rises(&progress), "{progress:?}");
    assert!(progress.iter().any(|at| *at > 0.0 && *at < 1.0));
    for ((_, screen, at), read) in &first {
        assert_eq!(screen.as_ref().map(|s| s.progress), Some(*at));
        assert_eq!(*read, Value::Float(f64::from(*at)));
    }
    assert_eq!(after, (None, Value::Float(1.0)));
    assert!(second.iter().any(|(is_played, ..)| !is_played));
    for (is_played, screen, _) in &second {
        assert_eq!(screen.is_none(), *is_played, "the old level stays in view");
    }
    assert!(missing.iter().all(Option::is_none), "nothing to cover");
    assert_eq!(failed, (None, Value::Bool(false)));
}

#[test]
fn a_host_without_a_loading_screen_shows_none_and_still_knows_the_progress() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let before = pulsar_content::current();
    let project = tempfile::tempdir().unwrap();
    let mut game = slow_game(project.path());
    game.set_loading_screen(false);
    game.request_level("a.level");
    let seen = play_until_loaded(&mut game, |game| {
        (screen(game), game.control().load_progress())
    });
    pulsar_content::set_current(before);
    assert!(seen.iter().all(|(screen, _)| screen.is_none()));
    // Nothing follows the level, so it is all of the progress.
    assert!(seen.iter().any(|(_, at)| *at > LEVEL_SHARE), "{seen:?}");
}

/// The game instance hears of each load from its start to its end, a failed one
/// included, before it hears that the level is loaded.
#[test]
fn the_game_instance_hears_of_the_progress() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let before = pulsar_content::current();
    let project = tempfile::tempdir().unwrap();
    write_role_class(
        project.path(),
        "Main",
        &[GAME_INSTANCE_TRAIT_ID],
        &[
            (
                "on_loading_progress",
                vec![Type::Str, Type::Float],
                "progress",
            ),
            ("on_level_loaded", vec![Type::Str], "loaded"),
        ],
    );
    pulsar_traits::TraitIndex::rebuild(project.path()).unwrap();
    let mut game = slow_game(project.path());
    let (driver, log) = driver_over(project.path());
    game.scripts = Some(Arc::new(std::sync::Mutex::new(driver)));
    game.start_game_instance("Main");
    game.request_level("a.level");
    let own = play_until_loaded(&mut game, |game| screen(game).map(|screen| screen.over));
    game.tick_once();
    let heard = std::mem::take(&mut *log.lock().unwrap());
    game.request_level("missing.level");
    play_until_loaded(&mut game, |_| ());
    let failed = names(&log);
    let instance = game
        .scripts
        .as_ref()
        .and_then(|driver| driver.lock().unwrap().game_instance());
    pulsar_content::set_current(before);

    let heard: Vec<&str> = heard.iter().map(|(name, _)| name.as_str()).collect();
    let (last, progress) = heard.split_last().unwrap();
    assert_eq!(*last, "loaded");
    assert!(progress.len() > 2, "{heard:?}");
    assert!(progress.iter().all(|name| *name == "progress"));
    assert_eq!(failed, ["progress", "progress"], "its start and its end");
    let instance = instance.expect("it runs");
    assert!(own.iter().flatten().all(|over| *over == [instance]));
}

/// Shows an asset of the kind `level-loading-test`.
#[derive(Clone, Copy, Debug, SceneStore)]
struct Shows {
    asset: AssetId,
    bound: u32,
}

/// Behind the loading screen, a level that is whole waits for its assets, also
/// when the render loop that is to take them in does not draw.
#[test]
fn a_level_behind_the_screen_waits_for_its_assets() {
    static ARRIVES: AtomicBool = AtomicBool::new(false);
    const KIND: &str = "level-loading-test";
    pulsar_scenedb::register_loader(KIND, |_| {
        while !ARRIVES.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(Arc::new(1u32) as AssetPayload)
    });
    pulsar_scenedb::register_payload_size(KIND, |_| 1);
    pulsar_scenedb::register_binding::<Shows>(KIND, |shows, _: &AssetView| shows.bound = 1);

    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let before = pulsar_content::current();
    let project = tempfile::tempdir().unwrap();
    let mut game = slow_game(project.path());
    game.render_loop_pumps_assets = true;
    let shows = {
        let world = &mut game.scene_store.write().world;
        let entity = world.spawn();
        let asset = AssetId::declare(KIND, "one");
        world.insert(entity, Shows { asset, bound: 0 });
        entity
    };
    game.request_level("a.level");
    let mut waited = 0;
    let seen = play_until_loaded(&mut game, |game| {
        if matches!(game.levels.stage, Stage::Assets { .. }) {
            waited += 1;
            // The tick took it over, and the asset is on its way.
            let world = &game.scene_store.read().world;
            if engine_backend::scene::asset_pumps(world).0 > 0 {
                ARRIVES.store(true, Ordering::SeqCst);
            }
        }
        game.level_load_progress().unwrap()
    });
    let bound = game
        .scene_store
        .read()
        .world
        .get::<Shows>(shows)
        .map(|shows| shows.bound);
    pulsar_content::set_current(before);

    assert!(waited > 1, "{waited}");
    assert!(rises(&seen), "{seen:?}");
    assert_eq!(bound, Some(1));
}

/// A game that waits for the window's picture of its first level.
fn game_before_its_picture(project: &std::path::Path) -> TickLoop {
    let mut game = slow_game(project);
    game.levels.is_slow = false;
    game.control.will_tell_picture();
    game.request_level("a.level");
    let started = Instant::now();
    while !matches!(game.levels.stage, Stage::Assets { .. }) {
        game.tick_once();
        assert!(started.elapsed().as_secs() < 30, "the level never came");
        std::thread::sleep(Duration::from_millis(1));
    }
    game
}

#[test]
fn the_first_level_begins_once_the_window_shows_it_whole() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let before = pulsar_content::current();
    let project = tempfile::tempdir().unwrap();
    let mut game = game_before_its_picture(project.path());
    let mut waits_after = |is_building, is_settling| {
        game.control.tell_picture(is_building, is_settling);
        game.tick_once();
        let waits = game.level_load_pending();
        assert_eq!(waits, screen(&game).is_some());
        waits
    };
    let mut seen = Vec::new();
    // The pipeline builds, then draws; the frame asks for more; it is whole.
    for (is_building, is_settling) in [
        (true, true),
        (true, false),
        (false, false),
        (false, true),
        (false, false),
        (false, false),
        (false, false),
    ] {
        seen.push(waits_after(is_building, is_settling));
    }
    pulsar_content::set_current(before);
    assert_eq!(seen, [true, true, true, true, true, true, false]);
}

#[test]
fn a_level_waits_for_the_pipeline_without_frames_but_not_for_a_minimized_window() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let before = pulsar_content::current();
    let project = tempfile::tempdir().unwrap();
    let mut game = game_before_its_picture(project.path());
    let idle = RENDER_LOOP_IDLE + Duration::from_millis(50);
    std::thread::sleep(idle);
    game.tick_once();
    let waits_for_pipeline = game.level_load_pending();
    game.control.tell_picture(false, true);
    game.tick_once();
    let waits_for_picture = game.level_load_pending();
    std::thread::sleep(idle);
    game.tick_once();
    let waits_for_nobody = game.level_load_pending();
    pulsar_content::set_current(before);
    assert!(waits_for_pipeline && waits_for_picture);
    assert!(!waits_for_nobody);
}
