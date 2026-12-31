//! The component class API's proof:
//! `pulsar.character`, a facade over classes of three other plugins.
//!
//! - Placing a character places its skeletal mesh, animator, character
//!   controller and (with the input plugin) player input, each its own
//!   instance nested under it; the loader accepts each requirement because
//!   the character plugin requires the providers' `class` contracts.
//! - Playing: its movement system, ordered after input and before physics,
//!   drives the controller, and the object walks.
//! - Without the input plugin (an optional contract) a character places
//!   without input, with no problem.
//! - Without the character plugin, a level holding a character loads it as
//!   an unresolved component with its data, and saves it back unchanged;
//!   the members stay their plugins' live components.
//! - A requirement of a class whose plugin is not required is refused.

use crate::common::session::session;

use std::time::{Duration, Instant};

use character_plugin::{CharacterComponent, CHARACTER_CLASS_NAME, MEMBERS};
use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform};
use pulsar_game::camera_selection::select_world_camera;
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_scene_model::attachments::{
    self, NewInstance, UnresolvedComponent,
};
use pulsar_world_registry::pulsar_scene_model::hierarchy_transform::world_transform_of;
use pulsar_world_registry::pulsar_scene_model::motion::Course;
use pulsar_world_registry::{ComponentPayload, ComponentRuntimeState, Presentation, RequiredClass};

use installed_plugins as _;

fn enabled_but(off: &[&str]) {
    pulsar_plugins::activate(&pulsar_plugins::resolve(
        pulsar_plugins::installed(),
        &pulsar_plugins::ProjectPlugins::default().with(off, false),
    ));
}

fn character(world: &mut World) -> (Entity, Entity) {
    let owner = world
        .spawn_object(SpawnObject::new("Hero").with_id("hero"))
        .unwrap();
    let instance = pulsar_world_registry::place_component(
        world,
        owner,
        NewInstance::new(CHARACTER_CLASS_NAME),
        ComponentPayload::Default,
    )
    .unwrap();
    (owner, instance)
}

fn classes(world: &World, owner: Entity) -> Vec<String> {
    attachments::instances(world, owner)
        .iter()
        .filter_map(|instance| attachments::meta(world, *instance).map(|m| m.class_name.clone()))
        .collect()
}

#[test]
fn placing_a_character_places_what_it_is_built_from() {
    let _guard = session();
    pulsar_plugins::deactivate();
    let registration = pulsar_world_registry::world_component(CHARACTER_CLASS_NAME).unwrap();
    assert_eq!(registration.presentation, Presentation::Facade);
    assert_eq!(registration.requires, MEMBERS);
    assert!(
        pulsar_world_registry::class_problems().is_empty(),
        "{:?}",
        pulsar_world_registry::class_problems()
    );

    let mut world = World::new();
    let (owner, instance) = character(&mut world);
    let character_id = attachments::meta(&world, instance).unwrap().id;
    assert_eq!(
        classes(&world, owner),
        [
            CHARACTER_CLASS_NAME,
            "SkeletalMeshComponent",
            "AnimationComponent",
            "CharacterControllerComponent",
            "PlayerInputComponent",
        ]
    );
    for member in &attachments::instances(&world, owner)[1..] {
        assert_eq!(
            attachments::meta(&world, *member).unwrap().parent,
            Some(character_id),
            "a member is nested under its character"
        );
    }
    // Placing another adds no second set of members.
    pulsar_world_registry::place_component(
        &mut world,
        owner,
        NewInstance::new(CHARACTER_CLASS_NAME),
        ComponentPayload::Default,
    )
    .unwrap();
    assert_eq!(classes(&world, owner).len(), 6);
}

#[test]
fn without_the_input_plugin_a_character_places_without_input() {
    let _guard = session();
    enabled_but(&["pulsar.input"]);
    let mut world = World::new();
    let (owner, _) = character(&mut world);
    let placed = classes(&world, owner);
    let problems = pulsar_world_registry::class_problems();
    pulsar_plugins::deactivate();
    assert_eq!(
        placed,
        [
            CHARACTER_CLASS_NAME,
            "SkeletalMeshComponent",
            "AnimationComponent",
            "CharacterControllerComponent",
        ]
    );
    assert!(problems.is_empty(), "an optional member: {problems:?}");
}

#[test]
fn a_required_class_of_a_plugin_not_required_is_refused() {
    let _guard = session();
    pulsar_plugins::deactivate();
    let character = pulsar_world_registry::world_component(CHARACTER_CLASS_NAME).unwrap();
    // The lights provide no class contract the character requires.
    match pulsar_world_registry::required_class(character, "LightComponent") {
        RequiredClass::Refused(reason) => assert!(reason.contains("LightComponent"), "{reason}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        pulsar_world_registry::required_class(character, "CharacterControllerComponent"),
        RequiredClass::Attach
    );
}

#[test]
fn a_character_walks_when_played() {
    let _guard = session();
    pulsar_plugins::deactivate();
    let hub = pulsar_events::EventHub::new();
    let mut world = World::new();
    let (owner, instance) = character(&mut world);
    world
        .get_mut::<CharacterComponent>(instance)
        .unwrap()
        .move_input = [1.0, 0.0];
    let start = world.get::<Transform>(owner).unwrap().load().position;

    let mut state = ComponentRuntimeState::default();
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut moved = 0.0;
    while Instant::now() < deadline {
        pulsar_world_registry::tick_live_components(&mut world, &hub, 1.0 / 60.0, 1, &mut state);
        hub.flush(pulsar_events::FlushPoint::AfterSystems);
        moved = world.get::<Transform>(owner).unwrap().load().position[0] - start[0];
        if moved > 0.5 {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let desired = pulsar_world_registry::get_component_property(
        &world,
        owner,
        "CharacterControllerComponent",
        0,
        "desired_velocity",
    )
    .unwrap();
    assert_eq!(
        desired,
        serde_json::json!([4.0, 0.0, 0.0]),
        "walk speed along x"
    );
    assert!(moved > 0.5, "the character walked {moved} m along x");
}

#[test]
fn without_the_character_plugin_its_data_is_kept() {
    let _guard = session();
    pulsar_plugins::deactivate();
    let mut world = World::new();
    let (owner, instance) = character(&mut world);
    world
        .get_mut::<CharacterComponent>(instance)
        .unwrap()
        .walk_speed = 7.5;
    let saved = pulsar_world_registry::component_records(&world, owner);

    enabled_but(&["pulsar.character"]);
    let mut reloaded = World::new();
    let object = reloaded
        .spawn_object(SpawnObject::new("Hero").with_id("hero"))
        .unwrap();
    pulsar_world_registry::attach_records(&mut reloaded, object, &saved).unwrap();
    let unresolved: Vec<serde_json::Value> = attachments::instances(&reloaded, object)
        .iter()
        .filter_map(|instance| reloaded.get::<UnresolvedComponent>(*instance))
        .map(|unresolved| unresolved.data.clone())
        .collect();
    let live_members = attachments::instances(&reloaded, object)
        .iter()
        .filter(|instance| reloaded.get::<UnresolvedComponent>(**instance).is_none())
        .count();
    let resaved = pulsar_world_registry::component_records(&reloaded, object);
    pulsar_plugins::deactivate();

    assert_eq!(unresolved.len(), 1, "only the character is unresolved");
    assert_eq!(unresolved[0]["walk_speed"], serde_json::json!(7.5));
    assert_eq!(live_members, 4, "the members stay live");
    let records = |records: &[pulsar_world_registry::pulsar_scene_model::ComponentInstance]| {
        records
            .iter()
            .map(|r| (r.class_name.clone(), r.data.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(records(&resaved), records(&saved), "saved back unchanged");
}

/// The character's capsule falls onto a static collider and stands on it, and
/// never goes below it: no clamp on Y anywhere, the physics plugin's
/// character path rests on the box.
#[test]
fn a_character_capsule_rests_on_a_static_collider() {
    let _guard = session();
    pulsar_plugins::deactivate();
    let hub = pulsar_events::EventHub::new();
    let mut world = World::new();

    // A 100 x 1 x 100 m static box whose top face is y = 0.
    let ground = world
        .spawn_object(SpawnObject::new("Ground").with_id("ground"))
        .unwrap();
    world
        .get_mut::<Transform>(ground)
        .unwrap()
        .get_mut()
        .position = [0.0, -0.5, 0.0];
    pulsar_world_registry::place_component(
        &mut world,
        ground,
        NewInstance::new("ColliderComponent"),
        ComponentPayload::Default,
    )
    .unwrap();
    pulsar_world_registry::set_component_property(
        &mut world,
        ground,
        "ColliderComponent",
        0,
        "half_extents",
        serde_json::json!([50.0, 0.5, 50.0]),
    )
    .unwrap();

    let (owner, _instance) = character(&mut world);
    world
        .get_mut::<Transform>(owner)
        .unwrap()
        .get_mut()
        .position = [0.0, 3.0, 0.0];

    let mut state = ComponentRuntimeState::default();
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut lowest = f64::MAX;
    let mut last = 3.0;
    let mut still = 0;
    while Instant::now() < deadline && still < 120 {
        pulsar_world_registry::tick_live_components(&mut world, &hub, 1.0 / 60.0, 1, &mut state);
        hub.flush(pulsar_events::FlushPoint::AfterSystems);
        let y = world.get::<Transform>(owner).unwrap().load().position[1];
        lowest = lowest.min(y);
        still = if (y - last).abs() < 1e-4 {
            still + 1
        } else {
            0
        };
        last = y;
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        last < 2.9,
        "the character fell from y = 3 (ended at {last})"
    );
    assert!(
        lowest >= -0.01,
        "the capsule's origin never went below the floor's top face (lowest {lowest})"
    );
    assert!(last >= 0.0, "it stands on the floor at y = {last}");
}

/// Crouching lowers the controller, the speed and the camera's eye; the character's feet
/// and origin stay. It walks under a beam it cannot stand under, stays crouched there
/// after letting go, and stands up by itself past it with the eye back where it was.
#[test]
fn a_character_crouches_under_a_beam_and_stands_up_past_it() {
    let _guard = session();
    pulsar_plugins::deactivate();
    let hub = pulsar_events::EventHub::new();
    let mut world = World::new();
    // The floor's top is y = 0; the beam over x = 1..3 leaves 1.4 m.
    for (id, position, half_extents) in [
        ("ground", [0.0, -0.5, 0.0], [50.0, 0.5, 50.0]),
        ("beam", [2.0, 1.9, 0.0], [1.0, 0.5, 5.0]),
    ] {
        let object = world
            .spawn_object(SpawnObject::new(id).with_id(id))
            .unwrap();
        world
            .get_mut::<Transform>(object)
            .unwrap()
            .get_mut()
            .position = position;
        let class = "ColliderComponent";
        let new = NewInstance::new(class);
        pulsar_world_registry::place_component(&mut world, object, new, ComponentPayload::Default)
            .unwrap();
        let extents = serde_json::json!(half_extents);
        pulsar_world_registry::set_component_property(
            &mut world,
            object,
            class,
            0,
            "half_extents",
            extents,
        )
        .unwrap();
    }
    let (owner, instance) = character(&mut world);
    world
        .get_mut::<Transform>(owner)
        .unwrap()
        .get_mut()
        .position = [-1.0, 0.92, 0.0];
    let camera = NewInstance::new("CameraComponent");
    pulsar_world_registry::place_component(&mut world, owner, camera, ComponentPayload::Default)
        .unwrap();
    let eye = serde_json::json!([0.0, 0.7, 0.0]);
    pulsar_world_registry::set_component_property(
        &mut world,
        owner,
        "CameraComponent",
        0,
        "eye_offset",
        eye,
    )
    .unwrap();

    let mut state = ComponentRuntimeState::default();
    // Until `done`, or a minute: the simulation is on its own thread.
    let mut until = |world: &mut World, what: &str, done: &dyn Fn(&World) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !done(world) {
            assert!(Instant::now() < deadline, "{what}");
            tick(world, &hub, &mut state, 1);
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    let number = |world: &World, class: &str, property: &str| -> serde_json::Value {
        pulsar_world_registry::get_component_property(world, owner, class, 0, property).unwrap()
    };
    let height = |world: &World| {
        number(world, "CharacterControllerComponent", "capsule_height")
            .as_f64()
            .unwrap() as f32
    };
    let grounded =
        |world: &World| number(world, "CharacterControllerComponent", "grounded") == true;
    let eye = |world: &World| {
        number(world, "CameraComponent", "eye_offset")[1]
            .as_f64()
            .unwrap() as f32
    };
    let at = |world: &World| world.get::<Transform>(owner).unwrap().load().position;
    let ask = |world: &mut World, crouch: bool, x: f32| {
        let mut c = world.get_mut::<CharacterComponent>(instance).unwrap();
        c.crouch = crouch;
        c.move_input = [x, 0.0];
    };

    until(&mut world, "lands", &grounded);
    let stood = at(&world);
    ask(&mut world, true, 0.0);
    until(&mut world, "crouches", &|w| {
        height(w) == 1.2 && (eye(w) - 0.1).abs() < 1e-3
    });
    assert!(
        (at(&world)[1] - stood[1]).abs() < 0.01,
        "{stood:?} -> {:?}",
        at(&world)
    );
    // A jump asked for while crouched is dropped, not kept for later.
    world.get_mut::<CharacterComponent>(instance).unwrap().jump = true;
    ask(&mut world, true, 1.0);
    until(&mut world, "walks under the beam", &|w| at(w)[0] > 1.5);
    assert!(!world.get::<CharacterComponent>(instance).unwrap().jump);
    near(&desired(&world, owner), [2.0, 0.0, 0.0]);

    ask(&mut world, false, 0.0);
    let steps = std::cell::Cell::new(0);
    until(&mut world, "waits under the beam", &|_| {
        steps.replace(steps.get() + 1) > 60
    });
    assert_eq!(height(&world), 1.2, "no room to stand at {:?}", at(&world));
    assert!(
        (eye(&world) - 0.1).abs() < 1e-3,
        "the eye is not in the beam: {}",
        eye(&world)
    );

    ask(&mut world, false, 1.0);
    until(&mut world, "stands up past the beam", &|w| {
        height(w) == 1.8 && (eye(w) - 0.7).abs() < 1e-3
    });
    assert!(at(&world)[0] > 3.0, "{:?}", at(&world));
    until(&mut world, "walks at its own speed again", &|w| {
        desired(w, owner)[0] == 4.0
    });
}

/// Every jump that a walking character is asked for is one, at 60 frames a second:
/// each frame then brings the result of a step, also the one that jumps.
#[test]
fn a_walking_character_jumps_whenever_it_is_asked() {
    let _guard = session();
    pulsar_plugins::deactivate();
    let hub = pulsar_events::EventHub::new();
    let mut world = World::new();
    let ground = world
        .spawn_object(SpawnObject::new("Ground").with_id("ground"))
        .unwrap();
    world
        .get_mut::<Transform>(ground)
        .unwrap()
        .get_mut()
        .position = [0.0, -0.5, 0.0];
    let class = "ColliderComponent";
    let new = NewInstance::new(class);
    pulsar_world_registry::place_component(&mut world, ground, new, ComponentPayload::Default)
        .unwrap();
    let extents = serde_json::json!([200.0, 0.5, 200.0]);
    let of = "half_extents";
    pulsar_world_registry::set_component_property(&mut world, ground, class, 0, of, extents)
        .unwrap();
    let (owner, instance) = character(&mut world);
    world
        .get_mut::<Transform>(owner)
        .unwrap()
        .get_mut()
        .position = [0.0, 0.92, 0.0];
    let mut state = ComponentRuntimeState::default();
    let mut frame = |world: &mut World| {
        tick(world, &hub, &mut state, 1);
        installed_plugins::physics_plugin::wait_idle(&state);
        world.get::<Transform>(owner).unwrap().load().position[1]
    };
    let mut character = world.get_mut::<CharacterComponent>(instance).unwrap();
    character.move_input = [1.0, 0.0];
    drop(character);
    let mut stood = 0.0;
    for _ in 0..60 {
        stood = frame(&mut world);
    }
    for jump in 0..12 {
        world.get_mut::<CharacterComponent>(instance).unwrap().jump = true;
        let highest = (0..75).map(|_| frame(&mut world)).fold(stood, f64::max);
        // 5 m/s goes 1.27 m up, and is down again after 1.02 s.
        let height = highest - stood;
        assert!((1.1..1.3).contains(&height), "jump {jump}: {height} m");
    }
}

/// The radius of the planet of the tests, which is the object "test.planet": other tests here have planets too.
const PLANET: f64 = 20.0;

fn planets(world: &World, wells: &mut Vec<pulsar_gravity::Well>) {
    wells.extend(world.entity_for("test.planet").map(|object| {
        pulsar_gravity::Well {
            object,
            centre: world
                .get::<Transform>(object)
                .unwrap()
                .load()
                .position
                .into(),
            radius: PLANET,
            pull: 9.81,
            reach: PLANET * 3.0,
        }
    }));
}

pulsar_plugins::inventory::submit! {
    pulsar_gravity::GravityRegistration {
        origin: "engine",
        name: "test.planets",
        wells: planets,
    }
}

/// Forward, on and on, takes a character around a planet: everywhere its body
/// and its camera stand away from the centre and look level along its way.
#[test]
fn a_character_walks_around_a_planet_upright() {
    let _guard = session();
    pulsar_plugins::deactivate();
    let hub = pulsar_events::EventHub::new();
    let mut scene = engine_backend::scene::new_scene();
    let world = &mut scene.world;
    let planet = world
        .spawn_object(SpawnObject::new("Planet").with_id("test.planet"))
        .unwrap();
    pulsar_world_registry::place_component(
        world,
        planet,
        NewInstance::new("ColliderComponent"),
        ComponentPayload::Default,
    )
    .unwrap();
    for (property, value) in [
        ("shape", serde_json::json!("Sphere")),
        ("radius", serde_json::json!(PLANET)),
    ] {
        pulsar_world_registry::set_component_property(
            world,
            planet,
            "ColliderComponent",
            0,
            property,
            value,
        )
        .unwrap();
    }
    let (owner, instance) = character(world);
    let transform = world.get_mut::<Transform>(owner).unwrap();
    { transform }.get_mut().position = [0.0, PLANET + 1.0, 0.0];
    let camera = NewInstance::new("CameraComponent");
    pulsar_world_registry::place_component(world, owner, camera, ComponentPayload::Default)
        .unwrap();
    let follows = serde_json::json!(true);
    let property = "use_pawn_control_rotation";
    pulsar_world_registry::set_component_property(
        world,
        owner,
        "CameraComponent",
        0,
        property,
        follows,
    )
    .unwrap();
    world.insert(owner, Course::default());
    world
        .get_mut::<CharacterComponent>(instance)
        .unwrap()
        .move_input = [0.0, 1.0];

    let mut state = ComponentRuntimeState::default();
    let deadline = Instant::now() + Duration::from_secs(120);
    // Quarters of the way around it has been at.
    let mut quarters = [false; 4];
    while quarters != [true; 4] {
        let world = &mut scene.world;
        assert!(Instant::now() < deadline, "got to {quarters:?}");
        tick(world, &hub, &mut state, 1);
        std::thread::sleep(Duration::from_millis(2));
        let value = world.get::<Transform>(owner).unwrap().load();
        let at = glam::DVec3::from(value.position);
        let up = at.normalize().as_vec3();
        let height = at.length() - PLANET;
        assert!((0.7..1.3).contains(&height), "{at}: {height} m up");
        assert!(at.x.abs() < 0.5, "straight on: {at}");
        // Ahead, away from where it came from: about -x.
        let ahead = up.cross(glam::Vec3::X);
        let [pitch, yaw, roll] = value.rotation.map(f32::to_radians);
        let body = glam::Quat::from_euler(glam::EulerRot::YXZ, yaw, pitch, roll);
        let stands = (body * glam::Vec3::Y).dot(up);
        let looks = (body * glam::Vec3::NEG_Z).dot(ahead);
        assert!(stands > 0.995 && looks > 0.995, "{at}: {stands} {looks}");
        let camera = select_world_camera(&scene, None).expect("its camera");
        assert!(camera.up.dot(up) > 0.995, "{at}: {}", camera.up);
        assert!(
            camera.forward.dot(ahead) > 0.995,
            "{at}: {}",
            camera.forward
        );
        let world = &mut scene.world;
        let mut course = world.get_mut::<Course>(owner).unwrap();
        course.heard();
        let way = (course.way[0] - at).as_vec3().normalize();
        assert!(way.dot(ahead) > 0.99, "{at}: {way}");
        let quarter = (-at.z).atan2(at.y).rem_euclid(std::f64::consts::TAU);
        quarters[(quarter / std::f64::consts::FRAC_PI_2) as usize % 4] = true;
    }
}

/// Water all the way round a planet: a character that looks along the surface
/// swims on around it with its head out, upright everywhere, and one that
/// looks down dives. It says that it swims, and gets there at its swimming
/// speed.
#[test]
fn a_character_swims_around_a_planet() {
    use installed_plugins::water_plugin::water_component::WATER_VOLUME_CLASS_NAME;
    let _guard = session();
    pulsar_plugins::deactivate();
    let hub = pulsar_events::EventHub::new();
    let mut world = World::new();
    // Its sea is 5 m over its ground.
    let planet = world
        .spawn_object(SpawnObject::new("Planet").with_id("test.planet"))
        .unwrap();
    for (class, properties) in [
        (
            "ColliderComponent",
            vec![
                ("shape", serde_json::json!("Sphere")),
                ("radius", serde_json::json!(PLANET)),
            ],
        ),
        (
            WATER_VOLUME_CLASS_NAME,
            vec![
                ("bounded", serde_json::json!(false)),
                ("surface_height_offset", serde_json::json!(5.0)),
                ("wave_amplitude", serde_json::json!(0.0)),
            ],
        ),
    ] {
        let new = NewInstance::new(class);
        pulsar_world_registry::place_component(&mut world, planet, new, ComponentPayload::Default)
            .unwrap();
        for (property, value) in properties {
            pulsar_world_registry::set_component_property(
                &mut world, planet, class, 0, property, value,
            )
            .unwrap();
        }
    }
    let (owner, instance) = character(&mut world);
    let transform = world.get_mut::<Transform>(owner).unwrap();
    { transform }.get_mut().position = [0.0, PLANET + 4.5, 0.0];
    let mut character = world.get_mut::<CharacterComponent>(instance).unwrap();
    character.move_input = [0.0, 1.0];
    character.swim_speed = 6.0;
    drop(character);

    let mut state = ComponentRuntimeState::default();
    let at =
        |world: &World| glam::DVec3::from(world.get::<Transform>(owner).unwrap().load().position);
    let swims = |world: &World| world.get::<CharacterComponent>(instance).unwrap().swimming;
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut quarters = [false; 4];
    let mut swum = 0;
    while quarters != [true; 4] {
        assert!(Instant::now() < deadline, "got to {quarters:?}");
        tick(&mut world, &hub, &mut state, 1);
        std::thread::sleep(Duration::from_millis(1));
        let at = at(&world);
        swum += 1;
        if swum < 300 {
            continue;
        }
        assert!(swims(&world), "{at}");
        // Its middle, with 1.53 m of its 1.8 under.
        let height = at.length() - PLANET - 5.0;
        assert!(
            (-0.75..-0.5).contains(&height),
            "{at}: {height} m over the sea"
        );
        assert!(at.x.abs() < 0.5, "straight on: {at}");
        let quarter = (-at.z).atan2(at.y).rem_euclid(std::f64::consts::TAU);
        quarters[(quarter / std::f64::consts::FRAC_PI_2) as usize % 4] = true;
    }

    let velocity = glam::DVec3::from_slice(&desired(&world, owner));
    assert!((velocity.length() - 6.0).abs() < 0.1, "{velocity}");
    let mut character = world.get_mut::<CharacterComponent>(instance).unwrap();
    character.move_input = [0.0, 0.0];
    character.crouch = true;
    drop(character);
    for _ in 0..400 {
        tick(&mut world, &hub, &mut state, 1);
        std::thread::sleep(Duration::from_millis(2));
    }
    let depth = at(&world).length() - PLANET;
    assert!((0.5..1.3).contains(&depth), "at the bottom: {depth}");
    assert!(swims(&world));
}

/// Swimming, it goes where it looks; a little off level is level.
#[test]
fn swimming_goes_where_the_view_looks() {
    let _session = session();
    use character_plugin::swim_velocity;
    let ahead = character_plugin::movement_direction(90.0, [0.0, 1.0]);
    let level = swim_velocity(ahead, 90.0, -10.0, false, 2.0);
    let near = |got: [f32; 3], want: glam::Vec3| {
        assert!(
            (glam::Vec3::from(got) - want).length() < 1e-4,
            "{got:?} for {want}"
        );
    };
    near(level, glam::Vec3::from(ahead) * 2.0);
    near(
        swim_velocity(ahead, 90.0, -90.0, false, 2.0),
        glam::Vec3::NEG_Y * 2.0,
    );
    // Backwards while looking down it comes up.
    let back = ahead.map(|part| -part);
    near(
        swim_velocity(back, 90.0, -90.0, false, 2.0),
        glam::Vec3::Y * 2.0,
    );
    // Sideways it stays level whatever it looks at.
    let right = character_plugin::movement_direction(90.0, [1.0, 0.0]);
    near(
        swim_velocity(right, 90.0, -80.0, false, 2.0),
        glam::Vec3::from(right) * 2.0,
    );
    // Going down as well never makes it faster.
    let down = swim_velocity(ahead, 90.0, 0.0, true, 2.0);
    assert!(down[1] < -1.0 && glam::Vec3::from(down).length() < 2.001);
}

/// Run the movement system `ticks` times.
fn tick(
    world: &mut World,
    hub: &pulsar_events::EventHub,
    state: &mut ComponentRuntimeState,
    ticks: u32,
) {
    for _ in 0..ticks {
        pulsar_world_registry::tick_live_components(world, hub, 1.0 / 60.0, 1, state);
        hub.flush(pulsar_events::FlushPoint::AfterSystems);
    }
}

fn desired(world: &World, owner: Entity) -> Vec<f64> {
    pulsar_world_registry::get_component_property(
        world,
        owner,
        "CharacterControllerComponent",
        0,
        "desired_velocity",
    )
    .unwrap()
    .as_array()
    .unwrap()
    .iter()
    .map(|v| v.as_f64().unwrap())
    .collect()
}

/// For a test of where it walks, not of how it gets to its speed.
fn let_it_start_at_once(world: &mut World, instance: Entity) {
    let mut character = world.get_mut::<CharacterComponent>(instance).unwrap();
    character.acceleration = 1000.0;
}

fn yaw(world: &World, owner: Entity) -> f32 {
    world.get::<Transform>(owner).unwrap().load().rotation[1]
}

fn near(got: &[f64], want: [f64; 3]) {
    for i in 0..3 {
        assert!((got[i] - want[i]).abs() < 1e-4, "{got:?} vs {want:?}");
    }
}

#[test]
fn movement_is_relative_to_the_control_yaw_and_not_the_pitch() {
    let _guard = session();
    pulsar_plugins::deactivate();
    let hub = pulsar_events::EventHub::new();
    let mut world = World::new();
    let (owner, instance) = character(&mut world);
    let mut state = ComponentRuntimeState::default();
    let_it_start_at_once(&mut world, instance);
    let set = |world: &mut World, yaw: f32, pitch: f32, input: [f32; 2]| {
        let mut c = world.get_mut::<CharacterComponent>(instance).unwrap();
        c.control_yaw = yaw;
        c.control_pitch = pitch;
        c.move_input = input;
    };

    // Forward is where the control yaw looks, at every pitch.
    for pitch in [-80.0, 0.0, 45.0, 80.0] {
        set(&mut world, 0.0, pitch, [0.0, 1.0]);
        tick(&mut world, &hub, &mut state, 1);
        near(&desired(&world, owner), [0.0, 0.0, -4.0]);
        set(&mut world, 90.0, pitch, [0.0, 1.0]);
        tick(&mut world, &hub, &mut state, 1);
        near(&desired(&world, owner), [-4.0, 0.0, 0.0]);
        set(&mut world, 180.0, pitch, [0.0, 1.0]);
        tick(&mut world, &hub, &mut state, 1);
        near(&desired(&world, owner), [0.0, 0.0, 4.0]);
    }
    // Strafing is beside it.
    set(&mut world, 90.0, 30.0, [1.0, 0.0]);
    tick(&mut world, &hub, &mut state, 1);
    near(&desired(&world, owner), [0.0, 0.0, -4.0]);
    set(&mut world, 0.0, 0.0, [-1.0, 0.0]);
    tick(&mut world, &hub, &mut state, 1);
    near(&desired(&world, owner), [-4.0, 0.0, 0.0]);
    // A world direction asked of the character is not turned by the view, and
    // is used once.
    set(&mut world, 90.0, 0.0, [0.0, 0.0]);
    world
        .get_mut::<CharacterComponent>(instance)
        .unwrap()
        .world_input = [0.0, 0.0, 1.0];
    tick(&mut world, &hub, &mut state, 1);
    near(&desired(&world, owner), [0.0, 0.0, 4.0]);
    tick(&mut world, &hub, &mut state, 1);
    near(&desired(&world, owner), [0.0, 0.0, 0.0]);
}

#[test]
fn a_character_gets_to_its_speed_and_says_where_it_goes() {
    let _guard = session();
    pulsar_plugins::deactivate();
    let hub = pulsar_events::EventHub::new();
    let mut world = World::new();
    let (owner, instance) = character(&mut world);
    let mut state = ComponentRuntimeState::default();
    world.insert(owner, Course::default());
    let mut ask = |world: &mut World, forward: f32, ticks: u32| {
        let mut character = world.get_mut::<CharacterComponent>(instance).unwrap();
        character.move_input = [0.0, forward];
        drop(character);
        tick(world, &hub, &mut state, ticks);
        let course = world.get::<Course>(owner).unwrap().clone();
        assert!(course.is_said());
        world.get_mut::<Course>(owner).unwrap().heard();
        (desired(world, owner)[2], course)
    };
    // 4 m/s at 20 m/s²: a fifth of a second, twelve ticks.
    let (speed, course) = ask(&mut world, 1.0, 6);
    assert!((speed + 2.0).abs() < 1e-3, "{speed}");
    assert_eq!((course.speed, course.acceleration), (4.0, 20.0));
    let [far] = course.way[..] else {
        panic!("one point: {:?}", course.way);
    };
    let at = world.get::<Transform>(owner).unwrap().load().position;
    assert!(far.z < at[2] - 12.0 && (far.x - at[0]).abs() < 1e-3);
    assert_eq!(ask(&mut world, 1.0, 7).0, -4.0);
    let (speed, course) = ask(&mut world, 0.0, 6);
    assert!((speed + 2.0).abs() < 1e-3 && course.way.is_empty());
    assert_eq!(ask(&mut world, 0.0, 7).0, 0.0);
}

#[test]
fn the_body_turns_toward_its_movement_at_the_rotation_rate() {
    let _guard = session();
    pulsar_plugins::deactivate();
    let hub = pulsar_events::EventHub::new();
    let mut world = World::new();
    let (owner, instance) = character(&mut world);
    let mut state = ComponentRuntimeState::default();
    {
        let mut c = world.get_mut::<CharacterComponent>(instance).unwrap();
        c.orient_rotation_to_movement = true;
        c.rotation_rate = 360.0; // 6 degrees a tick at 60 Hz
        c.move_input = [1.0, 0.0]; // walking right of a camera that stays at yaw 0
    }
    tick(&mut world, &hub, &mut state, 1);
    let first = yaw(&world, owner);
    assert!(
        (first + 6.0).abs() < 1e-3,
        "one tick turns one step toward -90 (right): {first}"
    );
    tick(&mut world, &hub, &mut state, 4);
    assert!(
        (yaw(&world, owner) + 30.0).abs() < 1e-3,
        "smooth, not a snap"
    );
    tick(&mut world, &hub, &mut state, 30);
    assert!(
        (yaw(&world, owner) + 90.0).abs() < 1e-3,
        "faces the walk: {}",
        yaw(&world, owner)
    );
    // The camera's control yaw did not move with the body.
    assert_eq!(
        world
            .get::<CharacterComponent>(instance)
            .unwrap()
            .control_yaw,
        0.0
    );
    // Standing still keeps the facing.
    world
        .get_mut::<CharacterComponent>(instance)
        .unwrap()
        .move_input = [0.0, 0.0];
    tick(&mut world, &hub, &mut state, 10);
    assert!((yaw(&world, owner) + 90.0).abs() < 1e-3);
    // A rate of zero never turns.
    {
        let mut c = world.get_mut::<CharacterComponent>(instance).unwrap();
        c.rotation_rate = 0.0;
        c.move_input = [0.0, 1.0];
    }
    tick(&mut world, &hub, &mut state, 5);
    assert!((yaw(&world, owner) + 90.0).abs() < 1e-3);
}

/// Under an object that is turned and that turns, it walks and faces the way it
/// is asked to in the world.
#[test]
fn a_character_under_a_turned_object_faces_where_it_walks() {
    let _guard = session();
    pulsar_plugins::deactivate();
    let hub = pulsar_events::EventHub::new();
    let mut world = World::new();
    let folder = world
        .spawn_object(SpawnObject::new("Folder").with_id("folder"))
        .unwrap();
    let turn = |world: &mut World, by: f32| {
        let mut folder = world.get_mut::<Transform>(folder).unwrap();
        folder.get_mut().rotation[1] += by;
    };
    turn(&mut world, 120.0);
    let (owner, instance) = character(&mut world);
    world.reparent(owner, Some(folder)).unwrap();
    let mut state = ComponentRuntimeState::default();
    {
        let mut c = world.get_mut::<CharacterComponent>(instance).unwrap();
        c.orient_rotation_to_movement = true;
        c.rotation_rate = 7200.0;
        c.move_input = [1.0, 0.0];
    }
    let shown = |world: &World| world_transform_of(world, owner).unwrap();
    tick(&mut world, &hub, &mut state, 30);
    for _ in 0..60 {
        turn(&mut world, 1.0);
        tick(&mut world, &hub, &mut state, 1);
    }
    let facing = shown(&world).rotation[1];
    assert!((facing + 90.0).abs() < 0.1, "to the right: {facing}");
    let position = shown(&world).position;
    assert!(
        position[0] > 0.5 && position[2].abs() < 0.01,
        "{position:?}"
    );
}

#[test]
fn use_controller_rotation_yaw_makes_the_body_follow_the_look_direction() {
    let _guard = session();
    pulsar_plugins::deactivate();
    let hub = pulsar_events::EventHub::new();
    let mut world = World::new();
    let (owner, instance) = character(&mut world);
    let mut state = ComponentRuntimeState::default();
    let_it_start_at_once(&mut world, instance);
    {
        let mut c = world.get_mut::<CharacterComponent>(instance).unwrap();
        c.orient_rotation_to_movement = false;
        c.control_yaw = 40.0;
        c.control_pitch = 25.0;
    }
    tick(&mut world, &hub, &mut state, 1);
    assert_eq!(
        yaw(&world, owner),
        0.0,
        "with the option off the body keeps its own rotation"
    );
    world
        .get_mut::<CharacterComponent>(instance)
        .unwrap()
        .use_controller_rotation_yaw = true;
    tick(&mut world, &hub, &mut state, 1);
    assert_eq!(
        yaw(&world, owner),
        40.0,
        "the body faces where the camera looks"
    );
    assert_eq!(
        world.get::<Transform>(owner).unwrap().load().rotation[0],
        0.0,
        "pitch stays off"
    );
    // Walking forward now goes where it faces and where the camera looks.
    world
        .get_mut::<CharacterComponent>(instance)
        .unwrap()
        .move_input = [0.0, 1.0];
    tick(&mut world, &hub, &mut state, 1);
    let want = character_plugin::movement_direction(40.0, [0.0, 1.0]).map(|v| f64::from(v) * 4.0);
    near(&desired(&world, owner), want);
    // The pitch axis follows when asked too.
    world
        .get_mut::<CharacterComponent>(instance)
        .unwrap()
        .use_controller_rotation_pitch = true;
    tick(&mut world, &hub, &mut state, 1);
    assert_eq!(
        world.get::<Transform>(owner).unwrap().load().rotation[0],
        25.0
    );
}

/// Walk for `seconds` of wall time on a floor, ticking at 60 Hz, turning the view by `turn`
/// degrees every tick; the length of the path walked along the ground (a turning walk goes round
/// in a circle, so the distance from the start would say nothing).
fn walked_while_turning(turn: f32, seconds: f32, flood: u32) -> f32 {
    // `seconds` of simulated time at 1/60 s a tick, paced at about that rate.
    let hub = pulsar_events::EventHub::new();
    let mut world = World::new();
    let ground = world
        .spawn_object(SpawnObject::new("Ground").with_id("ground"))
        .unwrap();
    world
        .get_mut::<Transform>(ground)
        .unwrap()
        .get_mut()
        .position = [0.0, -0.5, 0.0];
    pulsar_world_registry::place_component(
        &mut world,
        ground,
        NewInstance::new("ColliderComponent"),
        ComponentPayload::Default,
    )
    .unwrap();
    pulsar_world_registry::set_component_property(
        &mut world,
        ground,
        "ColliderComponent",
        0,
        "half_extents",
        serde_json::json!([50.0, 0.5, 50.0]),
    )
    .unwrap();
    let (owner, instance) = character(&mut world);
    world
        .get_mut::<Transform>(owner)
        .unwrap()
        .get_mut()
        .position = [0.0, 1.5, 0.0];
    {
        let mut c = world.get_mut::<CharacterComponent>(instance).unwrap();
        c.move_input = [0.0, 1.0];
        c.orient_rotation_to_movement = true;
        c.rotation_rate = 720.0;
    }
    let mut state = ComponentRuntimeState::default();
    // Fall onto the floor and settle first (walking is held back until then).
    world
        .get_mut::<CharacterComponent>(instance)
        .unwrap()
        .move_input = [0.0, 0.0];
    let settle = Instant::now();
    while settle.elapsed().as_secs_f32() < 2.0 {
        pulsar_world_registry::tick_live_components(&mut world, &hub, 1.0 / 60.0, 1, &mut state);
        hub.flush(pulsar_events::FlushPoint::AfterSystems);
        std::thread::sleep(Duration::from_micros(16_667));
    }
    eprintln!(
        "settled at y = {:.3}",
        world.get::<Transform>(owner).unwrap().load().position[1]
    );
    world
        .get_mut::<CharacterComponent>(instance)
        .unwrap()
        .move_input = [0.0, 1.0];
    let start = world.get::<Transform>(owner).unwrap().load().position;
    let begun = Instant::now();
    let mut next = begun;
    let mut path = 0.0_f64;
    let mut last = start;
    let ticks = (seconds * 60.0) as u32;
    for _ in 0..ticks {
        // Input arriving faster than the game ticks: raw mouse and key events by the hundred.
        for i in 0..flood {
            hub.publish(
                pulsar_events::gamma::Channel::Global,
                pulsar_events::builtin::MouseMoved {
                    x: 0.0,
                    y: 0.0,
                    dx: 1.0,
                    dy: -1.0,
                },
            );
            if i % 10 == 0 {
                hub.publish(
                    pulsar_events::gamma::Channel::Global,
                    pulsar_events::builtin::KeyDown { key: 26 },
                );
            }
        }
        {
            let mut c = world.get_mut::<CharacterComponent>(instance).unwrap();
            c.control_yaw = character_plugin::wrap_degrees(c.control_yaw + turn);
        }
        pulsar_world_registry::tick_live_components(&mut world, &hub, 1.0 / 60.0, 1, &mut state);
        hub.flush(pulsar_events::FlushPoint::AfterSystems);
        next += Duration::from_micros(16_667);
        let at = world.get::<Transform>(owner).unwrap().load().position;
        path += ((at[0] - last[0]).powi(2) + (at[2] - last[2]).powi(2)).sqrt();
        last = at;
        if let Some(wait) = next.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
    }
    path as f32
}

/// Turning the view does not stall the simulation: a character that walks while its view (and so
/// its body) turns every tick covers about the distance of one that walks straight. A rotation
/// written by gameplay used to count as "moved by someone else", the physics results for the
/// object were dropped as stale and the capsule hardly advanced.
#[test]
fn walking_while_the_view_turns_is_not_stalled() {
    let _guard = session();
    pulsar_plugins::deactivate();
    let straight = walked_while_turning(0.0, 3.0, 0);
    let turning = walked_while_turning(2.0, 3.0, 0);
    let flooded = walked_while_turning(2.0, 3.0, 300);
    // 4 m/s for 3 s is 12 m.
    eprintln!(
        "walked straight {straight:.2} m, turning the view {turning:.2} m, turning under 300 mouse events a tick {flooded:.2} m, in 3 s"
    );
    assert!(
        (flooded - straight).abs() < straight * 0.2,
        "a flood of input events stalls the simulation: {flooded} m against {straight} m"
    );
    assert!(straight > 8.0, "the control walks ({straight} m)");
    assert!(
        (turning - straight).abs() < straight * 0.2,
        "turning stalls walking: {turning} m against {straight} m"
    );
}
