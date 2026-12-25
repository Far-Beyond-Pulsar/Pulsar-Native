//! Another plugin's component used through its owner's api
//! (`pulsar_world_registry::component_api!`).

use engine_class_derive::{engine_class, register_world_component};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_scene_model::attachments::NewInstance;
use pulsar_world_registry::{Class, ComponentPayload, component_api};
use std::sync::atomic::{AtomicU32, Ordering};

#[engine_class(category = "Test", default, clone, debug, no_register)]
pub struct Tuning {
    #[property]
    pub gain: f32,
    #[property]
    pub name: String,
}

#[engine_class(category = "Test", default, clone, debug, no_register)]
pub struct Limits {
    #[property]
    pub most: u32,
}

#[engine_class(
    category = "Test",
    default,
    clone,
    debug,
    serialize,
    deserialize,
    no_register
)]
pub struct KeyProbe {
    #[property]
    pub grounded: bool,
    pub hidden: u32,
    #[property]
    pub velocity: [f32; 3],
    #[sub_props]
    #[serde(skip)]
    pub tuning: Tuning,
    #[sub_props]
    #[serde(skip)]
    pub limits: Limits,
    #[serde(skip)]
    pub derived: f32,
}

#[register_world_component(property_written = follow)]
impl KeyProbe {}

fn follow(probe: &mut KeyProbe, property: Option<&str>) {
    if property == Some("velocity") {
        probe.derived = probe.velocity.iter().sum();
    }
}

// What the class's plugin would put in its api crate.
component_api! {
    /// A probe.
    pub struct Probe for "KeyProbe" {
        pub grounded: bool,
        pub velocity: [f32; 3],
        /// Of its first group.
        pub name: String,
        /// Of its second.
        pub most: u32,
    }
}

fn object_with_probe(world: &mut World) -> (Entity, Entity) {
    let object = world.spawn();
    let probe = KeyProbe {
        velocity: [1.0, 2.0, 3.0],
        limits: Limits { most: 7 },
        ..KeyProbe::default()
    };
    let instance = pulsar_world_registry::attach_component(
        world,
        object,
        NewInstance::new(Probe::CLASS),
        ComponentPayload::Value(Box::new(probe)),
    )
    .expect("the class is registered");
    (object, instance)
}

#[test]
fn an_api_reads_and_writes_the_live_value() {
    let mut world = World::new();
    let (object, instance) = object_with_probe(&mut world);
    let probes = Probe::resolve().expect("registered");
    assert_eq!(probes.on(&world, object), Some(instance));
    assert_eq!(probes.on(&world, instance), Some(instance));
    let other = world.spawn();
    assert_eq!(probes.on(&world, other), None);

    assert_eq!(
        probes.velocity.get(&world, instance),
        Some(&[1.0, 2.0, 3.0])
    );
    assert_eq!(probes.most.get(&world, instance), Some(&7));
    assert_eq!(probes.most.get(&world, other), None);

    assert!(probes.grounded.set(&mut world, instance, true));
    assert!(probes.name.set(&mut world, instance, "fast".into()));
    assert!(probes.most.set(&mut world, instance, 9));
    assert!(probes.velocity.set(&mut world, instance, [2.0; 3]));
    assert!(!probes.most.set(&mut world, other, 9));
    let probe = world.get::<KeyProbe>(instance).unwrap();
    assert!(probe.grounded);
    assert_eq!((probe.tuning.name.as_str(), probe.limits.most), ("fast", 9));
    assert_eq!(probe.derived, 6.0, "the class's own hook ran");
}

#[test]
fn what_the_class_does_not_have_does_not_resolve() {
    let class = Class::named("KeyProbe").expect("registered");
    assert!(class.property::<bool>("grounded").is_some());
    assert!(class.property::<f64>("grounded").is_none());
    assert!(class.property::<u32>("hidden").is_none());
    assert!(Class::named("Absent").is_none());
}

#[test]
fn writing_the_value_it_has_tells_nobody() {
    let mut world = World::new();
    let (_, instance) = object_with_probe(&mut world);
    let told = std::sync::Arc::new(AtomicU32::new(0));
    let heard = told.clone();
    world.subscribe_object(instance, move |_, _| {
        heard.fetch_add(1, Ordering::Relaxed);
    });
    let probes = Probe::resolve().expect("registered");
    assert!(probes.velocity.set(&mut world, instance, [1.0, 2.0, 3.0]));
    assert_eq!(told.load(Ordering::Relaxed), 0);
    assert!(probes.velocity.set(&mut world, instance, [0.0; 3]));
    assert_eq!(told.load(Ordering::Relaxed), 1);
}
