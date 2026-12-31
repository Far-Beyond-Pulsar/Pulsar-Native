//! The example `voxel_sea` as a game: its raft sails to where the player stands
//! on it, over a sea that is round, and the player swims on the planet's far
//! side. Voxel terrain, water, physics, the character and a script each do their
//! part of that, and know only the contracts between them.

use crate::common::blueprint_game;
use crate::common::session::session;

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use character_plugin::CharacterComponent;
use engine_backend::scene::{SceneWorldExt, Transform};
use glam::DVec3;
use helio_pass_water_sim::{Extent, RoundWater};
use helio_voxel_world::frame::PlanetFrame;
use installed_plugins::voxel_plugin::voxel_component::runtime as terrain;
use installed_plugins::water_plugin::water_component::waters;
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::{self, HeadlessHooks, HEADLESS_STEP};
use pulsar_game::tick::TickLoop;
use pulsar_scene_model::attachments::ComponentOwner;
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_scene_model;

const RADIUS: f64 = 1000.0;
/// The way to where the sea is 45 m deep on the planet's other side.
const FAR_SEA: DVec3 = DVec3::new(0.78, -1.0, -0.41);

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().map(Result::unwrap) {
        let (path, to) = (entry.path(), to.join(entry.file_name()));
        if entry.file_name() == ".pulsar" {
            continue;
        }
        if path.is_dir() {
            copy(&path, &to);
        } else {
            std::fs::copy(&path, &to).unwrap();
        }
    }
}

fn player(world: &World) -> Option<(Entity, bool)> {
    let mut players = world.query::<(&CharacterComponent, &ComponentOwner)>();
    let (_, (character, owner)) = players.next()?;
    Some((owner.entity(), character.swimming))
}

fn at(world: &World, object: Entity) -> DVec3 {
    world
        .get::<Transform>(object)
        .unwrap()
        .load()
        .position
        .into()
}

fn put(world: &mut World, object: Entity, to: DVec3) {
    let transform = world.get_mut::<Transform>(object).unwrap();
    { transform }.get_mut().position = to.to_array();
}

/// What the player's day was like.
#[derive(Clone, Copy, Default)]
struct Day {
    /// Where the raft was when the player got on, and at the end.
    left: DVec3,
    came: DVec3,
    /// How far from the raft's middle the player was then.
    aboard: f64,
    /// How high over the sea the player was on the far side, and whether it
    /// swam there.
    height: f64,
    swam: bool,
}

#[test]
fn the_raft_sails_and_the_far_side_is_swum() {
    let _session = session();
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/examples/voxel_sea");
    let project = tempfile::tempdir().unwrap();
    copy(&example, project.path());
    let out = tempfile::tempdir().unwrap();
    blueprint_game::package_loose(project.path(), out.path());
    let content = ContentRoot::open(out.path().join("Content")).unwrap();
    content.install();
    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    game.enable_project_scripting().expect("scripting starts");
    game.set_blocking_level_loads(true);

    const ABOARD: u32 = 120;
    const LANDS: u32 = ABOARD + 600;
    let day = Arc::new(Mutex::new(Day::default()));
    let log = day.clone();
    let mut tick = 0;
    let report = standalone::run_headless_with(
        &mut game,
        &content,
        u64::from(LANDS + 360),
        HeadlessHooks {
            after_load: None,
            after_tick: Some(Box::new(move |game: &mut TickLoop, _| {
                std::thread::sleep(Duration::from_millis(4));
                tick += 1;
                let mut store = game.scene_store.write();
                let world = &mut store.world;
                let raft = world.entity_for("raft").expect("the raft");
                let mut day = log.lock().unwrap();
                let Some((player, swims)) = player(world) else {
                    assert!(tick < ABOARD, "no player");
                    return;
                };
                if tick == ABOARD {
                    day.left = at(world, raft);
                    // On its bow, out to sea.
                    put(world, player, day.left + DVec3::new(0.0, 1.2, 1.8));
                } else if tick == LANDS {
                    day.came = at(world, raft);
                    day.aboard = at(world, player).distance(day.came);
                    put(world, player, FAR_SEA.normalize() * (RADIUS + 1.0));
                } else if tick == LANDS + 359 {
                    day.height = at(world, player).length() - RADIUS;
                    day.swam = swims;
                }
            })),
        },
    )
    .expect("the headless run completes");
    assert!(report.problems.is_empty(), "{:?}", report.problems);

    let day = *day.lock().unwrap();
    let sailed = day.left.distance(day.came);
    assert!(sailed > 25.0, "{} to {}: {sailed} m", day.left, day.came);
    assert!(
        (day.came.length() - RADIUS).abs() < 0.6,
        "afloat: {}",
        day.came
    );
    assert!(day.aboard < 3.2, "aboard: {} m off", day.aboard);
    assert!(
        day.swam && (-1.0..0.0).contains(&day.height),
        "{}",
        day.height
    );
}

/// Whether the planet's sea is drawn: a sea, not the lake without a size that
/// stands in for one.
fn sea_is_drawn(world: &World) -> bool {
    let rounds = waters::publish_rounds(world, &mut Vec::new()).expect("the sea is round");
    let rounds = rounds.downcast::<Vec<RoundWater>>().expect("round waters");
    let [sea] = rounds.as_slice() else {
        panic!("one sea: {rounds:?}");
    };
    matches!(sea.extent, Extent::Sea)
}

#[test]
fn the_sea_shows_once_a_renderer_has_the_ground() {
    let _session = session();
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/examples/voxel_sea");
    let project = tempfile::tempdir().unwrap();
    copy(&example, project.path());
    pulsar_content::set_current(Some(ContentRoot::project(project.path())));
    pulsar_settings::register_all_settings(engine_state::settings::global_config());
    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    game.set_blocking_level_loads(true);
    game.request_level("scene/default.level");
    game.tick_once();

    let mut store = game.scene_store.write();
    let world = &mut store.world;
    assert!(!sea_is_drawn(world), "its ground is not built");
    assert!(terrain::wait_for_voxel_worlds(
        world,
        Duration::from_secs(120)
    ));
    assert!(!sea_is_drawn(world), "no renderer has its ground");

    let frame = terrain::publish_payload(world, &mut Vec::new()).expect("the planet");
    let frame = frame
        .downcast::<PlanetFrame>()
        .expect("the terrain's frame");
    for volume in &frame.volumes {
        let answers = volume.requests.answers.as_ref().expect("an inbox");
        answers.set_drawn();
    }
    assert!(sea_is_drawn(world), "its ground is on the screen");
}
