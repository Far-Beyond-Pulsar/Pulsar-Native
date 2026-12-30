//! What a plugin pays to use another plugin through its api, at the size of a
//! big level: [`MANY`] objects. A call allocates nothing once its buffers are
//! warm (what still does says how often), and reading or writing a component
//! costs about what it costs its own plugin. Run it optimized: an unoptimized
//! build checks no times, and does not see what the implementation libraries
//! allocate.
//!
//! Every `api` contract of the installed plugins has a case here or a reason in
//! [`NOT_MEASURED`]: a new one fails until it has.
//!
//! ```text
//! cargo test --release -p installed_plugins --test plugin_api_costs -- --nocapture
//! ```

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::hint::black_box;
use std::path::Path;
use std::time::{Duration, Instant};

use character_api::Character;
use character_plugin::CharacterComponent;
use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform};
use engine_fs::virtual_fs;
use glam::{DVec3, Vec3};
use installed_plugins::splines_plugin::splines_component::SplineComponent;
use installed_plugins::sprites_plugin::sprites_component::SpriteComponent;
use installed_plugins::{character_plugin, physics_plugin, voxel_plugin};
use physics_api::body::RigidBody;
use physics_api::character::CharacterController;
use physics_api::world::{Filter, Placed, Ray, Shape};
use physics_plugin::{CharacterControllerComponent, ColliderComponent, RigidBodyComponent};
use pulsar_events::{EventHub, FlushPoint};
use pulsar_reflection::EngineClass;
use pulsar_scenedb::{Component, Entity, World};
use pulsar_solids::{sources, ColumnArea, Owner, SolidColumns};
use pulsar_world_registry::{attach_value, tick_live_components, ComponentRuntimeState, Property};
use splines_api::{ArcTable, Curve, CurveAlgorithm, SplineCurve, SplineFrame, SplinePoint};
use sprites_api::Sprite;
use voxel_plugin::voxel_component::{
    runtime::wait_for_voxel_worlds, VoxelTerrainComponent, VoxelTerrainLayersComponent,
};

const MANY: usize = 10_000;

/// How often a case is timed.
const ROUNDS: usize = 5;

/// How much more than the component's own plugin another may pay to read or
/// write a property, in an optimized build.
const TIMES: f64 = 4.0;

/// Allocations a call may have on average and still count as having none: a
/// log of changes that grows by a block now and then.
const SELDOM: f64 = 0.001;

/// The `api` contracts with no case, and why.
const NOT_MEASURED: &[(&str, &str)] = &[
    ("pulsar.animation.api", ASSETS),
    (
        "pulsar.audio.api",
        "answers from a thread of its own; each question is one `Arc`",
    ),
    ("pulsar.bake.api", ASSETS),
    ("pulsar.blueprints.api", EDITOR),
    (
        "pulsar.fog.api",
        "a component's data: one `Arc` a cube of smoke, and nothing is called on the plugin",
    ),
    ("pulsar.foliage.api", GPU),
    (
        "pulsar.geometry.api",
        "the types of the component's saved text; nothing is called on the plugin",
    ),
    ("pulsar.gi.api", GPU),
    ("pulsar.lens.api", GPU),
    (
        "pulsar.lights.api",
        "the layouts of GPU rows, and a light as four plain numbers: nothing is called on the plugin",
    ),
    ("pulsar.materials.api", GPU),
    ("pulsar.meshes.api", GPU),
    (
        "pulsar.npcs.movement",
        "one call a frame for all of a mover's NPCs, with lists in and out: nothing is called for each NPC",
    ),
    ("pulsar.platform_android.api", EDITOR),
    ("pulsar.platform_macos.api", EDITOR),
    ("pulsar.portals.api", GPU),
    ("pulsar.ui.api", GPU),
    ("pulsar.view_icons.api", EDITOR),
    ("pulsar.water.api", GPU),
];
const GPU: &str = "the layouts of GPU rows and passes: nothing is called for each object";
const ASSETS: &str = "asset formats: read when an asset loads";
const EDITOR: &str = "used by an editor or a build, not by a frame";

/// The contracts the cases below measure.
const MEASURED: &[&str] = &[
    "pulsar.character.api",
    "pulsar.physics.api",
    "pulsar.splines.api",
    "pulsar.sprites.api",
];

struct Counting;

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

/// Of this thread: the engine's own threads work beside the test.
fn count() {
    let _ = ALLOCATIONS.try_with(|count| count.set(count.get() + 1));
}

// SAFETY: every call goes to the system's allocator as it came.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the caller's promise.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        // SAFETY: the caller's promise.
        unsafe { System.dealloc(at, layout) }
    }

    unsafe fn realloc(&self, at: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count();
        // SAFETY: the caller's promise.
        unsafe { System.realloc(at, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// What one call takes.
struct Cost {
    nanoseconds: f64,
    allocations: f64,
}

/// Runs `round`, which makes [`MANY`] calls, until its buffers are warm, and
/// then answers what a call takes: the time of the best of a few rounds.
fn measure(name: &str, mut round: impl FnMut()) -> Cost {
    round();
    round();
    let before = ALLOCATIONS.get();
    let best = (0..ROUNDS)
        .map(|_| {
            let start = Instant::now();
            round();
            start.elapsed()
        })
        .min()
        .unwrap();
    let allocations = (ALLOCATIONS.get() - before) as f64 / (ROUNDS * MANY) as f64;
    let nanoseconds = best.as_nanos() as f64 / MANY as f64;
    println!("{name:<44} {nanoseconds:>7.1} ns, {allocations:.3} allocations");
    Cost {
        nanoseconds,
        allocations,
    }
}

/// [`measure`] of calls that may not allocate.
fn costs(name: &str, round: impl FnMut()) -> Cost {
    costs_with(name, 0, round)
}

/// [`costs`] of calls that still allocate, each up to `allowed` times. It may
/// only fall.
fn costs_with(name: &str, allowed: usize, round: impl FnMut()) -> Cost {
    let cost = measure(name, round);
    let allocations = cost.allocations;
    assert!(
        allocations <= allowed as f64 + SELDOM,
        "{name} allocates {allocations} times"
    );
    cost
}

fn object(world: &mut World, name: usize, position: DVec3) -> Entity {
    let name = format!("Object {name}");
    let object = world
        .spawn_object(SpawnObject::new(&name).with_id(&name))
        .unwrap();
    let mut transform = world.get_mut::<Transform>(object).unwrap();
    transform.get_mut().position = position.to_array();
    drop(transform);
    object
}

/// [`MANY`] objects with a `T` each.
fn level<T: EngineClass + Component + Default>() -> (World, Vec<Entity>) {
    let mut world = World::new();
    let objects = (0..MANY)
        .map(|i| {
            let object = object(&mut world, i, DVec3::ZERO);
            attach_value(&mut world, object, T::default()).unwrap();
            object
        })
        .collect();
    (world, objects)
}

/// Reads and writes `property` of every object's `T`, as its own plugin does
/// and as another does.
fn hold<T: EngineClass + Component + Default, V: Copy + PartialEq + 'static>(
    name: &str,
    on: impl Fn(&World, Entity) -> Option<Entity>,
    property: Property<V>,
    field: fn(&mut T) -> &mut V,
    values: [V; 2],
) {
    let (mut world, objects) = level::<T>();
    let found = |world: &World, object| on(world, object).expect("it has one");
    costs(&format!("{name}: finding it"), || {
        for &object in &objects {
            black_box(found(&world, object));
        }
    });
    let instances: Vec<_> = objects.iter().map(|&o| found(&world, o)).collect();
    let mut turn = 0;
    let own = measure(&format!("{name}: its own plugin writes"), || {
        turn += 1;
        for &instance in &instances {
            let mut component = world.get_mut::<T>(instance).unwrap();
            *field(&mut component) = black_box(values[turn % 2]);
        }
    });
    let others = measure(&format!("{name}: another writes"), || {
        turn += 1;
        for &instance in &instances {
            assert!(property.set(&mut world, instance, black_box(values[turn % 2])));
        }
    });
    let reads = costs(&format!("{name}: another reads"), || {
        for &instance in &instances {
            assert!(property.get(&world, instance).is_some());
        }
    });
    // The world itself may take a list for a write: of the assets a component
    // names.
    assert!(
        others.allocations <= own.allocations + SELDOM,
        "{name}: allocates more for others"
    );
    if !cfg!(debug_assertions) {
        let most = own.nanoseconds * TIMES;
        assert!(others.nanoseconds < most, "{name}: slow to write");
        assert!(reads.nanoseconds < most, "{name}: slow to read");
    }
}

#[test]
fn a_component_costs_others_what_it_costs_its_plugin() {
    let controllers = CharacterController::resolve().unwrap();
    hold::<CharacterControllerComponent, _>(
        "character controller",
        |world, object| controllers.on(world, object),
        controllers.desired_velocity,
        |controller| &mut controller.desired_velocity,
        [[1.0; 3], [2.0; 3]],
    );
    let bodies = RigidBody::resolve().unwrap();
    hold::<RigidBodyComponent, _>(
        "rigid body",
        |world, object| bodies.on(world, object),
        bodies.linear_velocity,
        |body| &mut body.linear_velocity,
        [[1.0; 3], [2.0; 3]],
    );
    let characters = Character::resolve().unwrap();
    hold::<CharacterComponent, _>(
        "character",
        |world, object| characters.on(world, object),
        characters.world_input,
        |character| &mut character.world_input,
        [[1.0; 3], [0.5; 3]],
    );
    let sprites = Sprite::resolve().unwrap();
    hold::<SpriteComponent, _>(
        "sprite",
        |world, object| sprites.on(world, object),
        sprites.atlas_frame,
        |sprite| &mut sprite.atlas_frame,
        [1, 2],
    );
    let splines = SplineCurve::resolve().unwrap();
    hold::<SplineComponent, _>(
        "spline",
        |world, object| splines.on(world, object),
        splines.tension,
        |spline| &mut spline.tension,
        [0.25, 0.5],
    );
}

/// A follower asks where a distance along a measured curve is, each frame.
#[test]
fn a_point_along_a_spline_is_found_without_allocating() {
    let points = [
        SplinePoint::new([0.0; 3]),
        SplinePoint::new([4.0, 0.0, 0.0]),
        SplinePoint::new([4.0, 0.0, 4.0]),
    ];
    let curve = Curve {
        points: &points,
        algorithm: CurveAlgorithm::CatmullRom,
        closed: true,
        tension: 0.0,
    };
    let table = ArcTable::new(&curve, 24, glam::Mat3::IDENTITY);
    costs("splines: a point along a curve", || {
        for i in 0..MANY {
            black_box(table.at(black_box(i as f32 * 0.01)));
        }
    });
}

/// A follower asks for its spline where it is now, each frame: the table is
/// built once and shared by all who ride it.
#[test]
fn a_measured_spline_is_shared_without_allocating() {
    let mut world = World::new();
    let road = object(&mut world, 0, DVec3::ZERO);
    let spline = SplineComponent {
        points: vec![
            SplinePoint::new([0.0; 3]),
            SplinePoint::new([4.0, 0.0, 0.0]),
        ],
        ..Default::default()
    };
    attach_value(&mut world, road, spline).unwrap();
    let splines = SplineCurve::resolve().unwrap();
    SplineFrame::of(&mut world, &splines, road).unwrap();
    costs("splines: a spline in the world", || {
        for i in 0..MANY {
            let frame = SplineFrame::of(&mut world, &splines, road).unwrap();
            black_box(frame.at(black_box(i as f32 * 0.01)));
        }
    });
}

#[test]
fn physics_answers_without_allocating() {
    let mut world = World::new();
    let side = (MANY as f64).sqrt() as usize;
    for i in 0..MANY {
        let at = DVec3::new((i % side) as f64 * 3.0, 0.0, (i / side) as f64 * 3.0);
        let object = object(&mut world, i, at);
        attach_value(&mut world, object, ColliderComponent::default()).unwrap();
    }
    let mut state = ComponentRuntimeState::default();
    let hub = EventHub::new();
    for _ in 0..4 {
        tick_live_components(&mut world, &hub, 1.0 / 60.0, 1, &mut state);
        hub.flush(FlushPoint::AfterSystems);
        physics_plugin::wait_idle(&state);
    }
    let physics = physics_api::world::of(&world).expect("it simulates");
    let filter = Filter::default();
    let above = |i: usize| DVec3::new((i % side) as f64 * 3.0, 5.0, (i / side) as f64 * 3.0);
    costs("physics: a ray", || {
        for i in 0..MANY {
            let ray = Ray::new(above(i), Vec3::NEG_Y, 10.0);
            assert!(physics.raycast(&ray, &filter).is_some());
        }
    });
    costs("physics: a sweep", || {
        for i in 0..MANY {
            let ball = Placed::at(Shape::Sphere { radius: 0.3 }, above(i));
            let met = physics.sweep(&ball, Vec3::NEG_Y, 10.0, &filter);
            assert!(met.is_some());
        }
    });
}

/// What physics, fluids and NPCs stand on: terrain, whoever's it is. The voxels
/// list what they sample of a column and the runs they find, a `Vec` each, and
/// three more for a question.
#[test]
fn voxel_ground_is_read_a_region_at_a_time() {
    let mut world = World::new();
    let ground = world.spawn();
    attach_value(&mut world, ground, VoxelTerrainComponent::plane(512.0)).unwrap();
    attach_value(&mut world, ground, VoxelTerrainLayersComponent::flat(2.0)).unwrap();
    assert!(wait_for_voxel_worlds(&mut world, Duration::from_secs(120)));
    let sources = sources(&world);
    // A world has others, such as the ground that a level streams in.
    let is_terrain = |of: Option<Owner>| of.is_some_and(|of| of.object == ground);
    let terrain = sources.iter().find(|(_, source)| is_terrain(source.of));
    let (_, terrain) = terrain.expect("the terrain is solid");
    let mut columns = SolidColumns::default();
    costs_with("voxel ground: 16 columns", 2 * 16 + 3, || {
        for i in 0..MANY {
            columns.clear();
            let area = ColumnArea {
                min: [(i % 100) as f64, (i / 100) as f64],
                cell: 0.5,
                size: [4, 4],
            };
            assert!(terrain.source.columns(&area, &mut columns));
            assert!(!columns.is_empty());
        }
    });
}

#[test]
fn every_api_is_measured_or_says_why_not() {
    let vendor = Path::new(env!("CARGO_MANIFEST_DIR")).join("../vendor");
    let mut provided: Vec<String> = virtual_fs::list_dir(&vendor)
        .unwrap()
        .into_iter()
        .filter_map(|plugin| {
            let file = vendor
                .join(plugin.name)
                .join(pulsar_plugins::DESCRIPTOR_FILE);
            let text = virtual_fs::read_to_string(&file).ok()?;
            pulsar_plugins::PluginDescriptor::parse(&text).ok()
        })
        .flat_map(|plugin| plugin.provides)
        .filter(|contract| contract.kind == pulsar_plugins::ContractKind::Api)
        .map(|contract| contract.id)
        .collect();
    let mut known: Vec<_> = (NOT_MEASURED.iter().map(|(id, _)| *id))
        .chain(MEASURED.iter().copied())
        .collect();
    provided.sort();
    known.sort();
    assert_eq!(provided, known, "each needs a case here, or a reason");
}
