//! NPCs on voxel terrain: they walk on it, around its trees and around what
//! is dug out of it, in the editor and while playing. The NPC plugin knows no
//! terrain and the terrain no NPC: they meet through `pulsar_solids`.

use std::time::{Duration, Instant};

use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform};
use glam::DVec3;
use installed_plugins::{npcs_plugin, voxel_plugin};
use npcs_plugin::npcs_component::agent::{self, Goal, Status};
use npcs_plugin::npcs_component::build::{self, needs_steps, save, NavmeshBuilder};
use npcs_plugin::npcs_component::{navigation, NavAgentComponent, NavmeshComponent};
use pulsar_events::{EventHub, FlushPoint};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::{attach_value, tick_live_components, ComponentRuntimeState};
use voxel_plugin::voxel_component::{
    data::{VoxelBrushEdit, VoxelBrushOp, VoxelBrushShape},
    runtime::{wait_for_voxel_worlds, VoxelWorlds},
    world::append_edits,
    VoxelFeatureSpawn, VoxelTerrainComponent, VoxelTerrainLayersComponent,
};

/// Level ground at 2 m, `size` metres of it under a navmesh.
struct Level {
    world: World,
    terrain: Entity,
}

impl Level {
    fn new(size: f64, terrain: VoxelTerrainComponent) -> Self {
        let mut world = World::new();
        world.attach_change_tracker(pulsar_scenedb::SharedChangeTracker::new());
        let ground = world.spawn();
        let terrain = attach_value(&mut world, ground, terrain).unwrap();
        attach_value(&mut world, ground, VoxelTerrainLayersComponent::flat(2.0)).unwrap();
        let mut level = Self { world, terrain };
        let home = level.object("navmesh", DVec3::ZERO);
        let navmesh = NavmeshComponent {
            size: [size as f32, 20.0, size as f32],
            ..NavmeshComponent::default()
        };
        attach_value(&mut level.world, home, navmesh).unwrap();
        level
    }

    fn object(&mut self, name: &str, position: DVec3) -> Entity {
        let object = self
            .world
            .spawn_object(SpawnObject::new(name).with_id(name))
            .unwrap();
        self.world
            .get_mut::<Transform>(object)
            .unwrap()
            .get_mut()
            .position = position.to_array();
        object
    }

    fn dig(&mut self, at: DVec3, radius: f64) {
        let dug = VoxelBrushEdit {
            center: at.to_array(),
            radius,
            shape: VoxelBrushShape::Sphere,
            op: VoxelBrushOp::Remove,
            material: 0,
            height: 0.0,
        };
        append_edits(&mut self.world, self.terrain, vec![dug]).unwrap();
    }

    fn terrain_settles(&mut self) {
        let limit = Duration::from_secs(120);
        assert!(wait_for_voxel_worlds(&mut self.world, limit));
    }

    /// Step the builder as the editor does: when the world changed, and when
    /// the navmesh says it is not done.
    fn settle(&mut self, builder: &mut NavmeshBuilder) {
        let until = Instant::now() + Duration::from_secs(60);
        let mut seen = None;
        loop {
            if seen != Some(self.world.revision()) || needs_steps(&self.world) {
                seen = Some(self.world.revision());
                builder.update(&mut self.world);
            }
            let now = navigation::of(&self.world);
            if builder.is_idle() && !now.is_some_and(|n| n.read().is_settling()) {
                return;
            }
            assert!(Instant::now() < until, "the navmesh never settled");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn walk(&self, from: DVec3, to: DVec3) -> Option<f64> {
        let navigation = navigation::of(&self.world)?;
        let route = navigation.read().route("", from, to).ok()?;
        (!route.partial).then_some(route.length)
    }

    fn at(&self, object: Entity) -> DVec3 {
        let transform = self.world.get::<Transform>(object).unwrap().load();
        DVec3::from_array(transform.position)
    }
}

const WEST: DVec3 = DVec3::new(-12.0, 2.0, 0.3);
const EAST: DVec3 = DVec3::new(12.0, 2.0, 0.3);
const HOLE: DVec3 = DVec3::new(0.0, 2.0, 0.0);

#[test]
fn a_navmesh_follows_voxel_ground_and_is_read_again_as_it_was_saved() {
    let _session = crate::session::session();
    let project = tempfile::tempdir().unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().to_string_lossy().into_owned());
    let mut level = Level::new(40.0, VoxelTerrainComponent::plane(512.0));
    let mut builder = NavmeshBuilder::default();
    // Before there is any ground, and then as it arrives.
    level.settle(&mut builder);
    assert_eq!(level.walk(WEST, EAST), None);
    level.terrain_settles();
    level.settle(&mut builder);
    let straight = level.walk(WEST, EAST).expect("level ground");
    assert!((straight - 24.0).abs() < 0.1, "{straight}");

    let before = builder.built();
    level.dig(HOLE, 3.0);
    builder.update(&mut level.world);
    level.terrain_settles();
    level.settle(&mut builder);
    let around = level.walk(WEST, EAST).expect("around the hole");
    assert!((24.3..27.0).contains(&around), "{around}");
    let rebuilt = builder.built() - before;
    assert!((1..=4).contains(&rebuilt), "{rebuilt} tiles for one hole");

    assert_eq!(save(&mut level.world).len(), 1);
    let (_, saved) = level.world.query::<&NavmeshComponent>().next().unwrap();
    let saved = saved.clone();
    let mut terrain = VoxelTerrainComponent::plane(512.0);
    let (_, now) = level
        .world
        .query::<&VoxelTerrainComponent>()
        .next()
        .unwrap();
    terrain.edits = now.edits.clone();
    let mut again = Level::new(40.0, terrain);
    let (navmesh, _) = again.world.query::<&NavmeshComponent>().next().unwrap();
    again.world.insert(navmesh, saved);
    let mut builder = NavmeshBuilder::default();
    again.settle(&mut builder);
    again.terrain_settles();
    again.settle(&mut builder);
    assert_eq!(again.walk(WEST, EAST), Some(around));
    assert_eq!(builder.built(), 0, "the saved tiles are up to date");
}

#[test]
fn an_npc_walks_around_a_hole_dug_while_playing() {
    let _session = crate::session::session();
    let mut level = Level::new(40.0, VoxelTerrainComponent::plane(512.0));
    let npc = level.object("npc", WEST);
    let agent = attach_value(&mut level.world, npc, NavAgentComponent::default()).unwrap();
    agent::move_to(&mut level.world, agent, Goal::Point(EAST)).unwrap();
    let (hub, mut state) = (EventHub::new(), ComponentRuntimeState::default());
    // What the scene steps after the tick: the terrain's runtime.
    let mut worlds = VoxelWorlds::default();
    let frame = Duration::from_secs_f64(1.0 / 60.0);
    let mut play = |level: &mut Level| {
        let started = Instant::now();
        build::play(&mut level.world);
        tick_live_components(&mut level.world, &hub, 1.0 / 60.0, 1, &mut state);
        hub.flush(FlushPoint::AfterSystems);
        worlds.step(&mut level.world);
        let took = started.elapsed();
        std::thread::sleep(frame.saturating_sub(took));
        took
    };
    let limit = Instant::now() + Duration::from_secs(50);
    let mut longest = Duration::ZERO;
    while level.at(npc).x < -6.0 {
        assert!(Instant::now() < limit, "it never set off");
        play(&mut level);
    }
    for _ in 0..30 {
        longest = longest.max(play(&mut level));
    }
    println!("the longest frame of 30 before: {longest:?}");

    longest = Duration::ZERO;
    let dug = Instant::now();
    level.dig(HOLE, 3.0);
    while agent::ahead(&level.world, agent).len() < 2 {
        assert!(dug.elapsed() < Duration::from_secs(5), "it walks on");
        longest = longest.max(play(&mut level));
    }
    println!(
        "another way after {:?}, the longest frame {longest:?}",
        dug.elapsed()
    );
    let mut closest = f64::INFINITY;
    while agent::status(&level.world, agent) == Status::Moving {
        assert!(Instant::now() < limit, "it never arrived");
        play(&mut level);
        closest = closest.min((level.at(npc) - HOLE).with_y(0.0).length());
    }
    assert_eq!(agent::status(&level.world, agent), Status::Arrived);
    assert!(level.at(npc).distance(EAST) < 0.5);
    assert!(closest > 3.0, "{closest} m from the middle of the hole");
}

#[test]
fn trees_stand_in_the_way() {
    let _session = crate::session::session();
    // Oaks on every place there is for one.
    let woods = serde_json::json!({
        "growths": [{ "form": "Tree", "species": "Oak" }], "spacing_m": 8.0, "density": 1.0
    });
    let mut terrain = VoxelTerrainComponent::plane(512.0);
    terrain.features = vec![serde_json::from_value::<VoxelFeatureSpawn>(woods).unwrap()];
    let mut level = Level::new(40.0, terrain);
    let mut builder = NavmeshBuilder::default();
    level.terrain_settles();
    let started = Instant::now();
    level.settle(&mut builder);
    let tiles = builder.built();
    println!("{tiles} tiles of woods in {:?}", started.elapsed());

    // From anywhere to the other side there is a way, and not always straight.
    let mut bent = 0;
    for z in -15..=15 {
        let z = f64::from(z);
        let (from, to) = (DVec3::new(-18.0, 2.0, z), DVec3::new(18.0, 2.0, z));
        let way = level.walk(from, to);
        bent += usize::from(way.is_some_and(|way| way > 36.05));
    }
    assert!(bent > 5, "{bent} of 31 ways lead around a tree");
}
