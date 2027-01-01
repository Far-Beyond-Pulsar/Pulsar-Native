//! Digging in a multiplayer game: the server digs, its players have the same
//! ground, whenever they join, and cannot dig on their own.

use std::time::{Duration, Instant};

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::SceneWorldExt as _;
use glam::DVec3;
use installed_plugins::voxel_plugin;
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::tick::TickLoop;
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_scene_model::attachments;
use serde_json::json;
use voxel_plugin::voxel_component::asteroids::append_rock_edits;
use voxel_plugin::voxel_component::data::{VoxelBrushEdit, VoxelBrushOp, VoxelBrushShape};
use voxel_plugin::voxel_component::runtime::wait_for_voxel_worlds;
use voxel_plugin::voxel_component::world::{append_edits, terrain_world};
use voxel_plugin::voxel_component::{
    AsteroidFieldComponent, VoxelLayerKind, VoxelTerrainComponent, VoxelTerrainLayersComponent,
};

use crate::common::blueprint_game::{component, level, object, write};
use crate::common::session::session;

/// Level ground at 2 m that lets go of what hangs, and a field of rocks.
fn write_level(project: &std::path::Path) {
    let mut ground = VoxelTerrainComponent::plane(256.0);
    ground.falling = true;
    let rocks = AsteroidFieldComponent {
        count: 8,
        shapes: 2,
        radius: 60.0,
        voxel_size: 2.0,
        ..AsteroidFieldComponent::default()
    };
    let components = json!({
        "ground": [
            component("VoxelTerrainComponent", json!(ground)),
            component(
                "VoxelTerrainLayersComponent",
                json!(VoxelTerrainLayersComponent::flat(2.0))
            ),
        ],
        "rocks": [component("AsteroidFieldComponent", json!(rocks))],
    });
    let objects = vec![object("ground", 0.0), object("rocks", 5000.0)];
    write(
        &project.join("a.level"),
        &level(objects, components, json!({})),
    );
}

fn on(world: &World, object: &str, class: &str) -> Entity {
    let object = world.entity_for(object).expect("in the level");
    let instances = attachments::instances(world, object).into_iter();
    let is = |e: &Entity| attachments::meta(world, *e).is_some_and(|m| m.class_name == class);
    instances.into_iter().find(is).expect("it has one")
}

fn ground(world: &World) -> Entity {
    on(world, "ground", "VoxelTerrainComponent")
}

fn ball(center: [f64; 3], radius: f64, op: VoxelBrushOp) -> VoxelBrushEdit {
    VoxelBrushEdit {
        center,
        radius,
        shape: VoxelBrushShape::Sphere,
        op,
        material: if op == VoxelBrushOp::Add { 3 } else { 0 },
        height: 0.0,
    }
}

fn dig(game: &TickLoop, edits: Vec<VoxelBrushEdit>) -> Result<(), String> {
    let mut store = game.scene_store.write_traced();
    let ground = ground(&store.world);
    append_edits(&mut store.world, ground, edits)
}

fn edits(game: &TickLoop) -> usize {
    let store = game.scene_store.read_traced();
    let ground = ground(&store.world);
    (store.world.get::<VoxelTerrainComponent>(ground)).map_or(0, |terrain| terrain.edits.len())
}

/// What the ground is made of at some points, once it is built.
fn cells(game: &TickLoop, points: &[[f64; 3]]) -> Vec<u32> {
    let mut store = game.scene_store.write_traced();
    assert!(wait_for_voxel_worlds(
        &mut store.world,
        Duration::from_secs(60)
    ));
    let planet = terrain_world(&store.world, ground(&store.world)).expect("built");
    let at = |p: &[f64; 3]| {
        let (cell, _) = planet.grid().locate(DVec3::from_array(*p));
        planet.material(cell)
    };
    points.iter().map(at).collect()
}

fn game() -> TickLoop {
    pulsar_settings::register_all_settings(engine_state::settings::global_config());
    let mut game = TickLoop::new(TickMode::default(), 0);
    game.set_blocking_level_loads(true);
    game
}

fn run_until(games: &mut [TickLoop], what: &str, done: impl Fn(&[TickLoop]) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done(games) {
        assert!(Instant::now() < deadline, "timed out: {what}");
        for game in games.iter_mut() {
            game.tick_once();
            // As a game that draws and a dedicated server do.
            let mut store = game.scene_store.write_traced();
            pulsar_world_registry::install_scene_subsystems(&mut store);
            store.simulate();
        }
        std::thread::sleep(Duration::from_millis(3));
    }
}

#[test]
fn players_have_the_ground_the_server_dug() {
    let _session = session();
    let project = tempfile::tempdir().expect("a folder");
    write_level(project.path());
    pulsar_content::set_current(Some(ContentRoot::project(project.path())));

    let mut server = game();
    server.request_level("a.level");
    server.tick_once();
    let address = server
        .host(([127, 0, 0, 1], 0).into(), None)
        .expect("listens")
        .to_string();
    let join = || {
        let mut client = game();
        client.connect(&address, None).expect("connects");
        client
    };
    let playing = |g: &[TickLoop]| {
        let there = |game: &TickLoop| game.current_level() == Some("a.level");
        g.iter().all(there)
    };
    let mut games = vec![server, join()];
    run_until(&mut games, "the player loads the level", playing);

    // A block on a post: digging the post away lets it fall.
    let (hole, post, block) = ([20.0, 1.0, 0.0], [0.0, 3.0, 0.0], [0.0, 6.0, 0.0]);
    let points = [hole, post, block, [40.0, 1.0, 0.0]];
    let built: Vec<_> = (4..10)
        .map(|half| ball([0.0, f64::from(half) * 0.5, 0.0], 0.6, VoxelBrushOp::Add))
        .chain([ball(block, 1.5, VoxelBrushOp::Add)])
        .collect();
    let before = built.len();
    dig(&games[0], built).unwrap();
    run_until(&mut games, "the player has what was built", |g| {
        edits(&g[1]) == before
    });
    assert_eq!(cells(&games[1], &points), cells(&games[0], &points));
    let refused = dig(&games[1], vec![ball(hole, 1.0, VoxelBrushOp::Remove)]);
    assert!(refused.unwrap_err().contains("runs on the server"));
    assert_eq!(edits(&games[1]), before);

    let holes = [hole, post].map(|at| ball(at, 1.0, VoxelBrushOp::Remove));
    dig(&games[0], holes.to_vec()).unwrap();
    // The server finds what hangs, and only it.
    run_until(&mut games, "the block is out of the ground", |g| {
        edits(&g[0]) == before + 3 && edits(&g[1]) == before + 3
    });
    games.push(join());
    run_until(&mut games, "someone joins late", |g| {
        playing(g) && edits(&g[2]) == before + 3
    });
    let of_server = cells(&games[0], &points);
    assert_eq!(of_server[..3], [0, 0, 0]);
    assert_ne!(of_server[3], 0);
    for player in &games[1..] {
        assert_eq!(cells(player, &points), of_server);
    }

    // The rocks of a field, too.
    let rocks = |game: &TickLoop| {
        let store = game.scene_store.read_traced();
        let field = on(&store.world, "rocks", "AsteroidFieldComponent");
        let field = store.world.get::<AsteroidFieldComponent>(field);
        field.map(|field| field.edits.clone()).unwrap_or_default()
    };
    {
        let mut store = games[0].scene_store.write_traced();
        let field = on(&store.world, "rocks", "AsteroidFieldComponent");
        let edit = voxel_plugin::voxel_component::RockEdit {
            rock: 3,
            centre: [1.0, 2.0, -0.5],
            radius: 2.0,
            material: 0,
        };
        append_rock_edits(&mut store.world, field, vec![edit]).unwrap();
    }
    let dug = rocks(&games[0]);
    assert_eq!(dug.len(), 1);
    run_until(&mut games, "the rock is dug everywhere", |g| {
        g[1..].iter().all(|player| rocks(player) == dug)
    });
}

/// An older save is loaded while someone plays: what was dug after it is whole
/// again for them too, and for who joins later.
#[test]
fn an_older_save_takes_the_ground_back() {
    let _session = session();
    let project = tempfile::tempdir().expect("a folder");
    write_level(project.path());
    pulsar_content::set_current(Some(ContentRoot::project(project.path())));
    let mut server = game();
    server.set_save_dir(project.path().join("saves"));
    server.request_level("a.level");
    server.tick_once();
    let address = server
        .host(([127, 0, 0, 1], 0).into(), None)
        .expect("listens")
        .to_string();
    let join = || {
        let mut client = game();
        client.connect(&address, None).expect("connects");
        client
    };
    let mut games = vec![server, join()];
    run_until(&mut games, "the player loads the level", |g| {
        g[1].current_level() == Some("a.level")
    });

    let points: [[f64; 3]; 4] = std::array::from_fn(|n| [n as f64 * 10.0, 1.5, 0.0]);
    let hole = |n: usize| vec![ball(points[n], 1.0, VoxelBrushOp::Remove)];
    let open = |game: &TickLoop| cells(game, &points).iter().map(|c| *c == 0).collect();
    let all_have = |games: &mut Vec<TickLoop>, wanted: [bool; 4]| {
        let count = wanted.iter().filter(|dug| **dug).count();
        run_until(games, "all have the same edits", |g| {
            let has =
                |game: &TickLoop| game.current_level() == Some("a.level") && edits(game) == count;
            g.iter().all(has)
        });
        for game in games.iter() {
            let open: Vec<bool> = open(game);
            assert_eq!(open, wanted);
        }
    };
    dig(&games[0], hole(0)).unwrap();
    all_have(&mut games, [true, false, false, false]);
    games[0].save_game("one hole");
    let saves = games[0].save_store().expect("it has saves");
    run_until(&mut games, "it is saved", |_| {
        saves.info("one hole").is_ok()
    });
    dig(&games[0], [hole(1), hole(2)].concat()).unwrap();
    all_have(&mut games, [true, true, true, false]);

    games[0].load_game("one hole");
    all_have(&mut games, [true, false, false, false]);
    // As many as there were before it was loaded, but others.
    dig(&games[0], [hole(3), hole(2)].concat()).unwrap();
    all_have(&mut games, [true, false, true, true]);
    games.push(join());
    all_have(&mut games, [true, false, true, true]);
}

/// A storm moves the server's dunes, and its players walk on the same ones.
#[test]
fn players_have_the_dunes_the_storm_moved() {
    let _session = session();
    let project = tempfile::tempdir().expect("a folder");
    let mut desert = VoxelTerrainComponent::plane(4_000.0);
    desert.dune_speed = 60.0;
    let mut layers = VoxelTerrainLayersComponent::desert();
    layers.stack.layers.retain_mut(|layer| {
        layer.coverage = 1.0;
        layer.kind == VoxelLayerKind::Dunes
    });
    let components = json!({
        "ground": [
            component("VoxelTerrainComponent", json!(desert)),
            component("VoxelTerrainLayersComponent", json!(layers)),
        ],
        "wind": [component("WindComponent", json!({
            "direction": [1.0, 0.0, 0.0], "speed": 20.0, "follows_weather": false,
        }))],
    });
    let objects = vec![object("ground", 0.0), object("wind", 0.0)];
    write(
        &project.path().join("a.level"),
        &level(objects, components, json!({})),
    );
    pulsar_content::set_current(Some(ContentRoot::project(project.path())));

    let mut server = game();
    server.request_level("a.level");
    server.tick_once();
    let address = server
        .host(([127, 0, 0, 1], 0).into(), None)
        .expect("listens")
        .to_string();
    let mut client = game();
    client.connect(&address, None).expect("connects");
    let moved = |game: &TickLoop| {
        let store = game.scene_store.read_traced();
        let ground = store.world.query::<&VoxelTerrainComponent>().next();
        ground.map_or(0.0, |(_, terrain)| terrain.dunes_moved)
    };
    let mut games = [server, client];
    run_until(&mut games, "the player's dunes move", |g| {
        moved(&g[1]) > 0.5
    });
    // The storm is over.
    {
        let mut store = games[0].scene_store.write_traced();
        let terrain = ground(&store.world);
        let mut ground = store
            .world
            .get_mut::<VoxelTerrainComponent>(terrain)
            .unwrap();
        ground.dune_speed = 0.0;
    }
    let came = moved(&games[0]);
    run_until(&mut games, "the player has all of it", |g| {
        moved(&g[1]) == came
    });
    assert_eq!(moved(&games[0]), came);
    let points: Vec<_> = (0..400)
        .map(|n| [f64::from(n) - 200.0, f64::from(n % 20) - 8.0, 3.0])
        .collect();
    let [of_server, of_player] = [0, 1].map(|n| cells(&games[n], &points));
    assert_eq!(of_server, of_player);
    assert!(of_server.contains(&0) && of_server.iter().any(|c| *c != 0));
    let store = games[1].scene_store.read_traced();
    let planet = terrain_world(&store.world, ground(&store.world)).unwrap();
    assert!(planet.drift() > 0, "{came} m");
}
