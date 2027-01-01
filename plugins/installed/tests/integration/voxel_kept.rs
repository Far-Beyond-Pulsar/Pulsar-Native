//! What was dug in a world that a server keeps is there when the next server
//! goes on, once and in the same order: the edits of a terrain and of a field
//! of rocks are saved apart from them, those the level brought are not.

use std::path::Path;
use std::time::{Duration, Instant};

use engine_backend::scene::lock::SceneLockExt as _;
use installed_plugins::voxel_plugin;
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::tick::TickLoop;
use pulsar_scenedb::Entity;
use serde_json::json;
use voxel_plugin::voxel_component::asteroids::append_rock_edits;
use voxel_plugin::voxel_component::data::{VoxelBrushEdit, VoxelBrushOp, VoxelBrushShape};
use voxel_plugin::voxel_component::runtime::wait_for_voxel_worlds;
use voxel_plugin::voxel_component::world::append_edits;
use voxel_plugin::voxel_component::{
    AsteroidFieldComponent, RockEdit, VoxelTerrainComponent, VoxelTerrainLayersComponent,
};

use crate::common::blueprint_game::{component, level, object, write};
use crate::common::session::session;

/// The level's own edits, which nobody is known to have made.
const BROUGHT: usize = 2;

fn hole(x: f64, z: f64) -> VoxelBrushEdit {
    VoxelBrushEdit {
        center: [x, 1.8, z],
        radius: 0.4,
        shape: VoxelBrushShape::Sphere,
        op: VoxelBrushOp::Remove,
        material: 0,
        height: 0.0,
    }
}

/// Level ground at 2 m that tells of its blocks and lets go of what hangs, and
/// a field of rocks.
fn write_level(project: &Path) {
    let mut ground = VoxelTerrainComponent::plane(256.0);
    (ground.falling, ground.block_events) = (true, true);
    let brought = (0..BROUGHT).map(|n| hole(-20.0, n as f64 * 3.0));
    ground.edits.extend(0, brought);
    let rocks = AsteroidFieldComponent {
        count: 8,
        shapes: 2,
        radius: 60.0,
        voxel_size: 2.0,
        ..AsteroidFieldComponent::default()
    };
    let layers = VoxelTerrainLayersComponent::flat(2.0);
    let components = json!({
        "ground": [
            component("VoxelTerrainComponent", json!(ground)),
            component("VoxelTerrainLayersComponent", json!(layers)),
        ],
        "rocks": [component("AsteroidFieldComponent", json!(rocks))],
    });
    let objects = vec![object("ground", 0.0), object("rocks", 5000.0)];
    let text = level(objects, components, json!({}));
    write(&project.join("a.level"), &text);
}

/// A server that keeps its world at `place`.
fn serve(place: &Path) -> TickLoop {
    pulsar_settings::register_all_settings(engine_state::settings::global_config());
    let mut game = TickLoop::new(TickMode::default(), 0);
    game.set_blocking_level_loads(true);
    let place = place.to_str().expect("a path");
    let is_known = game.keep_world(place, Duration::from_millis(50));
    if is_known.expect("a store") {
        assert!(game.request_kept_world());
    } else {
        game.request_level("a.level");
    }
    tick(&mut game);
    assert_eq!(game.current_level(), Some("a.level"));
    game
}

fn tick(game: &mut TickLoop) {
    game.tick_once();
    // As a dedicated server does.
    let mut store = game.scene_store.write_traced();
    pulsar_world_registry::install_scene_subsystems(&mut store);
    store.simulate();
}

/// Tick until what was dug is built and what hangs has come off.
fn settle(game: &mut TickLoop) {
    let until = Instant::now() + Duration::from_millis(500);
    while Instant::now() < until {
        tick(game);
        let world = &mut game.scene_store.write_traced().world;
        assert!(wait_for_voxel_worlds(world, Duration::from_secs(60)));
    }
}

fn change<T: pulsar_scenedb::Component + Clone, R>(
    game: &TickLoop,
    change: impl FnOnce(&mut pulsar_scenedb::World, Entity) -> R,
) -> R {
    let mut store = game.scene_store.write_traced();
    let entity = store.world.query::<&T>().next().expect("in the level").0;
    change(&mut store.world, entity)
}

fn dig(game: &TickLoop, edits: Vec<VoxelBrushEdit>) {
    change::<VoxelTerrainComponent, _>(game, |world, ground| {
        append_edits(world, ground, edits).expect("it can be dug")
    });
}

fn dig_rock(game: &TickLoop, rock: u32) {
    let edit = RockEdit {
        rock,
        centre: [0.0, 1.0, 0.0],
        radius: 4.0,
        material: 0,
    };
    change::<AsteroidFieldComponent, _>(game, |world, field| {
        append_rock_edits(world, field, vec![edit]).expect("it can be dug")
    });
}

/// All that must be the same in the next server.
#[derive(Debug, PartialEq)]
struct Dug {
    /// Of the terrain's size, of its other sizes, and what all come to.
    ground: (usize, usize, u64),
    /// The same with every bit of every edit.
    edits: serde_json::Value,
    rocks: serde_json::Value,
}

fn dug(game: &TickLoop) -> Dug {
    let ground = change::<VoxelTerrainComponent, _>(game, |world, ground| {
        let ground = world.get::<VoxelTerrainComponent>(ground).unwrap();
        ground.edits.clone()
    });
    let rocks = change::<AsteroidFieldComponent, _>(game, |world, field| {
        json!(world.get::<AsteroidFieldComponent>(field).unwrap().edits)
    });
    Dug {
        ground: (ground.len(), ground.set_aside(), ground.digest()),
        edits: json!(ground),
        rocks,
    }
}

fn blocks_told_of(game: &TickLoop) -> usize {
    change::<VoxelTerrainComponent, _>(game, |world, ground| {
        let ground = world.get::<VoxelTerrainComponent>(ground).unwrap();
        ground.pending_block_broken().len()
    })
}

#[test]
fn what_was_dug_is_there_for_the_next_server() {
    let _session = session();
    let project = tempfile::tempdir().expect("a folder");
    write_level(project.path());
    pulsar_content::set_current(Some(ContentRoot::project(project.path())));
    let place = project.path().join("world.db");

    let mut server = serve(&place);
    settle(&mut server);
    assert_eq!(dug(&server).ground.0, BROUGHT);
    for x in 0..20 {
        dig(&server, vec![hole(f64::from(x), 0.0)]);
        tick(&mut server);
    }
    dig_rock(&server, 1);
    settle(&mut server);
    let mut last = dug(&server);
    assert!(last.ground.0 >= BROUGHT + 20);
    server.end_session();
    drop(server);

    // Each goes on from the one before, and writes under a name of its own.
    for run in 0..3 {
        let mut server = serve(&place);
        assert_eq!(dug(&server), last, "in run {run}");
        for _ in 0..30 {
            assert_eq!(blocks_told_of(&server), 0, "they broke long ago");
            tick(&mut server);
        }
        settle(&mut server);
        assert_eq!(dug(&server), last, "nothing falls again in run {run}");
        if run == 1 {
            // What was dug on the old size waits for it.
            change::<VoxelTerrainComponent, _>(&server, |world, ground| {
                let mut ground = world.get_mut::<VoxelTerrainComponent>(ground).unwrap();
                ground.plane_size = 128.0;
            });
            settle(&mut server);
            assert_eq!(dug(&server).ground.0, 0, "another size");
        }
        dig(&server, vec![hole(3.0, 9.0 + f64::from(run) * 3.0)]);
        dig_rock(&server, 2);
        settle(&mut server);
        last = dug(&server);
        server.end_session();
    }
    assert!(last.ground.1 >= BROUGHT + 21, "of the first size");
}
