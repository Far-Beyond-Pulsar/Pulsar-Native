//! A pond that is draining and a shed with gas in it, in a packaged game: saved and loaded, in a level
//! that was left, and on a server that keeps its world.

#![expect(clippy::disallowed_methods)]

use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use installed_plugins as _;

use engine_backend::scene::SceneWorldExt;
use installed_plugins::fluids_plugin::fluids_component::ground::to_sim;
use installed_plugins::fluids_plugin::fluids_component::session::FluidSession;
use installed_plugins::fluids_plugin::fluids_component::FluidStateComponent;
use installed_plugins::physics_plugin::wait_idle;
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::{self, HeadlessHooks, HEADLESS_STEP};
use pulsar_game::tick::TickLoop;
use serde_json::{json, Value};

#[path = "common/basin.rs"]
mod basin;
#[path = "common/blueprint_game.rs"]
mod blueprint_game;
use blueprint_game::{component, level, object, package_loose, write};

/// The installed content is the process's.
static ONE_GAME: Mutex<()> = Mutex::new(());

fn placed(id: &str, position: [f64; 3]) -> Value {
    let mut object = object(id, 0.0);
    object["transform"]["position"] = json!(position);
    object
}

/// A game whose first level is the basin of `common/basin.rs` and the shed
/// beside it with poison in one half, and whose second is empty.
fn package(out: &Path) -> ContentRoot {
    let source = tempfile::tempdir().unwrap();
    let root = source.path();
    write(
        &root.join("Pulsar.toml"),
        "[project]\nname = \"Saved Fluids\"\nengine_version = \"nightly\"\n",
    );
    write(
        &root.join("Pulsar/project.json"),
        r#"{ "startup_level": "scene/a.level", "levels": ["scene/b.level"] }"#,
    );
    let mut objects = vec![
        placed("pond", [0.0, 1.5, 0.0]),
        placed("poison", [-13.0, 2.0, 13.0]),
    ];
    let mut components = json!({ "pond": [component(
        "FluidBodyComponent",
        json!({ "size": [8.0, 8.0], "depth": 3.0 }),
    )] });
    components["poison"] = json!([component(
        "FluidBodyComponent",
        json!({ "fluid": "poison", "size": [2.0, 3.0], "depth": 2.0 }),
    )]);
    let blocks = basin::blocks().into_iter().chain(basin::shed());
    for (index, (middle, half_extents)) in blocks.enumerate() {
        let id = format!("block-{index}");
        objects.push(placed(&id, middle));
        components[&id] = json!([component(
            "ColliderComponent",
            json!({ "half_extents": half_extents }),
        )]);
    }
    write(
        &root.join("scene/a.level"),
        &level(objects, components, json!({})),
    );
    write(
        &root.join("scene/b.level"),
        &level(vec![object("nothing", 0.0)], json!({}), json!({})),
    );
    package_loose(root, out);
    let content = ContentRoot::open(out.join("Content")).unwrap();
    content.install();
    content
}

/// The surface along the way the water goes, a metre apart; `None` with no
/// fluid in the level.
fn profile(game: &TickLoop) -> Option<Vec<Option<f64>>> {
    let session = game.session().scope().resource::<FluidSession>()?;
    session.wait();
    session.shared().with(|simulation| {
        let world = simulation.world();
        assert!(world.balance().is_empty(), "off by {:?}", world.balance());
        let points = (-19..=19).map(|x| [f64::from(x) + 0.25, 1.0, 0.25]);
        points
            .map(|point| world.sample(to_sim(point)).map(|sample| sample.surface))
            .collect()
    })
}

/// How much of the air is poison all over the shed, and the m³ of it in the
/// world.
fn poison(game: &TickLoop) -> (Vec<f32>, f64) {
    let session = game.session().scope().resource::<FluidSession>();
    let read = session.map(|session| {
        session.wait();
        session.shared().with(|simulation| {
            let world = simulation.world();
            let part = |point: [f64; 3]| {
                let air = world.air_at(to_sim(point));
                air.map_or(0.0, |air| air.parts.iter().map(|(_, part)| part).sum())
            };
            let gases = world.air_contents();
            (basin::in_shed().map(part).collect(), gases.total().m3())
        })
    });
    read.flatten().unwrap_or_default()
}

fn volume(game: &TickLoop) -> f64 {
    let session = game.session().scope().resource::<FluidSession>();
    let session = session.expect("fluids are in play");
    let flowing = session
        .shared()
        .with(|simulation| simulation.world().in_tiles());
    flowing.unwrap().m3()
}

/// How far two profiles are apart where both have water, and in how many
/// places only one has.
fn apart(a: &[Option<f64>], b: &[Option<f64>]) -> (f64, usize) {
    let mut most = 0.0f64;
    let mut only_one = 0;
    for pair in a.iter().zip(b) {
        match pair {
            (Some(a), Some(b)) => most = most.max((a - b).abs()),
            (None, None) => {}
            _ => only_one += 1,
        }
    }
    (most, only_one)
}

#[track_caller]
fn assert_same(before: &[Option<f64>], after: &[Option<f64>]) {
    let (most, only_one) = apart(before, after);
    // A step moves the front a few centimetres, and a save is a step or two
    // from what the test saw.
    assert!(
        most < 0.06 && only_one <= 1,
        "{most} m apart, {only_one} wet in one only\n{before:?}\n{after:?}"
    );
}

fn open_the_basin(game: &mut TickLoop) {
    let mut store = game.scene_store.write();
    let last = basin::blocks().len() - 1;
    let wall = store.world.entity_for(&format!("block-{last}")).unwrap();
    store.world.despawn_tree(wall);
}

fn states(game: &TickLoop) -> usize {
    let store = game.scene_store.read();
    let count = store.world.query::<&FluidStateComponent>().count();
    count
}

/// Plays `frames` frames, `each` after every one. No frame starts before
/// physics is done with the last: it makes the ground on its own thread, and a
/// headless game does not wait for a clock.
fn play(
    game: &mut TickLoop,
    content: &ContentRoot,
    frames: u64,
    mut each: impl FnMut(&mut TickLoop, u64),
) {
    let report = standalone::run_headless_with(
        game,
        content,
        frames,
        HeadlessHooks {
            after_load: None,
            after_tick: Some(Box::new(|game: &mut TickLoop, frame| {
                wait_idle(game.session());
                each(game, frame);
            })),
        },
    )
    .expect("the headless run completes");
    assert!(report.problems.is_empty(), "{:?}", report.problems);
}

fn new_game() -> TickLoop {
    TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1)
}

/// The first frame from `from` on with water. The ground is known a frame or
/// two after the level is there: physics makes its colliders on its own thread.
fn back(seen: &[Option<Vec<Option<f64>>>], from: usize) -> usize {
    let is_wet = |now: &Option<Vec<Option<f64>>>| now.iter().flatten().flatten().next().is_some();
    let after = seen[from..].iter().position(is_wet);
    let after = after.expect("the water comes back");
    assert!(after < 10, "only after {after} frames");
    from + after
}

/// The wall goes at frame 30, and the water is all over the floor at 120.
const OPENED: u64 = 30;
const SPILLED: u64 = 120;

#[test]
fn a_saved_game_has_the_flood_as_it_was() {
    let _one = ONE_GAME.lock().unwrap_or_else(|p| p.into_inner());
    let out = tempfile::tempdir().unwrap();
    let content = package(out.path());
    let saves = tempfile::tempdir().unwrap();
    let mut game = new_game();
    game.set_save_dir(saves.path());
    let mut seen = Vec::new();
    play(&mut game, &content, 330, |game, frame| {
        match frame {
            OPENED => open_the_basin(game),
            SPILLED => game.save_game("flood"),
            200 => game.load_game("flood"),
            _ => {}
        }
        seen.push(profile(game));
        if frame == SPILLED {
            assert!(volume(game) > 80.0, "{}", volume(game));
        }
    });
    let at = |frame: usize| seen[frame].as_ref().unwrap();
    let saved = SPILLED as usize;
    assert!(
        apart(at(saved), at(200)).0 > 0.1,
        "it flowed on after the save"
    );
    let again = back(&seen, 201);
    assert_same(at(saved), at(again));
    // And it goes on as it did.
    assert_same(at(saved + 40), at(again + 40));
}

#[test]
fn a_level_that_was_left_has_its_flood() {
    let _one = ONE_GAME.lock().unwrap_or_else(|p| p.into_inner());
    let out = tempfile::tempdir().unwrap();
    let content = package(out.path());
    let mut game = new_game();
    let mut seen = Vec::new();
    play(&mut game, &content, 180, |game, frame| {
        match frame {
            OPENED => open_the_basin(game),
            SPILLED => game.request_level("scene/b.level"),
            150 => {
                assert_eq!(game.current_level(), Some("scene/b.level"));
                assert_eq!(states(game), 0);
                game.request_level("scene/a.level");
            }
            _ => {}
        }
        seen.push(profile(game));
    });
    assert_eq!(seen[140], None, "the other level has no fluid");
    let at = |frame: usize| seen[frame].as_ref().unwrap();
    assert_same(at(SPILLED as usize), at(back(&seen, 151)));
}

#[test]
fn a_server_that_keeps_its_world_keeps_the_flood() {
    let _one = ONE_GAME.lock().unwrap_or_else(|p| p.into_inner());
    let out = tempfile::tempdir().unwrap();
    let content = package(out.path());
    let place = tempfile::tempdir().unwrap();
    let place = place.path().join("world");
    let place = place.to_str().unwrap();
    // Cut after cut, so that most write only what changed since the last.
    let often = Duration::from_millis(1);

    let mut last = None;
    let mut server = new_game();
    assert!(!server.keep_world(place, often).unwrap());
    play(&mut server, &content, SPILLED, |game, frame| {
        if frame == OPENED {
            open_the_basin(game);
        }
        last = profile(game);
    });
    drop(server);

    let mut seen = Vec::new();
    let mut server = new_game();
    assert!(server.keep_world(place, often).unwrap());
    assert!(server.request_kept_world());
    play(&mut server, &content, 10, |game, _| {
        seen.push(profile(game));
    });
    let first = back(&seen, 0);
    assert_same(&last.unwrap(), seen[first].as_ref().unwrap());
}

/// It is not let out again with the level, and goes on where it was.
#[test]
fn a_saved_game_has_the_gas_where_it_was() {
    let _one = ONE_GAME.lock().unwrap_or_else(|p| p.into_inner());
    let out = tempfile::tempdir().unwrap();
    let content = package(out.path());
    let saves = tempfile::tempdir().unwrap();
    let mut game = new_game();
    game.set_save_dir(saves.path());
    let mut seen = Vec::new();
    play(&mut game, &content, 700, |game, frame| {
        match frame {
            150 => game.save_game("gas"),
            500 => game.load_game("gas"),
            _ => {}
        }
        seen.push(poison(game));
    });
    let saved = &seen[150];
    // Half the shed's floor, 2 m high.
    assert!((saved.1 - 12.0).abs() < 0.01, "{} m3", saved.1);
    let off = |a: &[f32], b: &[f32]| {
        assert_eq!(a.len(), b.len());
        a.iter()
            .zip(b)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max)
    };
    let mixed = off(&saved.0, &seen[500].0);
    assert!(mixed > 0.05, "it spread on after the save: {mixed}");
    // It waits for the walls it was between.
    let is_there = |now: &(Vec<f32>, f64)| now.0.iter().any(|part| *part > 0.0);
    let back = seen[501..].iter().position(is_there);
    let back = 501 + back.expect("the gas comes back");
    assert!(back < 511, "only at frame {back}");
    assert!((seen[back].1 - saved.1).abs() < 0.01, "{} m3", seen[back].1);
    let [then, later] = [0, 150].map(|after| off(&seen[150 + after].0, &seen[back + after].0));
    println!("{then} off as it comes back, {later} five seconds later; {mixed} between the two");
    assert!(then < 0.02 && later < 0.3 * mixed, "{then} {later} {mixed}");
}
