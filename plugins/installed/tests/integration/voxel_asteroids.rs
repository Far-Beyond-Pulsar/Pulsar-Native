//! Physics and an asteroid field: rocks are pushed, stood on and dug. The
//! physics plugin knows no asteroid and the field no body: they meet through
//! `pulsar_solids::loose`.

use crate::common::session::session;

use std::sync::Arc;
use std::time::Duration;

use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform};
use glam::DVec3;
use installed_plugins::{physics_plugin, voxel_plugin};
use physics_plugin::{CharacterControllerComponent, ColliderComponent, RigidBodyComponent};
use pulsar_events::{EventHub, FlushPoint};
use pulsar_scenedb::{Entity, World};
use pulsar_solids::{loose::LooseSource, Ray, Region};
use pulsar_world_registry::{attach_value, tick_live_components, ComponentRuntimeState};
use voxel_plugin::voxel_component::{
    asteroids::field::Field, component::VoxelSurface, runtime::wait_for_voxel_worlds,
    AsteroidFieldComponent,
};

struct Space {
    world: World,
    field: Entity,
    state: ComponentRuntimeState,
    hub: EventHub,
}

impl Space {
    fn new(component: AsteroidFieldComponent) -> Self {
        let mut world = World::new();
        let object = world.spawn();
        let field = attach_value(&mut world, object, component).unwrap();
        let mut space = Self {
            world,
            field,
            state: ComponentRuntimeState::default(),
            hub: EventHub::new(),
        };
        space.settle();
        space
    }

    fn settle(&mut self) {
        let done = wait_for_voxel_worlds(&mut self.world, Duration::from_secs(120));
        assert!(done, "the rocks were never built");
    }

    fn rocks(&self) -> Arc<Field> {
        Field::of(&self.world, self.field).unwrap()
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

    fn at(&self, object: Entity) -> DVec3 {
        let transform = self.world.get::<Transform>(object).unwrap().load();
        DVec3::from_array(transform.position)
    }

    fn play(&mut self, seconds: f64) {
        for _ in 0..(seconds * 60.0) as usize {
            tick_live_components(&mut self.world, &self.hub, 1.0 / 60.0, 1, &mut self.state);
            self.hub.flush(FlushPoint::AfterSystems);
            physics_plugin::wait_idle(&self.state);
        }
    }

    /// The middle of the first rock.
    fn middle(&self) -> DVec3 {
        let rocks = self.rocks();
        let mut all = Vec::new();
        rocks.near(&Region::EVERYWHERE, &mut all);
        let rock = rocks.body(all[0]).unwrap();
        rock.at.to_world(rock.weight.centre.as_dvec3())
    }

    /// The first rock down from `from`, and how far.
    fn below(&self, from: DVec3) -> Option<(f64, u32)> {
        let ray = Ray {
            from,
            way: DVec3::NEG_Y,
            reach: 200.0,
        };
        let (rock, met) = self.rocks().raycast(&ray)?;
        Some((met.distance, rock.0 as u32))
    }
}

/// Rocks of blocks, and smooth ones.
const BOTH: [VoxelSurface; 2] = [VoxelSurface::Blocks, VoxelSurface::Smooth];

fn lone_rock(voxel_surface: VoxelSurface) -> AsteroidFieldComponent {
    AsteroidFieldComponent {
        radius: 10.0,
        count: 1,
        smallest: 40.0,
        largest: 40.0,
        shapes: 1,
        tumble: 0.0,
        craters: 0.0,
        voxel_surface,
        ..AsteroidFieldComponent::default()
    }
}

#[test]
fn a_rock_that_is_hit_drifts_off_and_comes_to_rest() {
    let _session = session();
    BOTH.into_iter().for_each(hit);
}

fn hit(surface: VoxelSurface) {
    let mut space = Space::new(lone_rock(surface));
    let from = DVec3::new(0.0, 60.0, 0.0);
    let (top, _) = space.below(from).unwrap();
    // Straight down on it, as heavy as it is.
    let object = space.object("Hammer", from - DVec3::Y * (top - 12.0));
    let body = RigidBodyComponent {
        mass: 2.0e7,
        linear_velocity: [0.0, -8.0, 0.0],
        gravity_scale: 0.0,
        ..RigidBodyComponent::default()
    };
    attach_value(&mut space.world, object, body).unwrap();
    let collider = ColliderComponent {
        half_extents: [2.0; 3],
        ..ColliderComponent::default()
    };
    attach_value(&mut space.world, object, collider).unwrap();
    space.play(0.5);
    let still = space.middle();
    space.play(4.0);
    let moved = space.middle();
    assert!(moved.y < still.y - 4.0, "from {still} to {moved}");
    // It loses a fifth of its speed a second.
    space.play(30.0);
    let slow = space.middle();
    space.play(2.0);
    let then = space.middle();
    assert!(then.distance(slow) < 0.3, "{slow}, then {then}");
}

#[test]
fn a_character_stands_on_a_rock_until_it_is_dug() {
    let _session = session();
    BOTH.into_iter().for_each(stand_and_dig);
}

fn stand_and_dig(surface: VoxelSurface) {
    let mut space = Space::new(lone_rock(surface));
    let from = DVec3::new(0.0, 60.0, 0.0);
    let (top, _) = space.below(from).unwrap();
    let ground = from.y - top;
    let walker = space.object("Walker", DVec3::new(0.0, ground + 4.0, 0.0));
    let controller = CharacterControllerComponent::default();
    let stands = f64::from(controller.height) * 0.5;
    attach_value(&mut space.world, walker, controller).unwrap();
    space.play(3.0);
    let stood = space.at(walker);
    // A stair of voxels may be under its rim, half a metre up; what is smooth
    // has none.
    let over = stood.y - stands - ground;
    let most = match surface {
        VoxelSurface::Blocks => 1.2,
        VoxelSurface::Smooth => 0.3,
    };
    assert!((-0.2..most).contains(&over), "{over} m over the rock");

    let edits = space.rocks().edits_at(DVec3::new(0.0, ground, 0.0), 5.0, 0);
    assert_eq!(edits.len(), 1);
    space
        .world
        .get_mut::<AsteroidFieldComponent>(space.field)
        .unwrap()
        .edits
        .extend(edits);
    space.settle();
    space.play(2.0);
    let fell = space.at(walker);
    assert!(fell.y < stood.y - 3.0, "it is at {fell}, it was at {stood}");
    assert!(fell.y > stood.y - 7.0, "it fell through to {fell}");
}
