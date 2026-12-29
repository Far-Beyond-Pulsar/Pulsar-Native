//! A hidden parent hides the voxel world and the sun under it: the terrain
//! asks the scene model whether an object is shown, not the object's own flag.

use crate::common::session::session;

use std::time::Duration;

use engine_backend::scene::{SceneWorldExt, SpawnObject, Visibility};
use installed_plugins::{lights_plugin, voxel_plugin};
use lights_plugin::lights_component::{LightComponent, LightType};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::attach_value;
use voxel_plugin::voxel_component::{
    runtime::{publish_payload, scene_sun, wait_for_voxel_worlds},
    VoxelTerrainComponent, VoxelTerrainLayersComponent,
};

fn show(world: &mut World, object: Entity, visible: bool) {
    world.get_mut::<Visibility>(object).unwrap().visible = visible;
}

#[test]
fn a_hidden_parent_hides_the_terrain_and_the_sun_under_it() {
    let _session = session();
    let mut world = World::new();
    let under = |world: &mut World, name: &str| {
        let folder = world.spawn_object(SpawnObject::new(name)).unwrap();
        let object = world
            .spawn_object(SpawnObject::new(name).with_parent(Some(folder)))
            .unwrap();
        (folder, object)
    };
    let (ground_folder, ground) = under(&mut world, "Ground");
    let (sky_folder, sun) = under(&mut world, "Sun");
    attach_value(&mut world, ground, VoxelTerrainComponent::plane(64.0)).unwrap();
    attach_value(&mut world, ground, VoxelTerrainLayersComponent::flat(2.0)).unwrap();
    let mut light = LightComponent::default();
    light.general.light_type = LightType::Directional;
    attach_value(&mut world, sun, light).unwrap();
    assert!(wait_for_voxel_worlds(&mut world, Duration::from_secs(60)));

    let drawn = |world: &World| {
        let mut problems = Vec::new();
        let drawn = publish_payload(world, &mut problems).is_some();
        assert!(problems.is_empty(), "{problems:?}");
        drawn
    };
    for hidden in [false, true, false] {
        show(&mut world, ground_folder, !hidden);
        show(&mut world, sky_folder, !hidden);
        assert_eq!(drawn(&world), !hidden, "the terrain");
        assert_eq!(scene_sun(&world).is_some(), !hidden, "the sun");
    }
}
