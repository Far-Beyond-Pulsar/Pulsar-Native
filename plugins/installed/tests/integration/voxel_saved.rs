//! Somebody digs without a pause while the game is saved, several times in a
//! row: each save holds the ground as it was when it was asked for, and the
//! level's own edits stay in the file beside it. What was dug is also there
//! after a packaged game is closed and started again.

use std::path::Path;
use std::time::Duration;

use installed_plugins as _;

use glam::DVec3;
use installed_plugins::voxel_plugin::voxel_component::{
    data::{VoxelBrushEdit, VoxelBrushOp, VoxelBrushShape, VoxelEditJournal},
    edit_files,
    runtime::{wait_for_voxel_worlds, VoxelTerrainRuntime},
    world::append_edits,
    VoxelTerrainComponent, VoxelTerrainLayersComponent,
};
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::{self, HeadlessHooks, HEADLESS_STEP};
use pulsar_game::tick::TickLoop;
use pulsar_scenedb::{Entity, World};
use pulsar_solids::{raycast, Ray};
use pulsar_world_registry::attach_value;
use serde_json::json;

use crate::common::blueprint_game::{component, level, object, package_loose, write};
use crate::common::session::session;

/// Edits that the level brings, in the file beside it.
const FILED: usize = 40;
const GROUND: f64 = 2.0;
/// The ticks at whose end a save is asked for, some before the last is written.
const SAVES: [u64; 5] = [60, 61, 62, 90, 120];
const LAST_DIG: u64 = 150;
/// Each save is loaded this long after the one before.
const LOADS: u64 = 160;
const EACH: u64 = 40;

/// Hole `n`, a metre wide and deep, on a grid of holes with ground between.
fn hole(n: usize) -> VoxelBrushEdit {
    let at = place(n);
    VoxelBrushEdit {
        center: [at.x, GROUND, at.y],
        radius: 1.0,
        shape: VoxelBrushShape::Cube,
        op: VoxelBrushOp::Remove,
        material: 0,
        height: 0.0,
    }
}

fn place(n: usize) -> glam::DVec2 {
    glam::DVec2::new((n % 20) as f64 * 3.0 - 30.0, (n / 20) as f64 * 3.0 - 30.0)
}

/// The ground with the level's own edits.
fn dug_in_the_editor(layers: &VoxelTerrainLayersComponent) -> VoxelTerrainComponent {
    let mut world = World::new();
    let owner = world.spawn();
    let ground = attach_value(&mut world, owner, VoxelTerrainComponent::plane(256.0)).unwrap();
    attach_value(&mut world, owner, layers.clone()).unwrap();
    append_edits(&mut world, ground, (0..FILED).map(hole).collect()).unwrap();
    assert!(wait_for_voxel_worlds(&mut world, Duration::from_secs(120)));
    let component = world.get::<VoxelTerrainComponent>(ground).unwrap();
    component.clone()
}

fn project(root: &Path) -> ContentRoot {
    write(
        &root.join("Pulsar.toml"),
        "[project]\nname = \"Digger\"\nengine_version = \"nightly\"\n",
    );
    write(
        &root.join("Pulsar/project.json"),
        r#"{ "startup_level": "scene/a.level" }"#,
    );
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(root.display().to_string());
    let layers = VoxelTerrainLayersComponent::flat(GROUND);
    let mut ground = dug_in_the_editor(&layers);
    // Any id does: it only names the file.
    let id = serde_json::from_value(json!("1")).unwrap();
    let files = edit_files::write(&ground.edits, id, &root.join("scene/a.level")).unwrap();
    assert_eq!(files.len(), 1);
    for (grid, filed) in files {
        assert!(ground.edits.file(grid, filed));
    }
    let components = json!({
        "ground": [
            component("VoxelTerrainComponent", serde_json::to_value(ground).unwrap()),
            component("VoxelTerrainLayersComponent", serde_json::to_value(layers).unwrap()),
        ],
    });
    write(
        &root.join("scene/a.level"),
        &level(vec![object("ground", 0.0)], components, json!({})),
    );
    let content = ContentRoot::project(root);
    content.install();
    content
}

fn terrain(world: &World) -> Option<(Entity, &VoxelEditJournal)> {
    let mut terrains = world.query::<&VoxelTerrainComponent>();
    terrains
        .next()
        .map(|(entity, terrain)| (entity, &terrain.edits))
}

/// How deep the ground is at hole `n`.
fn depth(world: &World, n: usize) -> f64 {
    let at = place(n);
    let down = Ray {
        from: DVec3::new(at.x + 0.25, GROUND + 5.0, at.y + 0.25),
        way: DVec3::NEG_Y,
        reach: 20.0,
    };
    raycast(world, &down).expect("there is ground").distance - 5.0
}

#[test]
fn a_game_saved_while_somebody_digs_holds_the_ground_of_that_moment() {
    let _session = session();
    let source = tempfile::tempdir().unwrap();
    let content = project(source.path());
    let saves = tempfile::tempdir().unwrap();
    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    game.set_save_dir(saves.path());
    game.set_blocking_level_loads(true);
    let mut saved: Vec<(usize, u64)> = Vec::new();
    let mut loaded = 0;
    let report = standalone::run_headless_with(
        &mut game,
        &content,
        LOADS + EACH * SAVES.len() as u64,
        HeadlessHooks {
            after_load: None,
            after_tick: Some(Box::new(|game: &mut TickLoop, tick| {
                std::thread::sleep(Duration::from_millis(2));
                if tick < LAST_DIG {
                    let mut store = game.scene_store.write();
                    let world = &mut store.world;
                    let (ground, edits) = terrain(world).expect("the level has its ground");
                    let next = edits.len();
                    append_edits(world, ground, vec![hole(next)]).unwrap();
                    if SAVES.contains(&tick) {
                        let edits = terrain(world).unwrap().1;
                        saved.push((edits.len(), edits.digest()));
                        drop(store);
                        game.save_game(format!("at {tick}"));
                    }
                    return;
                }
                let Some(since) = tick.checked_sub(LOADS) else {
                    return;
                };
                let (which, step) = ((since / EACH) as usize, since % EACH);
                if step == 0 {
                    game.load_game(format!("at {}", SAVES[which]));
                } else if step == EACH - 1 {
                    let mut store = game.scene_store.write();
                    assert!(wait_for_voxel_worlds(
                        &mut store.world,
                        Duration::from_secs(120)
                    ));
                    let (ground, edits) = terrain(&store.world).expect("a loaded ground");
                    let shown = VoxelTerrainRuntime::of(&store.world, ground).unwrap();
                    assert_eq!(shown.error(), None);
                    assert!(shown.world().is_some());
                    let count = edits.len();
                    assert_eq!((count, edits.digest()), saved[which], "save {which}");
                    // The level's holes, the last one before the save, and none after.
                    for dug in [0, FILED - 1, FILED, count - 1] {
                        let depth = depth(&store.world, dug);
                        assert!(
                            (depth - 1.0).abs() < 0.3,
                            "save {which}: hole {dug} is {depth} m"
                        );
                    }
                    let later = depth(&store.world, count);
                    assert!(
                        later.abs() < 0.3,
                        "save {which}: hole {count} is {later} m deep"
                    );
                    loaded += 1;
                }
            })),
        },
    )
    .expect("the headless run completes");
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    assert_eq!(loaded, SAVES.len());
    let counts: Vec<_> = saved.iter().map(|(count, _)| *count).collect();
    assert!(counts.is_sorted_by(|a, b| a < b), "{counts:?}");
}

/// Rounds of [`a_world_dug_and_restored_over_and_over_stays_the_same`].
const ROUNDS: usize = 8;
/// Ticks of one round: load, then dig and save, with time for both.
const ROUND: u64 = 60;

/// Every file under `dir` with its bytes.
fn files(dir: &Path) -> std::collections::BTreeMap<std::path::PathBuf, Vec<u8>> {
    let mut found = std::collections::BTreeMap::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                let bytes = std::fs::read(&path).unwrap();
                found.insert(path, bytes);
            }
        }
    }
    found
}

/// A saved game is loaded, walked over, dug once more and saved, round after
/// round, each round from the save of the one before. Nothing builds up: every
/// hole is as deep as it was, the ground between them is untouched, there is one
/// edit more each round and still one ground, and the level's files stay as
/// they were.
#[test]
fn a_world_dug_and_restored_over_and_over_stays_the_same() {
    let _session = session();
    let source = tempfile::tempdir().unwrap();
    let content = project(source.path());
    let level_files = files(&source.path().join("scene"));
    let saves = tempfile::tempdir().unwrap();
    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    game.set_save_dir(saves.path());
    game.set_blocking_level_loads(true);
    // What each round saved: the number of edits, their digest, the grounds.
    let mut saved: Vec<(usize, u64, usize)> = Vec::new();
    let report = standalone::run_headless_with(
        &mut game,
        &content,
        ROUND * (ROUNDS as u64 + 1),
        HeadlessHooks {
            after_load: None,
            after_tick: Some(Box::new(|game: &mut TickLoop, tick| {
                std::thread::sleep(Duration::from_millis(2));
                let (round, step) = ((tick / ROUND) as usize, tick % ROUND);
                if step == 0 && round > 0 {
                    game.load_game(format!("round {}", round - 1));
                    return;
                }
                if step != ROUND - 1 {
                    return;
                }
                let mut store = game.scene_store.write();
                let world = &mut store.world;
                assert!(wait_for_voxel_worlds(world, Duration::from_secs(120)));
                let (ground, edits) = terrain(world).expect("the level has its ground");
                let now = (
                    edits.len(),
                    edits.digest(),
                    world.query::<&VoxelTerrainComponent>().count(),
                );
                assert_eq!(now.2, 1, "round {round}: the ground was loaded twice");
                if let Some(before) = saved.last() {
                    assert_eq!(now, *before, "round {round} came back changed");
                }
                // Walk over every hole so far, and the ground between two.
                for dug in 0..now.0 {
                    let depth = depth(world, dug);
                    assert!(
                        (depth - 1.0).abs() < 0.3,
                        "round {round}: hole {dug} is {depth} m"
                    );
                }
                let untouched = depth(world, now.0);
                assert!(untouched.abs() < 0.3, "round {round}: {untouched} m");
                if round == ROUNDS {
                    return;
                }
                append_edits(world, ground, vec![hole(now.0)]).unwrap();
                let edits = terrain(world).unwrap().1;
                saved.push((edits.len(), edits.digest(), now.2));
                drop(store);
                game.save_game(format!("round {round}"));
            })),
        },
    )
    .expect("the headless run completes");
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    assert_eq!(saved.len(), ROUNDS);
    let grown: Vec<usize> = saved.iter().map(|(count, ..)| *count).collect();
    assert_eq!(grown, (FILED + 1..=FILED + ROUNDS).collect::<Vec<_>>());
    assert_eq!(files(&source.path().join("scene")), level_files);
}

/// Which half of [`dug_ground_survives_a_restart_of_a_packaged_game`] a process
/// runs, and the folder its halves share.
const HALF: &str = "PULSAR_TEST_RESTART_HALF";
const SHARED: &str = "PULSAR_TEST_RESTART_FOLDER";
/// Holes dug while the game is played.
const PLAYED: usize = 10;

/// A packaged game is dug and saved, ends, and another one, a process of its
/// own, loads the save: the ground is as it was left.
#[test]
fn dug_ground_survives_a_restart_of_a_packaged_game() {
    let _session = session();
    if let (Ok(half), Ok(folder)) = (std::env::var(HALF), std::env::var(SHARED)) {
        play_half(&half, Path::new(&folder));
        return;
    }
    let source = tempfile::tempdir().unwrap();
    project(source.path());
    let shared = tempfile::tempdir().unwrap();
    package_loose(source.path(), &shared.path().join("game"));
    // Nothing of the project is left to read from.
    drop(source);
    for half in ["dig", "load"] {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "integration::voxel_saved::dug_ground_survives_a_restart_of_a_packaged_game",
                "--nocapture",
            ])
            .env(HALF, half)
            .env(SHARED, shared.path())
            .status()
            .unwrap();
        assert!(status.success(), "{half}: {status}");
    }
    assert!(shared.path().join("loaded").is_file(), "no half ran");
}

/// Play the packaged game in `folder`: dig and save ("dig"), or load the save
/// and look ("load").
fn play_half(half: &str, folder: &Path) {
    let content = ContentRoot::open(folder.join("game/Content")).unwrap();
    content.install();
    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    game.set_save_dir(folder.join("saves"));
    let dig = half == "dig";
    let mut checked = false;
    let report = standalone::run_headless_with(
        &mut game,
        &content,
        60,
        HeadlessHooks {
            after_load: None,
            after_tick: Some(Box::new(|game: &mut TickLoop, tick| {
                std::thread::sleep(Duration::from_millis(2));
                if !dig && tick == 10 {
                    game.load_game("left");
                }
                if tick != 40 {
                    return;
                }
                let mut store = game.scene_store.write();
                let world = &mut store.world;
                assert!(wait_for_voxel_worlds(world, Duration::from_secs(120)));
                let (ground, edits) = terrain(world).expect("the level has its ground");
                if dig {
                    let count = edits.len();
                    assert_eq!(count, FILED, "the level's own edits");
                    let holes = (count..count + PLAYED).map(hole).collect();
                    append_edits(world, ground, holes).unwrap();
                    let edits = terrain(world).unwrap().1;
                    let left = format!("{} {}", edits.len(), edits.digest());
                    std::fs::write(folder.join("left"), left).unwrap();
                    drop(store);
                    game.save_game("left");
                } else {
                    let left = std::fs::read_to_string(folder.join("left")).unwrap();
                    assert_eq!(format!("{} {}", edits.len(), edits.digest()), left);
                    assert!(wait_for_voxel_worlds(world, Duration::from_secs(120)));
                    for dug in 0..FILED + PLAYED {
                        let depth = depth(world, dug);
                        assert!((depth - 1.0).abs() < 0.3, "hole {dug} is {depth} m");
                    }
                    let untouched = depth(world, FILED + PLAYED);
                    assert!(untouched.abs() < 0.3, "{untouched} m");
                    std::fs::write(folder.join("loaded"), "").unwrap();
                }
                checked = true;
            })),
        },
    )
    .expect("the headless run completes");
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    assert!(checked);
}
