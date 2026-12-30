//! Painted trees are solid: characters, boxes and shots end on their trunks,
//! NPCs walk round them, and whoever is among the leaves goes through. The
//! foliage plugin knows no physics and no NPC: they meet through
//! `pulsar_solids`. (`vehicles.rs` has the car.)

use crate::common::session::session;

use std::path::Path;
use std::time::{Duration, Instant};

use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform};
use glam::DVec3;
use helio_foliage_api::{PlacedInstance, StoredFoliage, StoredType};
use installed_plugins::foliage_plugin::foliage_component::{stored, FoliageVolume};
use installed_plugins::meshes_plugin::helio_mesh_api::{MeshUpload, PackedVertex};
use installed_plugins::meshes_plugin::meshes_component::mesh_cache::{
    content_id_for_bytes, encode_asset, ImportedSurfaceMaterial, MeshAssetUpload, MeshLocalBounds,
    MeshMaterialSlot, MeshSection,
};
use installed_plugins::npcs_plugin::npcs_component::build::{needs_steps, NavmeshBuilder};
use installed_plugins::npcs_plugin::npcs_component::{navigation, NavmeshComponent};
use installed_plugins::physics_plugin;
use physics_api::world::{Filter, Hit, Ray};
use physics_plugin::{CharacterControllerComponent, ColliderComponent, RigidBodyComponent};
use pulsar_events::{EventHub, FlushPoint};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::{attach_value, tick_live_components, ComponentRuntimeState};

const TREE: &str = "tree.mesh";
const FOREST: &str = "trees.foliage";
const TRUNK: f64 = 0.2;

/// Writes a tree 5 m high: a trunk [`TRUNK`] thick to its middle, and leaves
/// 2 m round it from the ground up.
fn write_tree(path: &Path) {
    let (mut vertices, mut indices) = (Vec::new(), Vec::new());
    let mut quad = |corners: [[f32; 3]; 4]| {
        let base = vertices.len() as u32;
        vertices.extend(corners.map(|at| {
            PackedVertex::from_components(at, [0.0, 1.0, 0.0], [0.0; 2], [1.0, 0.0, 0.0], 1.0)
        }));
        indices.extend([0, 1, 2, 0, 2, 3].map(|corner| base + corner));
    };
    let round = |side: u32| {
        let (sin, cos) = (side as f32 * std::f32::consts::TAU / 16.0).sin_cos();
        [cos, sin].map(|v| v * TRUNK as f32)
    };
    for side in 0..16 {
        let ([ax, az], [bx, bz]) = (round(side), round(side + 1));
        quad([[ax, 0.0, az], [ax, 5.0, az], [bx, 5.0, bz], [bx, 0.0, bz]]);
        quad([
            [0.0, 5.0, 0.0],
            [ax, 5.0, az],
            [bx, 5.0, bz],
            [0.0, 5.0, 0.0],
        ]);
    }
    for leaf in 0..60 {
        let (sin, cos) = (leaf as f32 * 2.4).sin_cos();
        let (out, up) = (0.5 + (leaf % 4) as f32 * 0.5, 0.3 + leaf as f32 * 0.07);
        let (x, z) = (cos * out, sin * out);
        quad([
            [x, up, z],
            [x + 0.2, up, z],
            [x + 0.2, up + 0.2, z],
            [x, up + 0.2, z],
        ]);
    }
    let geometry = MeshUpload { vertices, indices };
    let asset = MeshAssetUpload {
        bounds: MeshLocalBounds::from_geometry(&geometry).unwrap(),
        sections: vec![MeshSection {
            first_index: 0,
            index_count: geometry.indices.len() as u32,
            material_slot: 0,
        }],
        material_slots: vec![MeshMaterialSlot {
            source_material: None,
            name: "tree".into(),
            surface: ImportedSurfaceMaterial::default(),
            material_asset: String::new(),
        }],
        settings: Default::default(),
        geometry,
    };
    let id = content_id_for_bytes(&asset.geometry);
    std::fs::write(path, encode_asset(&asset, id)).unwrap();
}

/// Writes [`FOREST`] in the project at `root`, with these trees.
pub(super) fn paint(root: &Path, trees: &[[f64; 2]]) {
    let kind = StoredType {
        mesh: TREE.into(),
        materials: String::new(),
        radius: 2.0,
        height: 5.0,
    };
    let plants = trees
        .iter()
        .enumerate()
        .map(|(i, &[x, z])| PlacedInstance::upright(0, [x, 0.0, z], i as f32 * 50.0, 1.0));
    write_tree(&root.join(TREE));
    let layer = StoredFoliage::build(128.0, vec![kind], plants);
    stored::save(&root.join(FOREST).display().to_string(), &layer).unwrap();
}

/// Puts what was painted on `object`, solid from then on.
pub(super) fn show(world: &mut World, object: Entity) -> Entity {
    let volume = attach_value(world, object, FoliageVolume::naming(FOREST.into())).unwrap();
    assert!(world.resolve_assets_blocking(Duration::from_secs(30)));
    // Their mesh is read off the frame.
    let until = Instant::now() + Duration::from_secs(30);
    let all = pulsar_solids::Region::around(DVec3::ZERO, DVec3::splat(400.0));
    loop {
        let mut blocks = Vec::new();
        for (_, placed) in pulsar_solids::sources(world) {
            placed.source.blocks(&all, &mut blocks);
        }
        if !blocks.is_empty() {
            return volume;
        }
        assert!(Instant::now() < until, "no tree became solid");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// A floor with its top at 0 and trees painted on it.
struct Level {
    world: World,
    trees: Entity,
    volume: Entity,
    state: ComponentRuntimeState,
    hub: EventHub,
    objects: usize,
    project: tempfile::TempDir,
}

impl Level {
    fn new(trees: &[[f64; 2]]) -> Self {
        let project = tempfile::tempdir().unwrap();
        engine_state::EngineContext::new().set_global();
        engine_state::set_project_path(project.path().display().to_string());
        paint(project.path(), trees);
        let mut world = World::new();
        world.attach_change_tracker(pulsar_scenedb::SharedChangeTracker::new());
        let nobody = world.spawn();
        let mut level = Self {
            world,
            trees: nobody,
            volume: nobody,
            state: ComponentRuntimeState::default(),
            hub: EventHub::new(),
            objects: 0,
            project,
        };
        let floor = level.object(DVec3::new(0.0, -0.5, 0.0));
        level.collider(floor, [500.0, 0.5, 500.0]);
        level.trees = level.object(DVec3::ZERO);
        level.volume = show(&mut level.world, level.trees);
        level
    }

    fn object(&mut self, position: DVec3) -> Entity {
        self.objects += 1;
        let name = format!("Object {}", self.objects);
        let object = SpawnObject::new(&name).with_id(&name);
        let object = self.world.spawn_object(object).unwrap();
        let mut transform = self.world.get_mut::<Transform>(object).unwrap();
        transform.get_mut().position = position.to_array();
        object
    }

    fn collider(&mut self, object: Entity, half_extents: [f32; 3]) {
        let collider = ColliderComponent {
            half_extents,
            ..ColliderComponent::default()
        };
        attach_value(&mut self.world, object, collider).unwrap();
    }

    /// A box a metre wide that has `velocity`.
    fn cube(&mut self, position: DVec3, velocity: [f32; 3]) -> Entity {
        let object = self.object(position);
        let body = RigidBodyComponent {
            linear_velocity: velocity,
            ..RigidBodyComponent::default()
        };
        attach_value(&mut self.world, object, body).unwrap();
        self.collider(object, [0.5; 3]);
        object
    }

    /// A character that walks along x.
    fn walker(&mut self, position: DVec3) -> Entity {
        let object = self.object(position);
        let mut controller = CharacterControllerComponent::default();
        controller.desired_velocity = [4.0, 0.0, 0.0];
        attach_value(&mut self.world, object, controller).unwrap();
        object
    }

    fn play(&mut self, seconds: f64) {
        for _ in 0..(seconds * 60.0) as usize {
            tick_live_components(&mut self.world, &self.hub, 1.0 / 60.0, 1, &mut self.state);
            self.hub.flush(FlushPoint::AfterSystems);
            physics_plugin::wait_idle(&self.state);
            // The ground a body needs is read off the frame.
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Play four seconds; how near each object came to its place on the ground.
    fn nearest<const N: usize>(&mut self, watched: [(Entity, [f64; 2]); N]) -> [f64; N] {
        let mut nearest = [f64::MAX; N];
        for _ in 0..240 {
            self.play(1.0 / 60.0);
            for ((object, [x, z]), nearest) in watched.iter().zip(&mut nearest) {
                let at = self.at(*object);
                *nearest = nearest.min((at.x - x).hypot(at.z - z));
            }
        }
        nearest
    }

    fn at(&self, object: Entity) -> DVec3 {
        DVec3::from(self.world.get::<Transform>(object).unwrap().load().position)
    }

    fn shot(&self, from: DVec3, way: DVec3) -> Option<Hit> {
        let physics = physics_api::world::of(&self.world).expect("it plays");
        let ray = Ray::new(from, way.as_vec3(), 1_000.0);
        physics.raycast(&ray, &Filter::default())
    }
}

/// How near the middle of a character comes to that of a trunk it walks at.
fn beside_a_trunk() -> f64 {
    TRUNK + f64::from(CharacterControllerComponent::default().radius)
}

#[test]
fn a_trunk_is_in_the_way_and_leaves_are_not() {
    let _session = session();
    let trees = [[0.0, 0.0], [0.0, 21.2], [0.0, 40.0]];
    let mut level = Level::new(&trees);
    let round = level.walker(DVec3::new(-5.0, 1.0, 0.0));
    // As far from the second trunk as its leaves reach.
    let through = level.walker(DVec3::new(-5.0, 1.0, 20.0));
    let thrown = level.cube(DVec3::new(-8.0, 1.5, 40.0), [40.0, 0.0, 0.0]);
    let [near, _] = level.nearest([(round, trees[0]), (through, trees[1])]);
    assert!((near - beside_a_trunk()).abs() < 0.06, "{near}");
    let [round, through, thrown] = [round, through, thrown].map(|object| level.at(object));
    assert!(
        round.x > 3.0 && round.z.abs() > 0.4,
        "it slid round the trunk: {round}"
    );
    assert!(
        through.x > 8.0 && (through.z - 20.0).abs() < 0.01,
        "the walker among leaves is at {through}"
    );
    assert!(thrown.x < 0.0, "the thrown box is at {thrown}");
}

#[test]
fn a_shot_ends_on_a_far_trunk_and_names_the_volume() {
    let _session = session();
    let mut level = Level::new(&[[300.0, 0.0]]);
    level.play(0.1);
    let hit = level.shot(DVec3::new(0.0, 1.5, 0.0), DVec3::X);
    let hit = hit.expect("the trunk");
    assert!(
        (hit.distance - (300.0 - TRUNK as f32)).abs() < 0.05,
        "{hit:?}"
    );
    assert_eq!(hit.object, Some(level.trees));
    assert!(hit.normal.x < -0.8, "{hit:?}");
    // Through the leaves beside it.
    let beside = level.shot(DVec3::new(0.0, 1.5, 0.7), DVec3::X);
    assert!(beside.is_none(), "{beside:?}");
}

/// A tree that is erased, or whose volume is switched off, is not there.
#[test]
fn an_erased_tree_stops_nobody() {
    let _session = session();
    let trees = [[0.0, 0.0], [0.0, 10.0]];
    let mut level = Level::new(&trees);
    // How near two who start anew come to the two trees.
    let walk = |level: &mut Level| {
        let walked = trees.map(|[x, z]| (level.walker(DVec3::new(x - 4.0, 1.0, z)), [x, z]));
        level.nearest(walked)
    };
    let is_there = |near: f64| (near - beside_a_trunk()).abs() < 0.06;
    let both = walk(&mut level);
    assert!(both.into_iter().all(is_there), "{both:?}");

    paint(level.project.path(), &trees[1..]);
    let file = level.project.path().join(FOREST);
    let file = stored::asset_of(&file.display().to_string());
    level.world.reload_asset(file);
    assert!(level.world.resolve_assets_blocking(Duration::from_secs(30)));
    let [erased, stays] = walk(&mut level);
    assert!(erased < 0.05 && is_there(stays), "{erased} {stays}");

    let volume = level.world.get_mut::<FoliageVolume>(level.volume);
    volume.unwrap().solid = false;
    let neither = walk(&mut level);
    assert!(neither.iter().all(|&near| near < 0.05), "{neither:?}");
}

#[test]
fn an_npc_walks_round_a_trunk() {
    let _session = session();
    // A row of trees too close to pass between, 16 m wide.
    let row: Vec<_> = (-8..=8).map(|z| [0.0, f64::from(z)]).collect();
    let mut level = Level::new(&row);
    let home = level.object(DVec3::ZERO);
    let navmesh = NavmeshComponent {
        size: [40.0, 20.0, 40.0],
        ..NavmeshComponent::default()
    };
    attach_value(&mut level.world, home, navmesh).unwrap();
    let mut builder = NavmeshBuilder::default();
    let mut way = |level: &mut Level| {
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            builder.update(&mut level.world);
            let now = navigation::of(&level.world);
            let settling = now.is_some_and(|now| now.read().is_settling());
            if builder.is_idle() && !settling && !needs_steps(&level.world) {
                break;
            }
            assert!(Instant::now() < until, "the navmesh never settled");
            std::thread::sleep(Duration::from_millis(1));
        }
        let navigation = navigation::of(&level.world).expect("a navmesh");
        let (from, to) = (DVec3::new(-5.0, 0.0, 0.0), DVec3::new(5.0, 0.0, 0.0));
        let route = navigation.read().route("", from, to).expect("a way");
        assert!(!route.partial);
        route.length
    };
    let round = way(&mut level);
    assert!(round > 18.0, "{round} m, round the row");
    let volume = level.world.get_mut::<FoliageVolume>(level.volume);
    volume.unwrap().solid = false;
    let straight = way(&mut level);
    assert!(straight < 10.5, "{straight} m, with nothing in the way");
}
