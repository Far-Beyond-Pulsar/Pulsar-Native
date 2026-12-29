//! A dam on a voxel planet, over an edge of the cube its columns are laid out
//! on: the water behind it breaks out, is saved and loaded, and a player who
//! joins sees it. The fluid plugin knows neither terrain nor physics, and none
//! of them the others: they meet through `pulsar_solids` and `pulsar_gravity`.

#![expect(clippy::disallowed_methods)]

use std::any::Any;
use std::f64::consts::TAU;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::SceneWorldExt as _;
use fluids_component::session::FluidSession;
use fluids_component::simulation::Simulation;
use glam::{DMat4, DQuat, DVec3, EulerRot};
use helio_water_api::LiveSurface;
use installed_plugins::fluids_plugin::fluids_component;
use installed_plugins::voxel_plugin::voxel_component::{
    runtime::wait_for_voxel_worlds, VoxelTerrainComponent, VoxelTerrainLayersComponent,
};
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::HEADLESS_STEP;
use pulsar_game::tick::TickLoop;
use pulsar_scenedb::component_id;
use pulsar_solids::Placement;
use pulsar_world_registry::pulsar_scene_model::hierarchy_transform::{
    from_matrix, set_world_transform, world_matrix_of,
};
use serde_json::{json, Value};

#[path = "common/basin.rs"]
mod basin;
#[path = "common/blueprint_game.rs"]
mod blueprint_game;
use blueprint_game::{component, level, object, write};

/// The installed content is the process's.
static ONE_GAME: Mutex<()> = Mutex::new(());

const RADIUS: f64 = 1200.0;

/// Where the planet starts, and how it is turned: X, Y and Z in degrees.
fn start() -> (DVec3, [f32; 3]) {
    (DVec3::new(900.0, -40.0, 300.0), [20.0, 30.0, -50.0])
}

/// Upright on the planet's ground, in the middle of the basin, in its frame.
fn site() -> Placement {
    let up = DVec3::new(1.0, 1.0, 0.2).normalize();
    Placement {
        position: up * RADIUS,
        rotation: DQuat::from_rotation_arc(DVec3::Y, up),
    }
}

/// Where the planet is now. None before the level is loaded.
fn planet(game: &TickLoop) -> Option<Placement> {
    let store = game.scene_store.read_traced();
    let place = world_matrix_of(&store.world, store.world.entity_for("planet")?)?;
    let (_, rotation, position) = place.to_scale_rotation_translation();
    Some(Placement { position, rotation })
}

fn upright(id: &str, site: Placement, at: DVec3) -> Value {
    let place = DMat4::from_rotation_translation(site.rotation, site.to_world(at));
    let place = from_matrix(place);
    let mut object = object(id, 0.0);
    object["transform"]["position"] = json!(place.position);
    object["transform"]["rotation"] = json!(place.rotation);
    object
}

/// An object that stays where the planet's site is as it starts.
fn placed(id: &str, at: DVec3) -> Value {
    let (position, turned) = start();
    let [x, y, z] = turned.map(|degrees| f64::from(degrees).to_radians());
    let planet = Placement {
        position,
        rotation: DQuat::from_euler(EulerRot::YXZ, y, x, z),
    };
    upright(id, planet.then(&site()), at)
}

/// An object of the planet's.
fn on_planet(id: &str, at: DVec3) -> Value {
    let mut object = upright(id, site(), at);
    object["parent"] = json!("planet");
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

/// A level with the planet, `ground` metres higher than its radius, and
/// these.
fn level_of(ground: f64, edits: Value, others: Vec<(Value, Value)>) -> Project {
    let one = ONE_GAME.lock().unwrap_or_else(|p| p.into_inner());
    let mut terrain = VoxelTerrainComponent::planet(RADIUS);
    terrain.gravity = 9.81;
    let mut terrain = json!(terrain);
    terrain["edits"] = json!({ "terrain": 0, "edits": edits });
    let layers = json!(VoxelTerrainLayersComponent::flat(ground));
    let (position, rotation) = start();
    let mut at = object("planet", 0.0);
    at["transform"]["position"] = json!(position.to_array());
    at["transform"]["rotation"] = json!(rotation);
    let mut objects = vec![at];
    let mut components = json!({
        "planet": [
            component("VoxelTerrainComponent", terrain),
            component("VoxelTerrainLayersComponent", layers),
        ],
    });
    for (object, its) in others {
        components[object["id"].as_str().expect("an id")] = its;
        objects.push(object);
    }
    let folder = tempfile::tempdir().expect("a folder");
    write(
        &folder.path().join("a.level"),
        &level(objects, components, json!({})),
    );
    pulsar_content::set_current(Some(ContentRoot::project(folder.path())));
    Project { folder, _one: one }
}

fn pond(size: f64, depth: f64) -> Value {
    json!([component(
        "FluidBodyComponent",
        json!({ "size": [size, size], "depth": depth })
    )])
}

/// A pond on the planet, held by walls.
fn dammed() -> Project {
    let mut objects = vec![(placed("pond", DVec3::Y * 1.5), pond(8.0, 3.0))];
    for (index, (middle, half_extents)) in walls().into_iter().enumerate() {
        let id = format!("wall-{index}");
        let half_extents = half_extents.to_array();
        let mut its = vec![component(
            "ColliderComponent",
            json!({ "half_extents": half_extents }),
        )];
        // The wall that goes, on every machine.
        if id == last_wall() {
            its.push(component(
                "ReplicationComponent",
                json!({ "replicated": true, "seen_by": "Everyone" }),
            ));
        }
        objects.push((placed(&id, middle), json!(its)));
    }
    level_of(0.0, json!([]), objects)
}

/// A cube of air in the planet's ground.
fn hole(at: DVec3, half_size: f64) -> Value {
    json!({
        "center": site().to_world(at).to_array(), "radius": half_size,
        "shape": "Cube", "op": "Remove", "material": 0,
    })
}

/// A pond in a pit 6 m wide, in ground 2 m high that holds it, and beyond
/// 6 m of land a valley 10 m wide and 4 m deeper.
fn dug() -> Project {
    let holes = json!([hole(DVec3::Y, 3.0), hole(VALLEY, 5.0)]);
    level_of(
        2.0,
        holes,
        vec![(on_planet("pond", DVec3::Y), pond(6.0, 4.0))],
    )
}

const VALLEY: DVec3 = DVec3::new(14.0, -1.0, 0.0);

/// Digs through the land between the pond and the valley.
fn dig_a_channel(game: &mut TickLoop) {
    let site = planet(game).expect("a planet").then(&site());
    let mut store = game.scene_store.write_traced();
    let world = &mut store.world;
    let terrain = world
        .query::<&VoxelTerrainComponent>()
        .next()
        .expect("ground")
        .0;
    for x in [4.0, 6.0, 8.0] {
        let [x, y, z] = site.to_world(DVec3::new(x, 0.5, 0.0)).to_array();
        let mut arguments: Vec<Box<dyn Any>> = vec![
            Box::new(x),
            Box::new(y),
            Box::new(z),
            Box::new(1.0),
            Box::new(0u32),
        ];
        let class = component_id::<VoxelTerrainComponent>();
        let dug = world.call_component_method(terrain, class, "fill_cube", &mut arguments);
        dug.unwrap_or_else(|error| panic!("it digs: {error:?}"));
    }
    assert!(wait_for_voxel_worlds(world, Duration::from_secs(60)));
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
    let Some(planet) = planet(game) else {
        return Vec::new();
    };
    let site = planet.then(&site());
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
    let project = dammed();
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
    let _project = dammed();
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

/// Where on the planet what is drawn of its water stands.
fn drawn(game: &TickLoop) -> Vec<DVec3> {
    let planet = planet(game).expect("a planet");
    let store = game.scene_store.read_traced();
    let world = &store.world;
    let surfaces = world.query::<&LiveSurface>();
    let places = surfaces.filter_map(|(object, _)| world_matrix_of(world, object));
    places
        .map(|place| planet.to_local(place.w_axis.truncate()))
        .collect()
}

/// Moves the planet as one step of its flight: 20 m/s, and round in a minute.
fn fly(game: &TickLoop) {
    let step = HEADLESS_STEP.as_secs_f64();
    let now = planet(game).expect("a planet");
    let axis = DVec3::new(0.3, 1.0, -0.2).normalize();
    let turn = DQuat::from_axis_angle(axis, step * TAU / 60.0);
    let next = DMat4::from_rotation_translation(
        (turn * now.rotation).normalize(),
        now.position + DVec3::new(12.0, -4.0, 15.5) * step,
    );
    let store = game.scene_store.write_traced();
    let planet = store.world.entity_for("planet").unwrap();
    set_world_transform(&store.world, planet, from_matrix(next));
}

/// Water on a planet that flies and turns does what it does on one that
/// stands still.
#[test]
fn a_planet_takes_its_water_along() {
    let _project = dug();
    let mut games = [game(), game()];
    for game in &mut games {
        game.request_level("a.level");
    }
    // The pit's sides are the blocks', not quite the points'.
    let is_full = |game: &TickLoop| {
        let surface = surface(game);
        let is_level = |level: &f64| (level - 1.0).abs() < 0.01;
        (30..=36).contains(&wet(game)) && surface.iter().flatten().all(is_level)
    };
    run_until(&mut games, "the pits are full", |g| g.iter().all(is_full));
    let step = |games: &mut [TickLoop; 2]| {
        fly(&games[1]);
        tick(games);
    };
    // Turned by 60 degrees, and 200 m on.
    let from = planet(&games[1]).unwrap();
    for _ in 0..600 {
        step(&mut games);
        assert!(is_full(&games[1]), "{:?}", surface(&games[1]));
    }
    assert!(planet(&games[1]).unwrap().position.distance(from.position) > 150.0);

    games.iter_mut().for_each(dig_a_channel);
    let mut most: f64 = 0.0;
    for tick in 0..600 {
        step(&mut games);
        let (far, only_one) = apart(&surface(&games[0]), &surface(&games[1]));
        most = most.max(far);
        assert!(far < 0.01 && only_one == 0, "{tick}: {far} m, {only_one}%");
    }
    let [still, flown] = [0, 1].map(|game| drawn(&games[game]));
    assert!(!still.is_empty() && still.len() == flown.len());
    let nearest = |at: &DVec3| {
        flown
            .iter()
            .map(|b| at.distance(*b))
            .fold(f64::MAX, f64::min)
    };
    let off = still.iter().map(nearest).fold(0.0, f64::max);
    assert!(off < 0.01, "the picture of it is {off} m off");
    println!("in ten seconds never more than {most} m apart");
    assert!(wet(&games[1]) > 100, "the valley fills: {}", wet(&games[1]));
}
