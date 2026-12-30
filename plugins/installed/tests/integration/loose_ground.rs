//! Snow on real voxel terrain: footprints on a planet of the Earth's size, in
//! blocks and smooth. The loose ground knows no terrain: they meet through
//! `pulsar_solids`.

use std::time::{Duration, Instant};

use engine_backend::scene::{SceneWorldExt, SpawnObject};
use glam::{DVec3, Vec3};
use installed_plugins::{loose_ground_plugin, voxel_plugin};
use loose_ground_plugin::loose_ground_component::{LooseGroundComponent, Marks};
use pulsar_events::{EventHub, FlushPoint};
use pulsar_scenedb::{Entity, World};
use pulsar_solids::{Placement, Ray};
use pulsar_treads::{Kind, Tread};
use pulsar_world_registry::{attach_value, tick_live_components, ComponentRuntimeState};
use voxel_plugin::voxel_component::{
    runtime::wait_for_voxel_worlds, VoxelSurface, VoxelTerrainComponent,
    VoxelTerrainLayersComponent,
};

use crate::common::session::session;

const EARTH: f64 = 6_371_000.0;

struct Level {
    world: World,
    hub: EventHub,
    state: ComponentRuntimeState,
    layer: Entity,
    planet: Placement,
}

impl Level {
    fn new(surface: VoxelSurface) -> Self {
        let mut world = World::new();
        world.attach_change_tracker(pulsar_scenedb::SharedChangeTracker::new());
        let object = world
            .spawn_object(SpawnObject::new("planet").with_id("planet"))
            .unwrap();
        let mut terrain = VoxelTerrainComponent::planet(EARTH);
        terrain.surface = surface;
        attach_value(&mut world, object, terrain).unwrap();
        attach_value(&mut world, object, VoxelTerrainLayersComponent::default()).unwrap();
        let snow = LooseGroundComponent {
            depth: 0.25,
            ..LooseGroundComponent::default()
        };
        let layer = attach_value(&mut world, object, snow).unwrap();
        assert!(wait_for_voxel_worlds(&mut world, Duration::from_secs(120)));
        let sources = pulsar_solids::sources(&world);
        let ball = sources
            .iter()
            .find(|(_, placed)| placed.source.ball().is_some());
        let planet = ball
            .expect("the terrain is a ball")
            .1
            .source
            .frame()
            .unwrap();
        Self {
            world,
            hub: EventHub::new(),
            state: ComponentRuntimeState::default(),
            layer,
            planet,
        }
    }

    fn frame(&mut self) -> Duration {
        let start = Instant::now();
        tick_live_components(&mut self.world, &self.hub, 1.0 / 60.0, 1, &mut self.state);
        self.hub.flush(FlushPoint::AfterSystems);
        start.elapsed()
    }

    fn marks(&self) -> &Marks {
        self.world
            .get::<Marks>(self.layer)
            .expect("a layer has marks")
    }

    /// The ground straight under a place high over the planet.
    fn ground(&self, up: DVec3) -> DVec3 {
        let down = Ray {
            from: self.planet.to_world(up * (EARTH + 9_000.0)),
            way: -(self.planet.rotation * up),
            reach: 20_000.0,
        };
        let met = pulsar_solids::sources(&self.world)
            .iter()
            .filter_map(|(_, placed)| placed.source.raycast(&down))
            .min_by(|a, b| a.distance.total_cmp(&b.distance));
        down.at(met.expect("there is ground").distance)
    }
}

fn walk(surface: VoxelSurface) {
    let mut level = Level::new(surface);
    level.frame();
    let up = DVec3::new(0.7, 0.6, -0.4).normalize();
    let along = up.any_orthonormal_vector();
    let who = level.world.spawn();
    let mut feet = Vec::new();
    for step in 0..60 {
        let up = (up + along * (f64::from(step) * 0.7 / EARTH)).normalize();
        feet.push(level.ground(up));
    }
    let (up, along) = (level.planet.rotation * up, level.planet.rotation * along);
    let (mut worst, start) = (Duration::ZERO, Instant::now());
    for at in &feet {
        pulsar_treads::press(
            &mut level.world,
            [Tread {
                who,
                part: 0,
                kind: Kind::Foot,
                at: *at,
                went: Vec3::ZERO,
                up: up.as_vec3(),
                forward: along.as_vec3(),
                size: [0.28, 0.1],
                load: 785.0,
                slides: Vec3::ZERO,
                speed: 1.4,
                lands: false,
            }],
        );
        worst = worst.max(level.frame());
    }
    while !level.marks().rests() {
        worst = worst.max(level.frame());
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "it comes to rest"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    let marks = level.marks();
    let across = up.cross(along) * 0.3;
    let mut prints = 0;
    for at in &feet {
        let (print, beside) = (marks.at(*at), marks.at(*at + across));
        let deeper = print.zip(beside).is_some_and(|(print, beside)| {
            print.firmness > 0.2 && print.depth < beside.depth - 0.02
        });
        prints += usize::from(deeper);
    }
    println!(
        "{surface:?}: {} tiles, all in {:.0?}, the slowest frame {worst:.2?}, {prints} prints of {}",
        marks.count(),
        start.elapsed(),
        feet.len(),
    );
    // Some feet come down on a side too steep for snow.
    assert!(
        prints * 10 >= feet.len() * 8,
        "{prints} prints of {}",
        feet.len()
    );
}

#[test]
fn a_walk_on_blocks_leaves_prints() {
    let _session = session();
    walk(VoxelSurface::Blocks);
}

#[test]
fn a_walk_on_smooth_ground_leaves_prints() {
    let _session = session();
    walk(VoxelSurface::Smooth);
}
