//! Physics on voxel ground: bodies and characters stand on it, blocks and
//! smooth ground alike, and fall into what is dug under them. The physics
//! plugin knows no terrain and the terrain no body: they meet through
//! `pulsar_solids`.

use crate::common::session::session;

use std::time::Duration;

use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform};
use glam::DVec3;
use installed_plugins::{physics_plugin, voxel_plugin};
use physics_api::world::{Filter, Ray};
use physics_plugin::{
    CharacterControllerComponent, ColliderComponent, ColliderShape, RigidBodyComponent,
};
use pulsar_content::ContentRoot;
use pulsar_events::{EventHub, FlushPoint};
use pulsar_scenedb::{Entity, World};
use pulsar_solids::{sources, ColumnArea, SolidColumns};
use pulsar_world_registry::{attach_value, tick_live_components, ComponentRuntimeState};
use voxel_plugin::voxel_component::{
    data::{VoxelBrushEdit, VoxelBrushOp, VoxelBrushShape},
    runtime::{wait_for_voxel_worlds, VoxelTerrainRuntime},
    world::append_edits,
    VoxelSurface, VoxelTerrainComponent, VoxelTerrainLayersComponent,
};

struct Level {
    world: World,
    terrain: Entity,
    state: ComponentRuntimeState,
    hub: EventHub,
    objects: usize,
}

impl Level {
    /// Level ground at 2 m, with `edits`.
    fn new(surface: VoxelSurface, edits: impl Iterator<Item = VoxelBrushEdit>) -> Self {
        let mut world = World::new();
        let ground = world.spawn();
        let mut component = VoxelTerrainComponent::plane(512.0);
        component.surface = surface;
        edits.for_each(|edit| component.edits.push(0, edit));
        let terrain = attach_value(&mut world, ground, component).unwrap();
        attach_value(&mut world, ground, VoxelTerrainLayersComponent::flat(2.0)).unwrap();
        let mut level = Self {
            world,
            terrain,
            state: ComponentRuntimeState::default(),
            hub: EventHub::new(),
            objects: 0,
        };
        level.settle();
        level
    }

    /// The terrain is as edited.
    fn settle(&mut self) {
        assert!(wait_for_voxel_worlds(
            &mut self.world,
            Duration::from_secs(120)
        ));
    }

    fn object(&mut self, position: DVec3) -> Entity {
        self.objects += 1;
        let name = format!("Object {}", self.objects);
        let object = self
            .world
            .spawn_object(SpawnObject::new(&name).with_id(&name))
            .unwrap();
        self.world
            .get_mut::<Transform>(object)
            .unwrap()
            .get_mut()
            .position = position.to_array();
        object
    }

    /// A box a metre wide.
    fn cube(&mut self, position: DVec3) -> Entity {
        let object = self.object(position);
        attach_value(&mut self.world, object, RigidBodyComponent::default()).unwrap();
        let collider = ColliderComponent {
            half_extents: [0.5; 3],
            ..ColliderComponent::default()
        };
        attach_value(&mut self.world, object, collider).unwrap();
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

    fn at(&self, object: Entity) -> DVec3 {
        let transform = self.world.get::<Transform>(object).unwrap().load();
        DVec3::from_array(transform.position)
    }

    fn dig(&mut self, center: DVec3, radius: f64) {
        let dug = VoxelBrushEdit {
            center: center.to_array(),
            radius,
            shape: VoxelBrushShape::Cube,
            op: VoxelBrushOp::Remove,
            material: 0,
            height: 0.0,
        };
        append_edits(&mut self.world, self.terrain, vec![dug]).unwrap();
        self.settle();
    }
}

#[test]
fn bodies_and_characters_stand_on_voxel_ground_until_it_is_dug() {
    let _session = session();
    for surface in [VoxelSurface::Blocks, VoxelSurface::Smooth] {
        let mut level = Level::new(surface, std::iter::empty());
        let cube = level.cube(DVec3::new(0.0, 5.0, 0.0));
        let walker = level.object(DVec3::new(6.0, 4.0, 0.0));
        let controller = CharacterControllerComponent::default();
        let stands = 2.0 + f64::from(controller.height) * 0.5;
        let controller = attach_value(&mut level.world, walker, controller).unwrap();
        level.play(3.0);
        let (rests, stood) = (level.at(cube), level.at(walker));
        assert!(
            (rests.y - 2.5).abs() < 0.06,
            "{surface:?}: the box is at {rests}"
        );
        assert!(
            (stood.y - stands).abs() < 0.12,
            "{surface:?}: the character is at {stood}"
        );

        // It walks over the seams of a dozen blocks.
        level
            .world
            .get_mut::<CharacterControllerComponent>(controller)
            .unwrap()
            .desired_velocity = [4.0, 0.0, 0.0];
        level.play(4.0);
        let walked = level.at(walker);
        assert!(
            walked.x > stood.x + 15.0,
            "{surface:?}: the character is at {walked}"
        );
        assert!(
            (walked.y - stood.y).abs() < 0.06,
            "{surface:?}: the character is at {walked}"
        );
        assert!(
            (level.at(cube) - rests).length() < 0.01,
            "{surface:?}: the box lay still"
        );

        // Down to -1 m under the box, asleep by now.
        level.dig(DVec3::new(0.0, 0.5, 0.0), 1.5);
        level.play(3.0);
        let fell = level.at(cube);
        assert!(
            (fell.y + 0.5).abs() < 0.1,
            "{surface:?}: the box is at {fell}"
        );
    }
}

/// A shot across the level ends on the terrain, hundreds of metres from
/// anything that moves, on the block that is there after a dig.
#[test]
fn a_far_ray_ends_on_voxel_ground() {
    let _session = session();
    let mut level = Level::new(VoxelSurface::Blocks, std::iter::empty());
    let cube = level.cube(DVec3::new(0.0, 5.0, 0.0));
    level.play(1.0);
    let ray = |level: &Level, from: DVec3, to: DVec3| {
        let physics = physics_api::world::of(&level.world).expect("it plays");
        let way = (to - from).normalize().as_vec3();
        physics.raycast(&Ray::new(from, way, 1_000.0), &Filter::default())
    };
    let (from, to) = (DVec3::new(-200.0, 32.0, 0.05), DVec3::new(100.0, 2.0, 0.05));
    let hit = ray(&level, from, to).expect("the ground");
    assert!(hit.point.distance(to) < 0.01, "{hit:?}");
    assert!(hit.object.is_some_and(|object| object != cube));
    assert!(hit.normal.y > 0.99, "{hit:?}");

    // Into a pit two metres deep it goes on.
    level.dig(to, 2.0);
    level.play(0.1);
    let hit = ray(&level, from, to).expect("the pit's side or floor");
    assert!(hit.point.y < 1.9 && hit.point.x > to.x, "{hit:?}");
    // The box is met first where it lies in the way.
    let rests = level.at(cube);
    let hit = ray(&level, rests + DVec3::new(-150.0, 1.0, 0.0), rests).expect("the box");
    assert_eq!(hit.object, Some(cube));
}

/// The ground under a body is a collider too, and what simulates on solid
/// ground (water) hears of it from the terrain alone.
#[test]
fn ground_under_a_body_is_told_of_once() {
    let _session = session();
    let mut level = Level::new(VoxelSurface::Blocks, std::iter::empty());
    level.cube(DVec3::new(0.0, 3.0, 0.0));
    level.play(1.0);
    // Physics tells of its fixed colliders again after a new one.
    let slab = level.object(DVec3::new(3.0, 5.0, 0.0));
    let collider = ColliderComponent {
        half_extents: [0.5; 3],
        ..ColliderComponent::default()
    };
    attach_value(&mut level.world, slab, collider).unwrap();
    level.play(0.5);

    // One column under the box, one under the slab.
    let area = ColumnArea {
        min: [-1.5, -1.5],
        cell: 3.0,
        size: [2, 1],
    };
    let mut tops: Vec<(&str, Vec<f64>)> = sources(&level.world)
        .into_iter()
        .map(|(name, placed)| {
            let mut columns = SolidColumns::default();
            assert!(placed.source.columns(&area, &mut columns), "{name}");
            let mut tops = Vec::new();
            columns.open(area.len(), |open| {
                tops.push(open.last().map_or(f64::NEG_INFINITY, |span| span[0]));
            });
            (name, tops)
        })
        .collect();
    tops.sort_by(|a, b| a.1[0].total_cmp(&b.1[0]));
    let [(_, bodies), (_, terrain)] = &tops[..] else {
        panic!("a terrain and the colliders: {tops:?}");
    };
    assert_eq!(bodies[0], f64::NEG_INFINITY, "{tops:?}");
    assert!((bodies[1] - 5.5).abs() < 1e-3, "{tops:?}");
    assert!(
        terrain.iter().all(|top| (top - 2.0).abs() < 0.11),
        "{tops:?}"
    );
}

/// The plan's measure: ground with 100,000 edits holds what falls on it.
#[test]
fn a_hundred_thousand_edits_hold_what_falls_on_them() {
    let _session = session();
    let edit = |n: usize| VoxelBrushEdit {
        center: [
            (n as f64 * 0.618_034).fract() * 40.0 - 20.0,
            2.0 + (n % 9) as f64 * 0.1 - 0.6,
            (n as f64 * 0.754_878).fract() * 40.0 - 20.0,
        ],
        radius: 0.15 + (n % 4) as f64 * 0.1,
        shape: [VoxelBrushShape::Sphere, VoxelBrushShape::Cube][n % 2],
        op: [VoxelBrushOp::Remove, VoxelBrushOp::Add][n % 3 % 2],
        material: 1 + (n % 9) as u32,
        height: 0.0,
    };
    let mut level = Level::new(VoxelSurface::Blocks, (0..100_000).map(edit));
    let cubes: Vec<Entity> = (0..64)
        .map(|n| {
            let (x, z) = (f64::from(n % 8) - 3.5, f64::from(n / 8) - 3.5);
            level.cube(DVec3::new(x * 4.7, 6.0, z * 4.7))
        })
        .collect();
    level.play(5.0);
    let runtime = VoxelTerrainRuntime::of(&level.world, level.terrain).unwrap();
    assert_eq!(runtime.world().unwrap().edits().len(), 100_000);
    // Holes reach down to 0.95 m and heaps up to 2.65 m; a box lies on a side,
    // an edge or a corner.
    let rest: Vec<DVec3> = cubes.iter().map(|&cube| level.at(cube)).collect();
    level.play(1.0);
    for (cube, was) in cubes.into_iter().zip(rest) {
        let at = level.at(cube);
        assert!((1.4..3.6).contains(&at.y), "a box is at {at}");
        assert!((at - was).length() < 0.05, "a box moved from {was} to {at}");
    }
}

/// What a dig leaves hanging falls to the ground, in a level with no physics
/// component, and lies there as the ground's shape has it.
#[test]
fn a_block_whose_stem_is_dug_falls_to_the_ground() {
    let _session = session();
    let add = |center: [f64; 3], radius: f64| VoxelBrushEdit {
        center,
        radius,
        shape: VoxelBrushShape::Cube,
        op: VoxelBrushOp::Add,
        material: 4,
        height: 0.0,
    };
    for surface in [VoxelSurface::Blocks, VoxelSurface::Smooth] {
        // 2 m wide, 4 m up, on a stem that is not under its middle: whole, it
        // leans and still holds.
        let edits = [add([0.6, 4.0, 0.0], 2.0), add([0.0, 7.0, 0.0], 1.0)];
        let mut level = Level::new(surface, edits.into_iter());
        level.play(0.5);
        level.dig(DVec3::new(0.0, 4.0, 0.0), 2.0);
        // Looked for, found, and the ground without it.
        for _ in 0..100 {
            level.play(0.1);
            level.settle();
            let runtime = VoxelTerrainRuntime::of(&level.world, level.terrain).unwrap();
            if !runtime.fallen().is_empty() {
                break;
            }
        }
        let mut last = Vec::new();
        for _ in 0..30 {
            level.play(1.0);
            let terrain = level.world.get::<VoxelTerrainComponent>(level.terrain);
            last = terrain.unwrap().fallen.clone();
            if !last.is_empty() && last.iter().all(|piece| piece.rests) {
                break;
            }
        }
        assert!(
            last.iter().all(|piece| piece.rests),
            "{surface:?}: {last:?}"
        );
        assert!(!last.is_empty(), "{surface:?}: nothing fell");
    }
}

/// Voxel materials, physics materials and sounds name what things are made of
/// alike, and none of them knows the others.
#[test]
fn every_voxel_material_is_of_a_surface_type_that_physics_knows() {
    let _session = session();
    use physics_plugin::assets::material::SurfaceType;
    use voxel_plugin::voxel_component::materials::{built_in, surface_of};
    for (id, name) in built_in() {
        let surface = surface_of(id);
        let is_known = SurfaceType::ALL.iter().any(|known| known.id() == surface);
        assert!(
            is_known || surface == pulsar_solids::UNNAMED,
            "{name}: {surface}"
        );
    }
}

/// A walk from a floor made of a mesh onto voxel ground, through a tunnel with a
/// hand's width over the head, up voxel stairs, and all of it back.
#[test]
fn a_character_walks_from_a_mesh_floor_through_a_voxel_tunnel_up_stairs_and_back() {
    let _session = session();
    let project = tempfile::tempdir().unwrap();
    let cube = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../vendor/meshes/component/primitives/SM_Cube.mesh"
    );
    std::fs::copy(cube, project.path().join("floor.mesh")).unwrap();
    let content = ContentRoot::project(project.path());
    pulsar_game::standalone::prepare_engine(&content).unwrap();
    pulsar_content::set_current(Some(content));
    let reach = engine_backend::scene::asset_geometry::asset_geometry("floor.mesh").unwrap();
    let half = reach.vertices[0][1].abs();

    let block = |center: [f64; 3], radius: f64, op: VoxelBrushOp| VoxelBrushEdit {
        center,
        radius,
        shape: VoxelBrushShape::Cube,
        op,
        material: if op == VoxelBrushOp::Add { 4 } else { 0 },
        height: 0.0,
    };
    // No ground from x -11 to -1, where the mesh is the floor.
    let mut edits = vec![block([-6.0, 2.0, 0.0], 5.0, VoxelBrushOp::Remove)];
    // A tunnel from x 3 to 7, 1.2 m wide and 1.9 m high.
    edits.push(block([5.0, 5.9, 0.0], 2.0, VoxelBrushOp::Add));
    for x in [4.0, 6.0] {
        for z in [-1.6, 1.6] {
            edits.push(block([x, 3.0, z], 1.0, VoxelBrushOp::Add));
        }
    }
    // Five steps of 0.2 m, from x 10 on, up to 3 m.
    for n in 0..5 {
        let (x, top) = (10.0 + f64::from(n) * 0.5, 2.2 + f64::from(n) * 0.2);
        edits.push(block([x + 1.5, top - 1.5, 0.0], 1.5, VoxelBrushOp::Add));
    }
    let mut level = Level::new(VoxelSurface::Blocks, edits.into_iter());

    // The mesh, 10 m square, its top flush with the ground.
    let floor = level.object(DVec3::new(-6.0, 1.75, 0.0));
    level
        .world
        .get_mut::<Transform>(floor)
        .unwrap()
        .get_mut()
        .scale = [5.0 / half, 0.25 / half, 5.0 / half];
    let mut mesh = ColliderComponent {
        shape: ColliderShape::TriangleMesh,
        ..ColliderComponent::default()
    };
    mesh.mesh.0 = "floor.mesh".into();
    attach_value(&mut level.world, floor, mesh).unwrap();
    level.play(1.0);

    let walker = level.object(DVec3::new(-6.0, 3.0, 0.0));
    let controller = CharacterControllerComponent::default();
    let half_height = f64::from(controller.height) * 0.5;
    let controller = attach_value(&mut level.world, walker, controller).unwrap();
    level.play(1.0);
    let stood = level.at(walker);
    assert!(
        (stood.y - (2.0 + half_height)).abs() < 0.12,
        "on the mesh: {stood}"
    );

    for (speed, end) in [(4.0_f32, 13.5), (-4.0, -8.0)] {
        level
            .world
            .get_mut::<CharacterControllerComponent>(controller)
            .unwrap()
            .desired_velocity = [speed, 0.0, 0.0];
        let ahead = f64::from(speed.signum());
        let mut steps = 0;
        while (end - level.at(walker).x) * ahead > 0.0 {
            steps += 1;
            assert!(steps < 100, "it snags at {}", level.at(walker));
            level.play(0.1);
            let at = level.at(walker);
            let feet = at.y - half_height;
            if at.x < 9.5 {
                assert!((feet - 2.0).abs() < 0.12, "off the floor: {at}");
            } else if at.x > 13.0 {
                assert!((feet - 3.0).abs() < 0.15, "not on the top step: {at}");
            } else {
                assert!((1.85..3.25).contains(&feet), "off the stairs: {at}");
            }
        }
    }
}

/// A walker of `height` from x 0 towards `end` along the x axis, over ground at
/// 2 m, and where its feet were on the way. It stops when it is there, or
/// after 10 s.
fn walk_along(level: &mut Level, height: f32, end: f64) -> (DVec3, f64, f64) {
    let walker = level.object(DVec3::new(0.0, 2.1 + f64::from(height) * 0.5, 0.0));
    let mut controller = CharacterControllerComponent::default();
    controller.height = height;
    let half_height = f64::from(height) * 0.5;
    let controller = attach_value(&mut level.world, walker, controller).unwrap();
    level.play(1.0);
    level
        .world
        .get_mut::<CharacterControllerComponent>(controller)
        .unwrap()
        .desired_velocity = [3.0, 0.0, 0.0];
    let (mut lowest, mut highest) = (f64::INFINITY, f64::NEG_INFINITY);
    for _ in 0..100 {
        level.play(0.1);
        let feet = level.at(walker).y - half_height;
        lowest = lowest.min(feet);
        highest = highest.max(feet);
        if level.at(walker).x >= end {
            break;
        }
    }
    let at = level.at(walker);
    level.world.despawn_tree(walker);
    level.play(0.1);
    (at, lowest, highest)
}

/// A tunnel 1.4 m high lets a walker of 1.2 m through, and stops one who
/// stands 1.8 m tall at its mouth.
#[test]
fn a_low_voxel_tunnel_lets_only_the_short_through() {
    let _session = session();
    let block = |center: [f64; 3], radius: f64| VoxelBrushEdit {
        center,
        radius,
        shape: VoxelBrushShape::Cube,
        op: VoxelBrushOp::Add,
        material: 4,
        height: 0.0,
    };
    for surface in [VoxelSurface::Blocks, VoxelSurface::Smooth] {
        // From x 3 to 7, under a roof at 3.4 m, between walls 1.2 m apart.
        let mut edits = vec![block([5.0, 5.4, 0.0], 2.0)];
        for x in [4.0, 6.0] {
            for z in [-1.6, 1.6] {
                edits.push(block([x, 2.5, z], 1.0));
            }
        }
        let mut level = Level::new(surface, edits.into_iter());
        let (short, lowest, highest) = walk_along(&mut level, 1.2, 9.0);
        assert!(short.x >= 9.0, "{surface:?}: it snags at {short}");
        assert!(
            lowest > 1.85 && highest < 2.15,
            "{surface:?}: off the floor, {lowest} to {highest}"
        );
        let (tall, ..) = walk_along(&mut level, 1.8, 9.0);
        assert!(
            tall.x < 3.1,
            "{surface:?}: it went in under the roof: {tall}"
        );
    }
}

/// A cave dug through a hill, its floor and roof made of overlapping hollows,
/// is walked from one end to the other.
#[test]
fn a_character_walks_through_a_dug_cave() {
    let _session = session();
    let edit = |center: [f64; 3], radius: f64, shape, op| VoxelBrushEdit {
        center,
        radius,
        shape,
        op,
        material: if op == VoxelBrushOp::Add { 4 } else { 0 },
        height: 0.0,
    };
    for surface in [VoxelSurface::Blocks, VoxelSurface::Smooth] {
        // A hill from x 2 to 10 and up to 7 m.
        let mut edits = vec![edit(
            [6.0, 4.0, 0.0],
            4.0,
            VoxelBrushShape::Cube,
            VoxelBrushOp::Add,
        )];
        // Hollows 1.5 m around, a metre apart, winding a little: their floors
        // dip below the ground between them.
        for n in 0..11 {
            let (x, z) = (1.0 + f64::from(n), if n % 2 == 0 { 0.2 } else { -0.2 });
            edits.push(edit(
                [x, 3.4, z],
                1.5,
                VoxelBrushShape::Sphere,
                VoxelBrushOp::Remove,
            ));
        }
        let mut level = Level::new(surface, edits.into_iter());
        let (at, lowest, highest) = walk_along(&mut level, 1.8, 12.0);
        assert!(at.x >= 12.0, "{surface:?}: it snags at {at}");
        assert!(
            lowest > 1.7 && highest < 2.5,
            "{surface:?}: off the cave floor, {lowest} to {highest}"
        );
    }
}

/// A terrain that gives its pieces a lifetime takes them away when it is over.
#[test]
fn a_fallen_piece_is_gone_after_its_lifetime() {
    let _session = session();
    let add = |center: [f64; 3], radius: f64| VoxelBrushEdit {
        center,
        radius,
        shape: VoxelBrushShape::Cube,
        op: VoxelBrushOp::Add,
        material: 4,
        height: 0.0,
    };
    let edits = [add([0.6, 4.0, 0.0], 2.0), add([0.0, 7.0, 0.0], 1.0)];
    let mut level = Level::new(VoxelSurface::Blocks, edits.into_iter());
    level
        .world
        .get_mut::<VoxelTerrainComponent>(level.terrain)
        .unwrap()
        .piece_lifetime = 5.0;
    level.play(0.5);
    level.dig(DVec3::new(0.0, 4.0, 0.0), 2.0);
    let pieces = |level: &Level| {
        let runtime = VoxelTerrainRuntime::of(&level.world, level.terrain).unwrap();
        let kept = level.world.get::<VoxelTerrainComponent>(level.terrain);
        (runtime.fallen().len(), kept.unwrap().fallen.len())
    };
    for _ in 0..100 {
        level.play(0.1);
        level.settle();
        if pieces(&level).0 > 0 {
            break;
        }
    }
    level.play(1.0);
    let (there, kept) = pieces(&level);
    assert!(
        there > 0 && kept == there,
        "a second old: {there}, {kept} kept"
    );
    level.play(6.0);
    assert_eq!(pieces(&level), (0, 0), "its lifetime is over");
}

/// Thirty blocks are cut off their stems one after another. No more pieces
/// than the terrain allows are there at any time, and what is left comes to
/// rest. It prints what a frame of it costs the game.
#[test]
fn pieces_of_sustained_digging_stay_few_and_come_to_rest() {
    let _session = session();
    let block = |center: [f64; 3], radius: f64| VoxelBrushEdit {
        center,
        radius,
        shape: VoxelBrushShape::Cube,
        op: VoxelBrushOp::Add,
        material: 4,
        height: 0.0,
    };
    const BLOCKS: usize = 30;
    const MOST: usize = 8;
    // Blocks 2 m wide on stems of 1 m, 4 m apart, ten to a row.
    let at = |n: usize| [(n % 10) as f64 * 4.0, 0.0, (n / 10) as f64 * 4.0];
    let edits = (0..BLOCKS).flat_map(|n| {
        let [x, _, z] = at(n);
        [block([x, 2.5, z], 0.5), block([x, 4.0, z], 1.0)]
    });
    let mut level = Level::new(VoxelSurface::Blocks, edits);
    level
        .world
        .get_mut::<VoxelTerrainComponent>(level.terrain)
        .unwrap()
        .most_pieces = MOST as u32;
    level.play(0.5);
    let pieces = |level: &Level| {
        let runtime = VoxelTerrainRuntime::of(&level.world, level.terrain).unwrap();
        runtime.fallen().len()
    };
    let (mut most, mut frames) = (0, Vec::new());
    let frame = |level: &mut Level, frames: &mut Vec<Duration>| {
        let start = std::time::Instant::now();
        tick_live_components(
            &mut level.world,
            &level.hub,
            1.0 / 60.0,
            1,
            &mut level.state,
        );
        level.hub.flush(FlushPoint::AfterSystems);
        physics_plugin::wait_idle(&level.state);
        frames.push(start.elapsed());
        std::thread::sleep(Duration::from_millis(1));
    };
    for n in 0..BLOCKS {
        let [x, _, z] = at(n);
        level.dig(DVec3::new(x, 2.5, z), 0.5);
        for _ in 0..30 {
            frame(&mut level, &mut frames);
            level.settle();
            most = most.max(pieces(&level));
        }
    }
    for _ in 0..600 {
        frame(&mut level, &mut frames);
        level.settle();
        most = most.max(pieces(&level));
    }
    assert_eq!(most, MOST, "pieces there at once");
    let kept = level
        .world
        .get::<VoxelTerrainComponent>(level.terrain)
        .unwrap();
    assert_eq!(kept.fallen.len(), MOST);
    let falling = kept.fallen.iter().filter(|piece| !piece.rests).count();
    assert_eq!(falling, 0, "still falling after 10 s");
    frames.sort();
    let at = |part: usize| frames[(frames.len() - 1) * part / 100];
    println!(
        "{} frames: median {:?}, 99th {:?}, worst {:?}",
        frames.len(),
        at(50),
        at(99),
        at(100)
    );
}
