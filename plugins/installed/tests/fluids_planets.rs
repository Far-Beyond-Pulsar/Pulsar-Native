//! A dam on a voxel planet, over an edge of the cube its columns are laid out
//! on: the water behind it breaks out, is saved and loaded, and a player who
//! joins sees it. The fluid plugin knows neither terrain nor physics, and none
//! of them the others: they meet through `pulsar_solids` and `pulsar_gravity`.

use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::SceneWorldExt as _;
use fluids_component::session::FluidSession;
use fluids_component::simulation::Simulation;
use glam::{DMat4, DQuat, DVec3, EulerRot};
use installed_plugins::fluids_plugin::fluids_component;
use installed_plugins::voxel_plugin::voxel_component::{
    VoxelTerrainComponent, VoxelTerrainLayersComponent,
};
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::HEADLESS_STEP;
use pulsar_game::tick::TickLoop;
use pulsar_solids::Placement;
use pulsar_world_registry::pulsar_scene_model::hierarchy_transform::from_matrix;
use serde_json::{json, Value};

#[path = "common/basin.rs"]
mod basin;
#[path = "common/blueprint_game.rs"]
mod blueprint_game;
use blueprint_game::{component, level, object, write};

/// The installed content is the process's.
static ONE_GAME: Mutex<()> = Mutex::new(());

const RADIUS: f64 = 1200.0;

/// Where the planet is, and how it is turned: X, Y and Z in degrees.
fn planet() -> (DVec3, [f32; 3]) {
    (DVec3::new(900.0, -40.0, 300.0), [20.0, 30.0, -50.0])
}

/// Upright on the planet's ground, in the middle of the basin.
fn site() -> Placement {
    let (position, turned) = planet();
    let [x, y, z] = turned.map(|degrees| f64::from(degrees).to_radians());
    let planet = Placement {
        position,
        rotation: DQuat::from_euler(EulerRot::YXZ, y, x, z),
    };
    let up = DVec3::new(1.0, 1.0, 0.2).normalize();
    planet.then(&Placement {
        position: up * RADIUS,
        rotation: DQuat::from_rotation_arc(DVec3::Y, up),
    })
}

fn placed(id: &str, at: DVec3) -> Value {
    let site = site();
    let place = DMat4::from_rotation_translation(site.rotation, site.to_world(at));
    let place = from_matrix(place);
    let mut object = object(id, 0.0);
    object["transform"]["position"] = json!(place.position);
    object["transform"]["rotation"] = json!(place.rotation);
    object
}

/// The basin's walls (`common/basin.rs`), on the planet's own ground: it falls
/// away from under them, so they go 2 m into it.
fn walls() -> Vec<(DVec3, DVec3)> {
    let walls = basin::blocks().into_iter().skip(1);
    walls
        .map(|(middle, half)| (DVec3::from(middle) - DVec3::Y, DVec3::from(half) + DVec3::Y))
        .collect()
}

fn last_wall() -> String {
    format!("wall-{}", walls().len() - 1)
}

struct Project {
    folder: tempfile::TempDir,
    _one: MutexGuard<'static, ()>,
}

fn project() -> Project {
    let one = ONE_GAME.lock().unwrap_or_else(|p| p.into_inner());
    let mut ground = VoxelTerrainComponent::planet(RADIUS);
    ground.gravity = 9.81;
    let mut components = json!({
        "planet": [
            component("VoxelTerrainComponent", json!(ground)),
            component(
                "VoxelTerrainLayersComponent",
                json!(VoxelTerrainLayersComponent::flat(0.0)),
            ),
        ],
        "pond": [component("FluidBodyComponent", json!({ "size": [8.0, 8.0], "depth": 3.0 }))],
    });
    let (position, rotation) = planet();
    let mut at = object("planet", 0.0);
    at["transform"]["position"] = json!(position.to_array());
    at["transform"]["rotation"] = json!(rotation);
    let mut objects = vec![at, placed("pond", DVec3::Y * 1.5)];
    for (index, (middle, half_extents)) in walls().into_iter().enumerate() {
        let id = format!("wall-{index}");
        objects.push(placed(&id, middle));
        let half_extents = half_extents.to_array();
        components[&id] = json!([component(
            "ColliderComponent",
            json!({ "half_extents": half_extents }),
        )]);
    }
    // The wall that goes, on every machine.
    let replicated = component(
        "ReplicationComponent",
        json!({ "replicated": true, "seen_by": "Everyone" }),
    );
    let wall = &mut components[&last_wall()];
    wall.as_array_mut().expect("a list").push(replicated);
    let folder = tempfile::tempdir().expect("a folder");
    write(
        &folder.path().join("a.level"),
        &level(objects, components, json!({})),
    );
    pulsar_content::set_current(Some(ContentRoot::project(folder.path())));
    Project { folder, _one: one }
}

fn game() -> TickLoop {
    pulsar_settings::register_all_settings(engine_state::settings::global_config());
    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    game.set_blocking_level_loads(true);
    game
}

/// One step of every game, in the time it takes to play.
fn tick(games: &mut [TickLoop]) {
    let next = Instant::now() + HEADLESS_STEP;
    for game in games.iter_mut() {
        game.tick_once();
        let mut store = game.scene_store.write_traced();
        pulsar_world_registry::install_scene_subsystems(&mut store);
        store.simulate();
        drop(store);
        if let Some(session) = game.session().scope().resource::<FluidSession>() {
            session.wait();
        }
    }
    std::thread::sleep(next.saturating_duration_since(Instant::now()));
}

#[track_caller]
fn run_until(games: &mut [TickLoop], what: &str, done: impl Fn(&[TickLoop]) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(180);
    while !done(games) {
        assert!(Instant::now() < deadline, "timed out: {what}");
        tick(games);
    }
}

fn run(games: &mut [TickLoop], ticks: usize) {
    (0..ticks).for_each(|_| tick(games));
}

fn fluid<R>(game: &TickLoop, read: impl FnOnce(&FluidSession, &Simulation) -> R) -> Option<R> {
    let session = game.session().scope().resource::<FluidSession>()?;
    session
        .shared()
        .with(|simulation| read(session, simulation))
}

/// How high the water stands over the planet's ground, every metre of the
/// place walled in; empty with no fluid in the level.
fn surface(game: &TickLoop) -> Vec<Option<f64>> {
    let site = site();
    let read = fluid(game, |session, simulation| {
        let (world, globes) = (simulation.world(), session.shared().globes());
        assert!(world.balance().is_empty(), "off by {:?}", world.balance());
        let points = (-19..=19).flat_map(|x| (-19..=19).map(move |z| (x, z)));
        points
            .map(|(x, z)| {
                let point = DVec3::new(f64::from(x) + 0.25, 1.0, f64::from(z) + 0.25);
                let sample = world.sample(globes.spot(site.to_world(point)));
                sample.map(|sample| sample.surface)
            })
            .collect()
    });
    read.unwrap_or_default()
}

fn wet(game: &TickLoop) -> usize {
    surface(game).iter().flatten().count()
}

/// The largest difference between two surfaces, in metres, and the places in
/// a hundred where only one is wet.
fn apart(a: &[Option<f64>], b: &[Option<f64>]) -> (f64, usize) {
    assert_eq!(a.len(), b.len(), "both have fluid");
    let pairs = || a.iter().zip(b);
    let both = pairs().filter_map(|(a, b)| Some((a.as_ref()? - b.as_ref()?).abs()));
    let one = pairs().filter(|(a, b)| a.is_some() != b.is_some()).count();
    (both.fold(0.0, f64::max), one * 100 / a.len())
}

fn break_the_dam(game: &mut TickLoop) {
    let mut store = game.scene_store.write_traced();
    let wall = store.world.entity_for(&last_wall()).unwrap();
    store.world.despawn_tree(wall);
}

/// Whether the pond stands in its basin, 8 m by 8. What is up is not quite the
/// same for the water in a corner and for the walls beside it: they lean over
/// it, and it ends below them there.
fn is_full(game: &TickLoop) -> bool {
    let surface = surface(game);
    let level = |level: &&f64| (**level - 1.5).abs() < 0.01;
    let filled = surface.iter().flatten().filter(level).count();
    (60..=64).contains(&filled) && wet(game) <= 64
}

#[test]
fn a_dam_break_on_a_planet_is_saved_and_loaded() {
    let project = project();
    let mut server = game();
    server.set_save_dir(&project.folder.path().join("saves"));
    server.request_level("a.level");
    let mut games = [server];
    run_until(&mut games, "the basin is full", |g| is_full(&g[0]));

    break_the_dam(&mut games[0]);
    run_until(&mut games, "the water runs out", |g| wet(&g[0]) > 400);
    games[0].save_game("flood");
    tick(&mut games);
    let saved = surface(&games[0]);
    run(&mut games, 40);
    let later = surface(&games[0]);
    assert!(apart(&saved, &later).0 > 0.05, "it flows on after the save");

    games[0].load_game("flood");
    run(&mut games, 2);
    run_until(&mut games, "the water is back", |g| wet(&g[0]) > 0);
    let back = surface(&games[0]);
    let (most, only_one) = apart(&saved, &back);
    println!("loaded: {most} m apart, {only_one}% wet in one only");
    assert!(most < 0.06 && only_one <= 2, "{most} m, {only_one}%");
    run(&mut games, 40);
    let (most, only_one) = apart(&later, &surface(&games[0]));
    println!("40 ticks later: {most} m apart, {only_one}% wet in one only");
    assert!(most < 0.06 && only_one <= 2, "{most} m, {only_one}%");
}

#[test]
fn a_joining_player_sees_the_same_lake_on_a_planet() {
    let _project = project();
    let mut server = game();
    server.request_level("a.level");
    server.tick_once();
    let address = server
        .host(([127, 0, 0, 1], 0).into(), None)
        .expect("listens")
        .to_string();
    let mut games = vec![server];
    run_until(&mut games, "the basin is full", |g| is_full(&g[0]));
    break_the_dam(&mut games[0]);
    run_until(&mut games, "the water runs out", |g| wet(&g[0]) > 400);

    let mut player = game();
    player.connect(&address, None).expect("connects");
    games.push(player);
    run_until(&mut games, "someone joins", |g| wet(&g[1]) > 0);
    run(&mut games, 90);
    let (most, only_one) = apart(&surface(&games[0]), &surface(&games[1]));
    println!("a second and a half after: {most} m apart, {only_one}% wet in one only");
    assert!(most < 0.25 && only_one < 5, "{most} m, {only_one}%");
    // Later nobody can tell them apart, though it still sways.
    run(&mut games, 600);
    let (most, only_one) = apart(&surface(&games[0]), &surface(&games[1]));
    println!("ten seconds later: {most} m apart, {only_one}% wet in one only");
    assert!(most < 0.05 && only_one == 0, "{most} m, {only_one}%");
}
