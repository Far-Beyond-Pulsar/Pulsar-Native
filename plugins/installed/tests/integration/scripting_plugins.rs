//! The script driver with real plugins: component slots bound to a light,
//! and possession with the input plugin's mappings and the pawn's camera.
//! These were `pulsar_game` unit tests; a kernel crate's tests that need
//! plugins are a host's (architecture/layers.toml). There the plugins also
//! linked a second copy of `pulsar_game` into the unit-test binary, and two
//! copies of its components cannot share a world.

use crate::common::session::session;

use std::path::Path;
use std::sync::Arc;

use engine_backend::scene::{SceneWorldExt, SpawnObject};
use pulsar_class::{ClassInstance, ClassRegistry};
use pulsar_core::TickMode;
use pulsar_game::scripting::{self, ScriptDriver};
use pulsar_game::tick::TickLoop;
use pulsar_scenedb::{Entity, World};
use pulsar_script_vm::{
    Constant, EventRef, Import, Instr, Module, Subscription, SubscriptionScope, Type, Value,
    Variable,
};
use pulsar_traits::builtin::{
    GAME_MODE_ROLE, GAME_STATE_ROLE, PLAYER_CHARACTER_ROLE, PLAYER_CONTROLLER_ROLE,
    PLAYER_CONTROLLER_TRAIT_ID,
};
use pulsar_traits::WorldRoles;
use serde_json::json;

#[path = "../../../../crates/core/pulsar_game/src/scripting/test_fixtures.rs"]
mod fixtures;
use fixtures::*;

/// Binding a script instance to a placed class fills each hidden
/// `__slot:<uuid>` variable once with a handle to that instance's real
/// component (here the second LightComponent, on a generated child).
/// A slot the instance does not have stays `none`, reported; there is
/// no fallback to the root.
#[test]
fn class_slot_handles_are_resolved_once_at_bind() {
    let _session = session();
    use installed_plugins::lights_plugin::lights_component::LightComponent;

    let root = std::env::temp_dir().join(format!(
        "installed_plugins_slot_bind_{}",
        std::process::id()
    ));
    let class_dir = root.join("src/classes/Lamp");
    std::fs::create_dir_all(&class_dir).unwrap();
    let light = serde_json::to_value(LightComponent::default()).unwrap();
    std::fs::write(
        class_dir.join("prefab.json"),
        serde_json::json!({
            "prefab_version": 1, "name": "Lamp",
            "components": [
                { "class_name": "LightComponent", "enabled": true, "data": light },
                { "class_name": "LightComponent", "enabled": true, "data": light }
            ]
        })
        .to_string(),
    )
    .unwrap();
    let registry = pulsar_class::ClassRegistry::scan(&root);
    let def = registry.by_name("Lamp").unwrap().load_definition().unwrap();
    let second_slot = def.prefab.components[1].slot_id.clone();
    let missing_slot = pulsar_class::new_slot_id();

    let mut scene = engine_backend::scene::new_scene();
    let placement = pulsar_class::world::instantiate_class(
        &mut scene.world,
        &def,
        pulsar_class::ClassInstance::default(),
        engine_backend::scene::SpawnObject::new("Lamp").with_id("lamp"),
    )
    .unwrap();
    let child = placement.handle(&second_slot).unwrap().entity;
    assert_ne!(
        child,
        placement.root(),
        "second copy lives on a generated child"
    );

    let mut module = Module::new("Lamp");
    for slot in [&second_slot, &missing_slot] {
        module.variables.push(Variable {
            name: pulsar_class::slot_variable_name(slot),
            ty: Type::Component("LightComponent".into()),
            default: None,
            id: None,
        });
    }
    let mut runtime = scripting::new_runtime();
    runtime.load_class(module).unwrap();
    runtime
        .spawn("lamp::Lamp", "Lamp", Some(placement.root()), &[])
        .unwrap();
    let unresolved =
        scripting::bind_class_slots(&mut runtime, "lamp::Lamp", &scene.world, placement.root());
    assert_eq!(unresolved, [missing_slot.clone()]);

    let light_id = pulsar_world_registry::component_id_for_class("LightComponent").unwrap();
    assert_eq!(
        runtime.variable(
            "lamp::Lamp",
            &pulsar_class::slot_variable_name(&second_slot)
        ),
        Some(&Value::Component(pulsar_scenedb::ComponentRef::new(
            child, light_id
        )))
    );
    match runtime.variable(
        "lamp::Lamp",
        &pulsar_class::slot_variable_name(&missing_slot),
    ) {
        Some(Value::Component(handle)) => assert_eq!(
            handle.entity,
            pulsar_scenedb::Entity::DANGLING,
            "none, not the root"
        ),
        other => panic!("unexpected {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// A class update reloads the module for every live instance (state kept)
/// and binds its component slots again against the rebuilt components.
#[test]
fn class_reload_rebinds_slots_of_live_instances() {
    let _session = session();
    use installed_plugins::lights_plugin::lights_component::LightComponent;

    let project = tempfile::tempdir().unwrap();
    let light = serde_json::to_value(LightComponent::default()).unwrap();
    let prefab = json!({
        "prefab_version": 1, "name": "Lamp",
        "components": [
            { "class_name": "LightComponent", "enabled": true, "data": light },
            { "class_name": "LightComponent", "enabled": true, "data": light }
        ]
    });
    write_class(project.path(), "Lamp", "lamp-guid", None, Some(prefab));
    let registry = ClassRegistry::scan(project.path());
    let def = registry.by_name("Lamp").unwrap().load_definition().unwrap();
    let slot = def.prefab.components[1].slot_id.clone();
    let slot_var = pulsar_class::slot_variable_name(&slot);
    let mut module = Module::new("Lamp");
    module.variables = vec![
        Variable {
            name: slot_var.clone(),
            ty: Type::Component("LightComponent".into()),
            default: None,
            id: None,
        },
        Variable {
            name: "kept".into(),
            ty: Type::Int,
            default: None,
            id: None,
        },
    ];
    store_module(project.path(), &def.dir, "lamp-guid", &module);

    let mut scene = engine_backend::scene::new_scene();
    let world = &mut scene.world;
    let root = pulsar_class::world::instantiate_class(
        world,
        &def,
        ClassInstance::default(),
        SpawnObject::new("Lamp").with_id("lamp"),
    )
    .unwrap()
    .root();
    let mut driver = ScriptDriver::with_parts(
        scripting::new_runtime(),
        project.path(),
        registry,
        Default::default(),
    );
    driver.run_frame(world, 0.0);
    let id = driver.instance_of(root).unwrap().to_owned();
    assert_eq!(id, "lamp::lamp-guid");
    let light_id = pulsar_world_registry::component_id_for_class("LightComponent").unwrap();
    let handle = |driver: &ScriptDriver| match driver.runtime().variable(&id, &slot_var) {
        Some(Value::Component(handle)) => handle.entity,
        other => panic!("unexpected {other:?}"),
    };
    let child = handle(&driver);
    assert_ne!(child, root, "the second light lives on a generated child");
    driver
        .runtime_mut()
        .set_variable(&id, "kept", Value::Int(7))
        .unwrap();

    // The editor rebuilds the instance from the edited class: the child is
    // a new entity now.
    pulsar_class::world::expand_class_instance(world, root, &def);
    let rebuilt = pulsar_class::world::placement(world, root)
        .handle(&slot)
        .unwrap()
        .entity;
    assert_ne!(rebuilt, child);

    let mut event = pulsar_events::AssetUpdated::new(pulsar_events::AssetKind::Blueprint);
    event.id = Some("lamp-guid".into());
    assert_eq!(
        driver.reload_class_for_asset(world, &event).as_deref(),
        Some("Lamp")
    );
    assert_eq!(
        handle(&driver),
        rebuilt,
        "slot bound to the rebuilt component"
    );
    assert_eq!(
        driver.runtime().variable(&id, "kept"),
        Some(&Value::Int(7)),
        "state kept"
    );
    assert_eq!(
        driver.runtime().variable(&id, &slot_var),
        Some(&Value::Component(pulsar_scenedb::ComponentRef::new(
            rebuilt, light_id
        )))
    );
}

/// An unbound script calling component natives on `entity::none()`
/// gets an ordinary script error, not a panic, in debug builds too.
#[test]
fn component_natives_on_none_are_errors_not_panics() {
    let _session = session();
    let mut runtime = scripting::new_runtime();
    let of = runtime
        .natives()
        .get("LightComponent::of")
        .expect("registered")
        .clone();
    let exists = runtime
        .natives()
        .get("LightComponent::exists")
        .expect("registered")
        .clone();
    let getter = runtime
        .natives()
        .functions()
        .find(|f| f.name.starts_with("LightComponent::get_"))
        .expect("a LightComponent property getter")
        .clone();
    let component = Type::Component("LightComponent".into());
    let mut m = Module::new("Prober");
    m.variables = vec![Variable {
        name: "found".into(),
        ty: Type::Bool,
        default: None,
        id: None,
    }];
    m.imports = vec![
        Import {
            name: of.name.clone(),
            sig: of.sig.clone(),
        },
        Import {
            name: exists.name.clone(),
            sig: exists.sig.clone(),
        },
        Import {
            name: getter.name.clone(),
            sig: getter.sig.clone(),
        },
    ];
    m.functions = vec![function(
        "begin_play",
        vec![],
        vec![Type::Entity, component, Type::Bool, getter.sig.ret.clone()],
        vec![
            Instr::SelfEntity { dst: 0 },
            Instr::CallNative {
                import: 0,
                args: vec![0],
                dst: Some(1),
            },
            Instr::CallNative {
                import: 1,
                args: vec![1],
                dst: Some(2),
            },
            Instr::StoreVar { var: 0, src: 2 },
            Instr::CallNative {
                import: 2,
                args: vec![1],
                dst: Some(3),
            },
            Instr::Return { value: None },
        ],
    )];
    runtime.load_class(m).unwrap();
    runtime.spawn("prober", "Prober", None, &[]).unwrap();
    let mut world = World::new();
    let errors = runtime.dispatch_pending_begin_play(&mut world);
    assert_eq!(
        runtime.variable("prober", "found"),
        Some(&Value::Bool(false))
    );
    assert_eq!(
        errors.len(),
        1,
        "the getter on none is a script error: {errors:?}"
    );
}

/// Level JSON names a component reference by the object's stable id and the
/// component type.
#[test]
fn json_component_references_resolve_by_stable_id() {
    let _session = session();
    use pulsar_script_runtime::value_from_json_with;
    let object = Entity::from_bits(7);
    let entity_for = |stable_id: &str| (stable_id == "lamp").then_some(object);
    let ty = Type::Component("LightComponent".into());
    let id = pulsar_script_vm::TypeRegistry::global()
        .component("LightComponent")
        .expect("LightComponent is a script component")
        .component_id();

    let value = value_from_json_with(
        &json!({ "entity": "lamp", "component": "LightComponent" }),
        &ty,
        &entity_for,
    )
    .unwrap();
    assert_eq!(
        value,
        Value::Component(pulsar_scenedb::ComponentRef::new(object, id))
    );
    let none = value_from_json_with(&serde_json::Value::Null, &ty, &entity_for).unwrap();
    assert_eq!(
        none,
        Value::Component(pulsar_scenedb::ComponentRef::new(Entity::DANGLING, id))
    );

    for bad in [
        json!({ "entity": "lamp", "component": "Transform" }),
        json!({ "entity": "nobody" }),
        json!("lamp"),
    ] {
        assert!(
            value_from_json_with(&bad, &ty, &entity_for).is_err(),
            "{bad}"
        );
    }
}

// ---- player input through possession ---------------------------------------

use installed_plugins::input_plugin::model::{ActionAsset, ActionRef, Asset, MappingAsset};
use installed_plugins::input_plugin::PlayerInputComponent;
use pulsar_world_registry::pulsar_scene_model::attachments::ComponentOwner;

/// `input/Jump.inputaction` and `input/Game.inputmap` (Space -> Jump).
fn write_input_assets(root: &Path) {
    std::fs::create_dir_all(root.join("input")).unwrap();
    let jump = ActionAsset::new();
    std::fs::write(root.join("input/Jump.inputaction"), jump.to_text()).unwrap();
    let mut map = MappingAsset::new();
    let category = map.categories[0].id;
    map.add_entry(
        category,
        "Keyboard.Space",
        Some(ActionRef::new(jump.id.clone(), "input/Jump.inputaction")),
    );
    std::fs::write(root.join("input/Game.inputmap"), map.to_text()).unwrap();
}

/// The Space key as the event hub numbers it.
fn space() -> i64 {
    match installed_plugins::input_plugin::keys::catalog()
        .get("Keyboard.Space")
        .unwrap()
        .source
    {
        installed_plugins::input_plugin::keys::Source::Keyboard(code) => code,
        other => panic!("not a keyboard key: {other:?}"),
    }
}

/// Hero with a `Self`-scoped handler for `input::Jump.triggered`, which
/// logs `hero:jump`: what a character Blueprint with that event node
/// placed compiles to.
fn write_hero_that_jumps(root: &Path) {
    let mut module = role_module("Hero", &hero_hooks());
    module.constants.push(Constant::Str("hero:jump".into()));
    let label = module.constants.len() as u32 - 1;
    let handler = module.functions.len() as u32;
    let mut jump = function(
        "on_jump",
        vec![],
        vec![Type::Str],
        vec![
            Instr::Const {
                dst: 0,
                index: label,
            },
            Instr::CallNative {
                import: 0,
                args: vec![0],
                dst: None,
            },
            Instr::Return { value: None },
        ],
    );
    jump.exported = false;
    module.functions.push(jump);
    module.subscriptions.push(Subscription {
        event: EventRef::Name("input::Jump.triggered".into()),
        handler,
        scope: SubscriptionScope::Self_,
    });
    write_class(root, "Hero", "Hero-guid", Some(module), None);
}

fn input_project() -> tempfile::TempDir {
    let project = role_project();
    write_input_assets(project.path());
    write_hero_that_jumps(project.path());
    project
}

fn roles_with_input(mapping: Option<&str>) -> WorldRoles {
    let selection = selection(&[
        (GAME_MODE_ROLE, "Mode"),
        (GAME_STATE_ROLE, "State"),
        (PLAYER_CONTROLLER_ROLE, "Pad"),
        (PLAYER_CHARACTER_ROLE, "Hero"),
    ]);
    // The input plugin's World Settings field, beside the roles.
    let settings = match mapping {
        Some(path) => json!({ "player_input_mapping": path }),
        None => json!({}),
    };
    WorldRoles::resolve(&selection, None).with_settings(settings)
}

/// Every `PlayerInputComponent` as `(owner, mapping)`.
fn input_components(game: &TickLoop) -> Vec<(Entity, String)> {
    game.scene_store
        .read()
        .world
        .query::<(&PlayerInputComponent, &ComponentOwner)>()
        .map(|(_, (component, owner))| (owner.entity(), component.mapping.0.clone()))
        .collect()
}

fn hero(game: &TickLoop) -> Entity {
    game.scripts
        .as_ref()
        .unwrap()
        .lock()
        .unwrap()
        .role_entity(PLAYER_CHARACTER_ROLE)
        .expect("the character has an entity")
}

fn possess(project: &Path, mapping: Option<&str>) -> (TickLoop, Log) {
    let level = level(project, &[]);
    let (mut game, log) = standalone(project, &level);
    game.set_world_roles(roles_with_input(mapping));
    game.tick_once();
    game.tick_once();
    (game, log)
}

fn count(log: &Log, name: &str) -> usize {
    events(log)
        .iter()
        .filter(|(logged, _)| logged == name)
        .count()
}

fn end_possession(game: &TickLoop) -> pulsar_game::scripting::DriverReport {
    let mut report = pulsar_game::scripting::DriverReport::default();
    let mut driver = game.scripts.as_ref().unwrap().lock().unwrap();
    driver.end_possession(&mut game.scene_store.write().world, &mut report);
    report
}

#[test]
fn possession_attaches_the_controllers_mapping_to_the_pawn_and_its_blueprint_hears_the_player() {
    let _session = session();
    let project = input_project();
    let (mut game, log) = possess(project.path(), Some("input/Game.inputmap"));
    let pawn = hero(&game);

    // The input runtime is linked into the game and ticks this component.
    assert!(
        pulsar_world_registry::component_id_for_class(
            installed_plugins::input_plugin::PLAYER_INPUT_CLASS_NAME
        )
        .is_some(),
        "the input plugin's component is registered in the game runtime"
    );
    assert_eq!(
        input_components(&game),
        [(pawn, "input/Game.inputmap".to_owned())],
        "one input component, on the pawn, carrying the mapping"
    );
    assert_eq!(
        game.scripts
            .as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .possessed_pawn(),
        Some(pawn)
    );
    assert!(game.possession_gate().is_possessed());

    // The mapping goes live on the next frame; then Space reaches the
    // pawn's `Self`-scoped handler, and nothing else's.
    game.tick_once();
    game.publish_input(pulsar_events::builtin::KeyDown { key: space() });
    game.tick_once();
    let stable = game
        .scene_store
        .read()
        .world
        .stable_id_of(pawn)
        .unwrap()
        .to_owned();
    assert_eq!(
        events(&log)
            .into_iter()
            .filter(|(name, _)| name == "hero:jump")
            .collect::<Vec<_>>(),
        [ev("hero:jump", &stable)],
        "the player's key fired the pawn's handler, once"
    );
    game.publish_input(pulsar_events::builtin::KeyUp { key: space() });
    game.tick_once();
    game.tick_once();
    assert_eq!(count(&log, "hero:jump"), 1, "released, not pressed again");
}

#[test]
fn unpossessing_detaches_the_input_and_tells_both_sides() {
    let _session = session();
    let project = input_project();
    let (mut game, log) = possess(project.path(), Some("input/Game.inputmap"));
    game.tick_once();
    let before = names(&log).len();

    let report = end_possession(&game);
    assert!(report.failures.is_empty() && report.script_errors.is_empty());
    assert_eq!(
        names(&log)[before..],
        ["pad:unpossess", "hero:unpossessed"],
        "the controller lets go, then the pawn hears it"
    );
    assert!(
        input_components(&game).is_empty(),
        "the component left the pawn"
    );
    assert!(!game.possession_gate().is_possessed());
    assert_eq!(
        game.scripts
            .as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .possessed_pawn(),
        None
    );

    // Nothing is routed any more, and ending again says nothing twice.
    game.tick_once();
    game.publish_input(pulsar_events::builtin::KeyDown { key: space() });
    game.tick_once();
    assert_eq!(count(&log, "hero:jump"), 0);
    end_possession(&game);
    assert_eq!(count(&log, "pad:unpossess"), 1);
}

#[test]
fn the_controller_hears_on_input_each_frame_only_while_possessing() {
    let _session = session();
    let project = input_project();
    let level = level(project.path(), &[]);
    let (mut game, log) = standalone(project.path(), &level);
    game.set_world_roles(roles_with_input(Some("input/Game.inputmap")));
    game.tick_once();
    assert_eq!(count(&log, "pad:input"), 0, "nothing is possessed yet");
    game.tick_once();
    assert_eq!(count(&log, "pad:possess"), 1);
    assert_eq!(count(&log, "pad:input"), 0, "the frame possession began");
    for frame in 1..=3 {
        game.tick_once();
        assert_eq!(count(&log, "pad:input"), frame);
    }
    end_possession(&game);
    game.tick_once();
    game.tick_once();
    assert_eq!(count(&log, "pad:input"), 3, "unpossessed: no more");
}

/// A controller whose module places no `on_input` node is told once, not
/// every frame.
#[test]
fn a_controller_without_an_on_input_handler_does_not_spam() {
    let _session = session();
    let project = input_project();
    write_role_class(
        project.path(),
        "Lazy",
        &[PLAYER_CONTROLLER_TRAIT_ID],
        &[
            ("on_possess", int(), "lazy:possess"),
            ("on_unpossess", vec![], "lazy:unpossess"),
        ],
    );
    let (mut driver, log) = driver_over(project.path());
    driver.set_world_roles(WorldRoles::resolve(
        &selection(&[
            (PLAYER_CONTROLLER_ROLE, "Lazy"),
            (PLAYER_CHARACTER_ROLE, "Hero"),
        ]),
        None,
    ));
    let mut world = World::new();
    let mut failures = Vec::new();
    for _ in 0..8 {
        failures.extend(driver.run_frame(&mut world, 0.016).failures);
    }
    assert!(names(&log).contains(&"lazy:possess".to_owned()));
    let about_input: Vec<_> = failures.iter().filter(|f| f.contains("on_input")).collect();
    assert_eq!(about_input.len(), 1, "{failures:?}");
}

#[test]
fn a_level_without_a_mapping_possesses_without_input_and_without_failing() {
    let _session = session();
    let project = input_project();
    let (game, log) = possess(project.path(), None);
    assert!(input_components(&game).is_empty());
    assert!(
        game.possession_gate().is_possessed(),
        "the pawn is still possessed"
    );
    assert_eq!(count(&log, "hero:possessed"), 1);
}

#[test]
fn ending_the_game_ends_the_possession_then_the_game_before_scripts_end() {
    let _session = session();
    let project = input_project();
    let (mut game, log) = possess(project.path(), Some("input/Game.inputmap"));
    game.tick_once();
    let before = names(&log).len();
    game.end_scripts();
    assert_eq!(
        names(&log)[before..],
        ["pad:unpossess", "hero:unpossessed", "mode:end"],
        "possession ends, then the game; each once"
    );
    assert!(input_components(&game).is_empty());
    assert!(!game.possession_gate().is_possessed());
    assert!(role_entities(&game).is_empty());
    game.end_scripts();
    assert_eq!(
        names(&log).len(),
        before + 3,
        "a second shutdown calls nothing"
    );
}

#[test]
fn a_destroyed_pawn_ends_its_possession() {
    let _session = session();
    let project = input_project();
    let (mut game, log) = possess(project.path(), Some("input/Game.inputmap"));
    game.tick_once();
    let pawn = hero(&game);
    game.scene_store.write().world.despawn_tree(pawn);
    game.tick_once();
    assert_eq!(count(&log, "pad:unpossess"), 1);
    assert_eq!(count(&log, "hero:unpossessed"), 0, "the pawn is gone");
    assert!(!game.possession_gate().is_possessed());
    game.tick_once();
    assert_eq!(
        count(&log, "pad:input"),
        1,
        "only the frame before it was lost"
    );
}

/// A session that never shut down leaves its input component on the pawn
/// it re-binds; the next possession replaces it instead of doubling it.
#[test]
fn a_reload_does_not_leave_two_input_components_on_the_pawn() {
    let _session = session();
    let project = input_project();
    let level = level(project.path(), &[]);
    let (mut first, _) = pie(project.path(), &level);
    first.set_world_roles(roles_with_input(Some("input/Game.inputmap")));
    first.tick_once();
    first.tick_once();
    assert_eq!(input_components(&first).len(), 1);

    let mut second =
        TickLoop::with_scene_store(Arc::clone(&first.scene_store), TickMode::default(), 0);
    second.begin_script_reload();
    install_log(&mut second.enable_scripting(project.path()).lock().unwrap());
    second.set_world_roles(roles_with_input(Some("input/Game.inputmap")));
    second.tick_once();
    second.tick_once();
    assert_eq!(input_components(&second).len(), 1, "replaced, not doubled");
    second.end_scripts();
    assert!(input_components(&second).is_empty());
}

// ---- the view target ------------------------------------------------------

use engine_backend::scene::{Transform, TransformValue};
use helio_component::components::{CameraComponent, CAMERA_CLASS_NAME};
use pulsar_game::camera_selection::{select_world_camera, view_target_drives_camera};
use pulsar_game::scripting::commands::WorldCommand;
use pulsar_game::view_target::{ViewBlend, LOCAL_PLAYER};
use pulsar_world_registry::pulsar_scene_model::attachments::{self, NewInstance};

fn at(position: [f64; 3]) -> Transform {
    Transform::new(TransformValue {
        position,
        rotation: [0.0; 3],
        scale: [1.0; 3],
    })
}

fn view_target(game: &TickLoop) -> Option<Entity> {
    game.view_targets().get(LOCAL_PLAYER)
}

/// An object at `local` under `parent`, carrying a camera.
fn camera_under(
    game: &TickLoop,
    parent: Entity,
    local: [f64; 3],
    camera: CameraComponent,
) -> Entity {
    let mut store = game.scene_store.write();
    let world = &mut store.world;
    let eyes = world.spawn_object(SpawnObject::new("Eyes")).unwrap();
    world.reparent(eyes, Some(parent)).unwrap();
    world.insert(eyes, at(local));
    let instance =
        attachments::spawn_instance(world, eyes, NewInstance::new(CAMERA_CLASS_NAME)).unwrap();
    world.insert(instance, camera);
    eyes
}

fn frame_camera(game: &TickLoop) -> Option<pulsar_game::window::RenderCamera> {
    select_world_camera(&game.scene_store.read(), game.view_targets().local())
}

#[test]
fn possession_makes_the_pawn_the_view_target_and_its_camera_follows_it() {
    let _session = session();
    let project = input_project();
    let (game, _) = possess(project.path(), Some("input/Game.inputmap"));
    let pawn = hero(&game);
    assert_eq!(
        view_target(&game),
        Some(pawn),
        "set when possession completed"
    );

    // The pawn has no camera yet: the target is set (a camera attached
    // later is picked up), but it does not drive the view.
    assert!(!view_target_drives_camera(
        &game.scene_store.read(),
        Some(pawn)
    ));
    assert!(
        frame_camera(&game).is_none(),
        "the free camera shows the game"
    );

    // A camera on a descendant, 1.7 m above the pawn.
    game.scene_store
        .write()
        .world
        .insert(pawn, at([10.0, 0.0, 5.0]));
    let wide = CameraComponent {
        fov_y_deg: 90.0,
        near: 0.2,
        far: 500.0,
        ..Default::default()
    };
    camera_under(&game, pawn, [0.0, 1.7, 0.0], wide);
    assert!(view_target_drives_camera(
        &game.scene_store.read(),
        Some(pawn)
    ));
    let seen = frame_camera(&game).expect("the pawn's camera");
    assert_eq!(seen.position, glam::DVec3::new(10.0, 1.7, 5.0));
    assert!((seen.fov_y - std::f32::consts::FRAC_PI_2).abs() < 1e-5);
    assert_eq!((seen.near, seen.far), (0.2, 500.0));

    // The pawn walks: the view goes with it.
    game.scene_store
        .write()
        .world
        .insert(pawn, at([12.0, 0.0, -3.0]));
    let moved = frame_camera(&game).unwrap();
    assert_eq!(moved.position, glam::DVec3::new(12.0, 1.7, -3.0));
}

#[test]
fn the_view_target_outranks_every_other_camera_until_possession_ends() {
    let _session = session();
    let project = input_project();
    let (game, _) = possess(project.path(), Some("input/Game.inputmap"));
    let pawn = hero(&game);
    game.scene_store
        .write()
        .world
        .insert(pawn, at([1.0, 0.0, 0.0]));
    camera_under(&game, pawn, [0.0, 2.0, 0.0], CameraComponent::default());
    // A camera elsewhere with a far higher priority.
    let other = game
        .scene_store
        .write()
        .world
        .spawn_object(SpawnObject::new("Cutscene"))
        .unwrap();
    {
        let mut store = game.scene_store.write();
        let world = &mut store.world;
        world.insert(other, at([50.0, 50.0, 50.0]));
        let instance =
            attachments::spawn_instance(world, other, NewInstance::new(CAMERA_CLASS_NAME)).unwrap();
        world.insert(
            instance,
            CameraComponent {
                priority: 100,
                ..Default::default()
            },
        );
    }
    assert_eq!(
        frame_camera(&game).unwrap().position,
        glam::DVec3::new(1.0, 2.0, 0.0),
        "the pawn's camera, not the higher-priority one"
    );

    end_possession(&game);
    assert_eq!(view_target(&game), None, "cleared with the possession");
    assert_eq!(
        frame_camera(&game).unwrap().position,
        glam::DVec3::new(50.0, 50.0, 50.0),
        "then the world's own pick"
    );
}

#[test]
fn ending_the_session_clears_the_view_target() {
    let _session = session();
    let project = input_project();
    let (mut game, _) = possess(project.path(), Some("input/Game.inputmap"));
    assert!(view_target(&game).is_some());
    game.end_scripts();
    assert_eq!(view_target(&game), None);
}

#[test]
fn a_pawn_without_a_camera_is_still_possessed_and_leaves_the_view_to_the_free_camera() {
    let _session = session();
    let project = input_project();
    let (game, _) = possess(project.path(), None);
    let pawn = hero(&game);
    assert!(game.possession_gate().is_possessed());
    assert_eq!(view_target(&game), Some(pawn));
    assert!(!view_target_drives_camera(
        &game.scene_store.read(),
        view_target(&game)
    ));
    assert!(frame_camera(&game).is_none());
}

#[test]
fn gameplay_can_retarget_the_view_and_a_dead_target_is_refused() {
    let _session = session();
    let project = input_project();
    let (game, _) = possess(project.path(), Some("input/Game.inputmap"));
    let pawn = hero(&game);
    let driver = game.scripts.as_ref().unwrap();
    let spare = game
        .scene_store
        .write()
        .world
        .spawn_object(SpawnObject::new("Spare"))
        .unwrap();

    let mut driver = driver.lock().unwrap();
    let mut report = pulsar_game::scripting::DriverReport::default();
    let mut store = game.scene_store.write();
    assert!(driver.set_view_target(&store.world, Some(spare), ViewBlend::CUT));
    assert_eq!(game.view_targets().local(), Some(spare));

    // The script function's queued command does the same, and a dangling
    // entity clears.
    driver.apply_commands(
        &mut store.world,
        vec![WorldCommand::SetViewTarget {
            entity: pawn,
            blend: ViewBlend::CUT,
        }],
        &mut report,
    );
    assert_eq!(game.view_targets().local(), Some(pawn));
    driver.apply_commands(
        &mut store.world,
        vec![WorldCommand::SetViewTarget {
            entity: Entity::DANGLING,
            blend: ViewBlend::CUT,
        }],
        &mut report,
    );
    assert_eq!(game.view_targets().local(), None);

    store.world.despawn_tree(spare);
    assert!(!driver.set_view_target(&store.world, Some(spare), ViewBlend::CUT));
    assert_eq!(game.view_targets().local(), None);
}

/// A camera that watches the player's character die is not taken away when the
/// possession ends with the character, and the blend to it goes on.
#[test]
fn the_view_blends_away_from_a_pawn_that_is_destroyed() {
    let _session = session();
    let project = input_project();
    let (mut game, _) = possess(project.path(), Some("input/Game.inputmap"));
    let pawn = hero(&game);
    game.scene_store
        .write()
        .world
        .insert(pawn, at([0.0, 0.0, 0.0]));
    camera_under(&game, pawn, [0.0, 2.0, 0.0], CameraComponent::default());
    let watcher = {
        let mut store = game.scene_store.write();
        let watcher = store
            .world
            .spawn_object(SpawnObject::new("Watcher"))
            .unwrap();
        store.world.insert(watcher, at([100.0, 2.0, 0.0]));
        watcher
    };
    camera_under(&game, watcher, [0.0; 3], CameraComponent::default());
    game.tick_once();

    {
        let driver = game.scripts.as_ref().unwrap();
        let mut driver = driver.lock().unwrap();
        let mut report = pulsar_game::scripting::DriverReport::default();
        let commands = vec![
            WorldCommand::Destroy { entity: pawn },
            WorldCommand::SetViewTarget {
                entity: watcher,
                blend: ViewBlend::over(1000.0),
            },
        ];
        let mut store = game.scene_store.write();
        driver.apply_commands(&mut store.world, commands, &mut report);
    }
    let eye = |game: &TickLoop| {
        let view = game.view_targets().local_view();
        let camera = select_world_camera(&game.scene_store.read(), view);
        camera.expect("a camera").position
    };
    assert_eq!(eye(&game), glam::DVec3::new(0.0, 2.0, 0.0), "where it was");
    game.tick_once();
    game.tick_once();
    assert!(!game.possession_gate().is_possessed(), "the pawn is gone");
    assert_eq!(view_target(&game), Some(watcher));
    assert!(eye(&game).x < 1.0, "still on the way: {}", eye(&game));
    assert!(game.view_targets().local_view().is_blending());
}
