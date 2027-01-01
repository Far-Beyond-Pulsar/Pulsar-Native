//! The script runtime follows the world: instances from
//! `ClassInstance`, runtime spawn/destroy, lifecycle order, identity, global
//! scripts and class reload, through the standalone and the PIE-style
//! shared-world paths.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use engine_backend::scene::{RuntimeLevel, SceneWorldExt, SpawnObject};
use pulsar_class::{ClassInstance, ClassRegistry};
use pulsar_core::TickMode;
use pulsar_scenedb::{Entity, World};
use pulsar_script_vm::{BinOp, Constant, Function, Host, Instr, Module, Type, Value, Variable};
use serde_json::json;

use super::{global_instance_id, instance_id_for, ScriptDriver, ScriptingConfig};
use crate::tick::TickLoop;

const SPAWNER: &str = "spawner-guid";
const MINION: &str = "minion-guid";

use super::test_fixtures::*;

// ---- class modules ----------------------------------------------------------

/// `begin_play`: `me = self`, log "begin". `end_play`: log "end".
fn minion_module() -> Module {
    let mut m = Module::new("Minion");
    m.variables = vec![Variable {
        name: "me".into(),
        ty: Type::Entity,
        default: None,
        id: None,
    }];
    m.constants = vec![Constant::Str("begin".into()), Constant::Str("end".into())];
    m.imports = vec![import("test::event", vec![Type::Str], Type::Unit)];
    m.functions = vec![
        function(
            "begin_play",
            vec![],
            vec![Type::Entity, Type::Str],
            vec![
                Instr::SelfEntity { dst: 0 },
                Instr::StoreVar { var: 0, src: 0 },
                Instr::Const { dst: 1, index: 0 },
                Instr::CallNative {
                    import: 0,
                    args: vec![1],
                    dst: None,
                },
                Instr::Return { value: None },
            ],
        ),
        function(
            "end_play",
            vec![],
            vec![Type::Str],
            vec![
                Instr::Const { dst: 0, index: 1 },
                Instr::CallNative {
                    import: 0,
                    args: vec![0],
                    dst: None,
                },
                Instr::Return { value: None },
            ],
        ),
    ];
    m
}

/// `begin_play`: spawn five `Minion`s (by class name) at x = 0..4 into
/// `e0..e4`. `tick`: on the second tick, destroy `e1` and `e3`.
fn spawner_module() -> Module {
    let mut m = Module::new("Spawner");
    m.variables = (0..5)
        .map(|i| Variable {
            name: format!("e{i}"),
            ty: Type::Entity,
            default: None,
            id: None,
        })
        .chain([Variable {
            name: "ticks".into(),
            ty: Type::Int,
            default: None,
            id: None,
        }])
        .collect();
    m.constants = vec![
        Constant::Str("Minion".into()),
        Constant::Float(0.0),
        Constant::Float(1.0),
        Constant::Float(2.0),
        Constant::Float(3.0),
        Constant::Float(4.0),
        Constant::Int(1),
        Constant::Int(2),
    ];
    m.imports = vec![
        import(
            "world::spawn",
            vec![Type::Str, Type::Float, Type::Float, Type::Float],
            Type::Entity,
        ),
        import("world::destroy", vec![Type::Entity], Type::Unit),
    ];
    let mut begin = vec![
        Instr::Const { dst: 0, index: 0 },
        Instr::Const { dst: 2, index: 1 },
    ];
    for i in 0..5u32 {
        begin.push(Instr::Const {
            dst: 1,
            index: 1 + i,
        });
        begin.push(Instr::CallNative {
            import: 0,
            args: vec![0, 1, 2, 2],
            dst: Some(3),
        });
        begin.push(Instr::StoreVar { var: i, src: 3 });
    }
    begin.push(Instr::Return { value: None });
    m.functions = vec![
        function(
            "begin_play",
            vec![],
            vec![Type::Str, Type::Float, Type::Float, Type::Entity],
            begin,
        ),
        function(
            "tick",
            vec![Type::Float],
            vec![Type::Int, Type::Int, Type::Bool, Type::Entity],
            vec![
                Instr::LoadVar { dst: 1, var: 5 },
                Instr::Const { dst: 2, index: 6 },
                Instr::Binary {
                    op: BinOp::Add,
                    dst: 1,
                    a: 1,
                    b: 2,
                },
                Instr::StoreVar { var: 5, src: 1 },
                Instr::Const { dst: 2, index: 7 },
                Instr::Binary {
                    op: BinOp::Eq,
                    dst: 3,
                    a: 1,
                    b: 2,
                },
                Instr::Branch {
                    cond: 3,
                    then: 7,
                    otherwise: 12,
                },
                Instr::LoadVar { dst: 4, var: 1 },
                Instr::CallNative {
                    import: 1,
                    args: vec![4],
                    dst: None,
                },
                Instr::LoadVar { dst: 4, var: 3 },
                Instr::CallNative {
                    import: 1,
                    args: vec![4],
                    dst: None,
                },
                Instr::Return { value: None },
                Instr::Return { value: None },
            ],
        ),
    ];
    m
}

/// A project with the `Spawner` and `Minion` classes.
fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    write_class(dir.path(), "Spawner", SPAWNER, Some(spawner_module()), None);
    write_class(dir.path(), "Minion", MINION, Some(minion_module()), None);
    dir
}

/// Every live instance as `(instance id, StableId of its entity)`, checking
/// each `Minion`'s `self` (its `me` variable) is its own entity.
fn instances(game: &TickLoop) -> Vec<(String, String)> {
    let driver = game.scripts.as_ref().unwrap().lock().unwrap();
    let store = game.scene_store.read();
    driver
        .runtime()
        .instance_ids()
        .iter()
        .map(|id| {
            let entity = driver.runtime().entity_of(id);
            assert_eq!(
                entity,
                driver.entity_of_instance(id),
                "{id}: driver lookup agrees"
            );
            if let Some(entity) = entity {
                assert_eq!(
                    driver.instance_of(entity),
                    Some(id.as_str()),
                    "{id}: entity -> instance"
                );
            }
            if let Some(Value::Entity(me)) = driver.runtime().variable(id, "me") {
                assert_eq!(
                    *me,
                    entity.unwrap_or(Entity::DANGLING),
                    "{id}: self is its own entity"
                );
            }
            let stable = entity
                .and_then(|e| store.world.stable_id_of(e))
                .unwrap_or_default();
            (id.clone(), stable.to_owned())
        })
        .collect()
}

fn minion(stable: &str) -> (String, String) {
    (instance_id_for(stable, &MINION.into()), stable.to_owned())
}

// ---- done-when tests ---------------------------------------------------------

static FAREWELLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A Rust class that counts its `end_play`.
#[pulsar_game::class]
pub struct Goodbye {
    value: i64,
}

impl crate::class::Class for Goodbye {
    fn end_play(&mut self, cx: &mut crate::class::Cx) {
        assert!(cx.world.is_alive(cx.entity), "still in the world");
        self.value += 1;
        FAREWELLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// `world::destroy` runs a Rust class's `end_play` while the object and the
/// component's values are still there.
#[test]
fn destroying_an_object_ends_its_rust_class_first() {
    use pulsar_scene_model::attachments::{self, NewInstance};

    let project = project();
    let level = level(
        project.path(),
        &[("spawner", None, Some((SPAWNER, "Spawner")))],
    );
    let (mut game, _) = standalone(project.path(), &level);
    game.tick_once();
    {
        let mut store = game.scene_store.write();
        let object = store.world.entity_for("Minion_rt2").unwrap();
        let instance =
            attachments::spawn_instance(&mut store.world, object, NewInstance::new("Goodbye"))
                .unwrap();
        store.world.insert(instance, Goodbye::default());
    }
    for _ in 0..3 {
        game.tick_once();
    }
    assert!(game
        .scene_store
        .read()
        .world
        .entity_for("Minion_rt2")
        .is_none());
    assert_eq!(FAREWELLS.load(std::sync::atomic::Ordering::SeqCst), 1);
}

/// A class whose `begin_play` spawns five `Minion`s and destroys two of
/// them ends with three, each running as its own entity: `begin_play` five
/// times, `end_play` twice. Identical through the standalone and the PIE
/// path.
#[test]
fn spawn_five_destroy_two_same_in_standalone_and_pie() {
    let project = project();
    let level = level(
        project.path(),
        &[("spawner", None, Some((SPAWNER, "Spawner")))],
    );

    let mut outcomes = Vec::new();
    for start in [standalone as fn(&Path, &Path) -> (TickLoop, Log), pie] {
        let (mut game, log) = start(project.path(), &level);
        for _ in 0..4 {
            game.tick_once();
        }
        let begins = events(&log).iter().filter(|(e, _)| e == "begin").count();
        let ends = events(&log).iter().filter(|(e, _)| e == "end").count();
        assert_eq!((begins, ends), (5, 2));
        assert_eq!(
            events(&log),
            [
                ev("begin", "Minion_rt1"),
                ev("begin", "Minion_rt2"),
                ev("begin", "Minion_rt3"),
                ev("begin", "Minion_rt4"),
                ev("begin", "Minion_rt5"),
                ev("end", "Minion_rt2"),
                ev("end", "Minion_rt4"),
            ],
            "spawned objects begin in spawn order; destroyed ones end"
        );
        let live = instances(&game);
        assert_eq!(
            live,
            [
                (
                    instance_id_for("spawner", &SPAWNER.into()),
                    "spawner".to_owned()
                ),
                minion("Minion_rt1"),
                minion("Minion_rt3"),
                minion("Minion_rt5"),
            ]
        );
        {
            let store = game.scene_store.read();
            let world = &store.world;
            assert!(
                world.entity_for("Minion_rt2").is_none(),
                "destroyed objects are gone"
            );
            assert!(world.entity_for("Minion_rt4").is_none());
            let rt3 = world.entity_for("Minion_rt3").unwrap();
            assert_eq!(
                pulsar_class::world::class_instance_of(world, rt3)
                    .unwrap()
                    .class
                    .as_str(),
                MINION,
                "a real class instance"
            );
            assert_eq!(
                world
                    .get::<engine_backend::scene::Transform>(rt3)
                    .unwrap()
                    .load()
                    .position,
                [2.0, 0.0, 0.0],
                "spawned at the requested position"
            );
        }
        outcomes.push((events(&log), live));
    }
    assert_eq!(
        outcomes[0], outcomes[1],
        "standalone and PIE behave identically"
    );
}

/// An object placed while playing (the editor placing a class during PIE)
/// starts its script on the next tick; removing it ends the script.
#[test]
fn placing_a_class_instance_during_play_starts_it_next_tick() {
    let project = project();
    let level = level(project.path(), &[("floor", None, None)]);
    let (mut game, log) = pie(project.path(), &level);
    game.tick_once();
    assert!(events(&log).is_empty());

    let def = ClassRegistry::scan(project.path())
        .by_name("Minion")
        .unwrap()
        .load_definition()
        .unwrap();
    let placed = {
        let mut store = game.scene_store.write();
        pulsar_class::world::instantiate_class(
            &mut store.world,
            &def,
            ClassInstance::default(),
            SpawnObject::new("Minion").with_id("placed"),
        )
        .unwrap()
        .root()
    };
    assert!(events(&log).is_empty(), "nothing runs until the next tick");
    game.tick_once();
    assert_eq!(events(&log), [ev("begin", "placed")]);
    assert_eq!(instances(&game), [minion("placed")]);

    // Deleted by the editor: end_play at the next reconcile, with `self`
    // already gone (no panic).
    game.scene_store.write().world.despawn_tree(placed);
    game.tick_once();
    assert_eq!(events(&log), [ev("begin", "placed"), ev("end", "")]);
    assert!(instances(&game).is_empty());
}

/// Instance lifecycle: disabling a
/// placed class's `ClassInstance` ends its script at the next tick, like a
/// removal; enabling it again starts a new one.
#[test]
fn disabling_a_class_instance_stops_its_script_and_enabling_restarts_it() {
    use pulsar_world_registry::pulsar_scene_model::attachments;

    let project = project();
    let level = level(project.path(), &[("floor", None, None)]);
    let (mut game, log) = pie(project.path(), &level);
    game.tick_once();
    let def = ClassRegistry::scan(project.path())
        .by_name("Minion")
        .unwrap()
        .load_definition()
        .unwrap();
    let placed = {
        let mut store = game.scene_store.write();
        pulsar_class::world::instantiate_class(
            &mut store.world,
            &def,
            ClassInstance::default(),
            SpawnObject::new("Minion").with_id("placed"),
        )
        .unwrap()
        .root()
    };
    game.tick_once();
    assert_eq!(events(&log), [ev("begin", "placed")]);

    let holder = {
        let store = game.scene_store.read();
        pulsar_class::world::class_instance_entity(&store.world, placed).unwrap()
    };
    attachments::set_enabled(&mut game.scene_store.write().world, holder, false);
    game.tick_once();
    assert_eq!(events(&log).len(), 2);
    assert_eq!(events(&log)[1].0, "end", "disabled: end_play ran");
    assert!(instances(&game).is_empty());

    // Other ticks while disabled start nothing.
    game.tick_once();
    assert_eq!(events(&log).len(), 2);

    attachments::set_enabled(&mut game.scene_store.write().world, holder, true);
    game.tick_once();
    assert_eq!(events(&log)[2], ev("begin", "placed"), "enabled again");
    assert_eq!(instances(&game), [minion("placed")]);
}

/// The driver's `ClassInstance` cursor
/// overflowing must not lose an instance placed before the flood -- the
/// driver rescans the world instead.
#[test]
fn an_overflowed_class_instance_journal_rescans() {
    let project = project();
    let level = level(project.path(), &[("floor", None, None)]);
    let (mut game, log) = pie(project.path(), &level);
    game.tick_once();

    let def = ClassRegistry::scan(project.path())
        .by_name("Minion")
        .unwrap()
        .load_definition()
        .unwrap();
    {
        let mut store = game.scene_store.write();
        pulsar_class::world::instantiate_class(
            &mut store.world,
            &def,
            ClassInstance::default(),
            SpawnObject::new("Minion").with_id("placed"),
        )
        .unwrap();
        // Evict the placement from the journal before the driver reads it.
        let junk = store.world.spawn();
        for _ in 0..=pulsar_scenedb::change_journal::DEFAULT_JOURNAL_CAPACITY {
            store.world.insert(junk, ClassInstance::default());
        }
        store.world.despawn(junk);
    }
    game.tick_once();
    assert_eq!(events(&log), [ev("begin", "placed")]);
    assert_eq!(instances(&game), [minion("placed")]);
}

/// A level replacing the shared world
/// mid-play is followed from the next tick: the driver's cursor notices it
/// belongs to the old world and rescans the new one.
#[test]
fn a_replaced_world_is_rescanned() {
    let project = project();
    let empty = level(project.path(), &[("floor", None, None)]);
    let (mut game, log) = pie(project.path(), &empty);
    game.tick_once();
    assert!(events(&log).is_empty());

    let next = level(project.path(), &[("m1", None, Some((MINION, "Minion")))]);
    let loaded =
        RuntimeLevel::load_with_classes(&next, &ClassRegistry::scan(project.path())).unwrap();
    let world = std::mem::replace(&mut loaded.scene().write().world, World::new());
    game.scene_store.write().world = world;

    game.tick_once();
    assert_eq!(events(&log), [ev("begin", "m1")]);
    assert_eq!(instances(&game), [minion("m1")]);
}

/// A level with no class instances runs no scripts, even though the
/// project has compiled classes (no `__vm_default` instances).
#[test]
fn a_level_without_class_instances_runs_no_scripts() {
    let project = project();
    let level = level(
        project.path(),
        &[("floor", None, None), ("wall", Some("floor"), None)],
    );
    for start in [standalone as fn(&Path, &Path) -> (TickLoop, Log), pie] {
        let (mut game, log) = start(project.path(), &level);
        game.tick_once();
        game.tick_once();
        assert!(instances(&game).is_empty());
        assert!(events(&log).is_empty());
    }
}

// ---- ordering, identity, globals, reload -----------------------------------

/// Level objects begin by hierarchy depth, then StableId, whatever their
/// order in the file.
#[test]
fn level_objects_begin_by_depth_then_stable_id() {
    let project = project();
    let class = Some((MINION, "Minion"));
    let level = level(
        project.path(),
        &[
            ("b", None, class),
            ("c", Some("b"), class),
            ("a", None, class),
            ("aa", Some("a"), class),
        ],
    );
    let (mut game, log) = standalone(project.path(), &level);
    game.tick_once();
    assert_eq!(
        events(&log),
        [
            ev("begin", "a"),
            ev("begin", "b"),
            ev("begin", "aa"),
            ev("begin", "c")
        ]
    );
    // Shutdown ends them in start order.
    game.end_scripts();
    assert_eq!(
        events(&log)[4..],
        [
            ev("end", "a"),
            ev("end", "b"),
            ev("end", "aa"),
            ev("end", "c")
        ]
    );
}

/// Global scripts: one unbound instance per listed class (by name or
/// GUID), started before level objects. `self` is `entity::none()`.
#[test]
fn global_scripts_get_one_unbound_instance() {
    let project = project();
    std::fs::create_dir_all(project.path().join("Pulsar")).unwrap();
    std::fs::write(
        super::scripting_config_path(project.path()),
        json!({ "global_scripts": ["Minion", MINION] }).to_string(),
    )
    .unwrap();
    assert_eq!(
        ScriptingConfig::load(project.path()).global_scripts.len(),
        2
    );
    let level = level(project.path(), &[("m", None, Some((MINION, "Minion")))]);
    let (mut game, log) = standalone(project.path(), &level);
    game.tick_once();
    assert_eq!(
        events(&log),
        [ev("begin", ""), ev("begin", "m")],
        "listed twice, started once, first"
    );
    assert_eq!(
        instances(&game),
        [
            (global_instance_id(&MINION.into()), String::new()),
            minion("m")
        ]
    );
}

/// Spawn and destroy never touch the world while a script runs: both are
/// applied at the end of the script phase. The spawned entity id is
/// reserved at once; destroying it in the same frame removes it before it
/// ever starts.
#[test]
fn spawn_and_destroy_are_applied_after_the_script_phase() {
    let project = project();
    let registry = ClassRegistry::scan(project.path());
    let mut driver = ScriptDriver::with_parts(
        super::new_runtime(),
        project.path(),
        registry,
        Default::default(),
    );
    let log = install_log(&mut driver);
    let mut world = World::new();
    driver.run_frame(&mut world, 0.0);

    // A native call outside a driver frame queues nothing.
    let spawn = driver
        .runtime()
        .natives()
        .get("world::spawn")
        .unwrap()
        .clone();
    let destroy = driver
        .runtime()
        .natives()
        .get("world::destroy")
        .unwrap()
        .clone();
    let outside = spawn
        .call(
            &mut Host::new(&mut world, Entity::DANGLING),
            &mut [
                Value::from("Minion"),
                Value::Float(0.0),
                Value::Float(0.0),
                Value::Float(0.0),
            ],
        )
        .unwrap();
    assert_eq!(outside, Value::Entity(Entity::DANGLING));

    // Inside one: queued, applied at the end.
    let scope = super::commands::CommandScope::begin();
    let mut host = Host::new(&mut world, Entity::DANGLING);
    let kept = spawn
        .call(
            &mut host,
            &mut [
                Value::from("Minion"),
                Value::Float(1.0),
                Value::Float(0.0),
                Value::Float(0.0),
            ],
        )
        .unwrap();
    let gone = spawn
        .call(
            &mut host,
            &mut [
                Value::from(MINION),
                Value::Float(2.0),
                Value::Float(0.0),
                Value::Float(0.0),
            ],
        )
        .unwrap();
    let (Value::Entity(kept), Value::Entity(gone)) = (kept, gone) else {
        panic!("entities")
    };
    destroy.call(&mut host, &mut [Value::Entity(gone)]).unwrap();
    assert!(
        world.stable_id_of(kept).is_none(),
        "reserved, not built yet"
    );
    let commands = scope.finish();
    assert_eq!(commands.len(), 3);
    let mut report = super::DriverReport::default();
    driver.apply_commands(&mut world, commands, &mut report);
    assert_eq!(report.spawned, [kept, gone]);
    assert_eq!(report.destroyed, [gone]);
    assert!(pulsar_class::world::class_instance_of(&world, kept).is_some());
    assert!(!world.is_alive(gone));

    let report = driver.run_frame(&mut world, 0.0);
    assert_eq!(
        report.started,
        [instance_id_for("Minion_rt1", &MINION.into())]
    );
    assert_eq!(
        events(&log),
        [ev("begin", "Minion_rt1")],
        "the destroyed spawn never started"
    );
}

/// `entity::despawn` is the older name of `world::destroy`: the object stays
/// until the end of the script phase, so its script gets `end_play`.
#[test]
fn despawn_waits_for_the_end_of_the_script_phase_like_destroy() {
    let runtime = super::new_runtime();
    let mut world = World::new();
    let entity = world.spawn();
    for name in ["entity::despawn", "world::destroy"] {
        let native = runtime.natives().get(name).unwrap().clone();
        let scope = super::commands::CommandScope::begin();
        native
            .call(
                &mut Host::new(&mut world, Entity::DANGLING),
                &mut [Value::Entity(entity)],
            )
            .unwrap();
        assert!(world.is_alive(entity), "{name} waits");
        let commands = scope.finish();
        assert!(
            matches!(commands[..], [super::WorldCommand::Destroy { entity: e }] if e == entity),
            "{name}"
        );
    }
}

/// Unknown classes in `world::spawn` release the reserved entity.
#[test]
fn spawning_an_unknown_class_releases_the_entity() {
    let project = project();
    let registry = ClassRegistry::scan(project.path());
    let mut driver = ScriptDriver::with_parts(
        super::new_runtime(),
        project.path(),
        registry,
        Default::default(),
    );
    let mut world = World::new();
    let entity = world.spawn();
    let mut report = super::DriverReport::default();
    driver.apply_commands(
        &mut world,
        vec![super::WorldCommand::Spawn {
            entity,
            class: "Nope".into(),
            parent: None,
            position: [0.0; 3],
            by: None,
        }],
        &mut report,
    );
    assert!(!world.is_alive(entity));
    assert_eq!(report.failures.len(), 1);
}

/// The same through the journal: a rebuild rewrites the `ClassInstance`,
/// and the next frame rebinds the slots without restarting the script.
#[test]
fn a_rebuilt_instance_keeps_its_script_and_rebinds_next_frame() {
    let project = project();
    let registry = ClassRegistry::scan(project.path());
    let def = registry
        .by_name("Minion")
        .unwrap()
        .load_definition()
        .unwrap();
    let mut scene = engine_backend::scene::new_scene();
    let world = &mut scene.world;
    let root = pulsar_class::world::instantiate_class(
        world,
        &def,
        ClassInstance::default(),
        SpawnObject::new("Minion").with_id("m"),
    )
    .unwrap()
    .root();
    let mut driver = ScriptDriver::with_parts(
        super::new_runtime(),
        project.path(),
        registry,
        Default::default(),
    );
    let log = install_log(&mut driver);
    driver.run_frame(world, 0.0);
    let mut instance = pulsar_class::world::class_instance_of(world, root).unwrap();
    instance
        .variable_overrides
        .insert("unused".into(), json!(1));
    pulsar_class::world::store_class_instance(world, root, &instance);
    let report = driver.run_frame(world, 0.0);
    assert!(report.started.is_empty() && report.stopped.is_empty());
    assert_eq!(events(&log), [ev("begin", "m")]);

    // Swapping the class restarts it as the new class.
    let spawner = ClassInstance::new(SPAWNER.into(), "Spawner");
    pulsar_class::world::store_class_instance(world, root, &spawner);
    let report = driver.run_frame(world, 0.0);
    assert_eq!(report.stopped, [instance_id_for("m", &MINION.into())]);
    assert_eq!(report.started, [instance_id_for("m", &SPAWNER.into())]);
    assert_eq!(events(&log), [ev("begin", "m"), ev("end", "m")]);
}

// ---- script events on the engine hub --------------------------------

mod script_events {
    use super::*;
    use pulsar_events::builtin::Hit;
    use pulsar_events::gamma::Channel;
    use pulsar_events::{class_channel, entity_channel};
    use pulsar_script_vm::{EventDecl, EventField, EventRef, Subscription, SubscriptionScope};

    const TARGET: &str = "target-guid";
    const SENDER: &str = "sender-guid";

    fn handler(name: &str, params: Vec<Type>, extra: Vec<Type>, code: Vec<Instr>) -> Function {
        let mut f = function(name, params, extra, code);
        f.exported = false; // handlers need not be exported
        f
    }

    /// `var += amount` (or `+= 1` with no parameter).
    fn add_to(var: u32, param: bool) -> Vec<Instr> {
        if param {
            vec![
                Instr::LoadVar { dst: 1, var },
                Instr::Binary {
                    op: BinOp::Add,
                    dst: 1,
                    a: 1,
                    b: 0,
                },
                Instr::StoreVar { var, src: 1 },
                Instr::Return { value: None },
            ]
        } else {
            vec![
                Instr::LoadVar { dst: 0, var },
                Instr::Const { dst: 1, index: 0 },
                Instr::Binary {
                    op: BinOp::Add,
                    dst: 0,
                    a: 0,
                    b: 1,
                },
                Instr::StoreVar { var, src: 0 },
                Instr::Return { value: None },
            ]
        }
    }

    /// Declares `Target.Poke(amount: int)`; handles `Hit` (self), `LevelLoaded`
    /// (global) and `Target.Poke` (self and class) by counting.
    fn target_module() -> Module {
        let mut m = Module::new("Target");
        m.variables = ["hits", "last_other", "level_loads", "pokes", "class_pokes"]
            .into_iter()
            .map(|name| Variable {
                name: name.into(),
                ty: if name == "last_other" {
                    Type::Entity
                } else {
                    Type::Int
                },
                default: None,
                id: None,
            })
            .collect();
        m.constants = vec![Constant::Int(1)];
        let mut on_hit = add_to(0, false);
        on_hit.insert(4, Instr::StoreVar { var: 1, src: 3 });
        m.functions = vec![
            // on_hit(entity, other): registers entity, other, then scratch.
            handler(
                "on_hit",
                vec![Type::Entity, Type::Entity],
                vec![Type::Int, Type::Int],
                vec![
                    Instr::LoadVar { dst: 2, var: 0 },
                    Instr::Const { dst: 3, index: 0 },
                    Instr::Binary {
                        op: BinOp::Add,
                        dst: 2,
                        a: 2,
                        b: 3,
                    },
                    Instr::StoreVar { var: 0, src: 2 },
                    Instr::StoreVar { var: 1, src: 1 },
                    Instr::Return { value: None },
                ],
            ),
            handler(
                "on_level_loaded",
                vec![],
                vec![Type::Int, Type::Int],
                add_to(2, false),
            ),
            handler("on_poke", vec![Type::Int], vec![Type::Int], add_to(3, true)),
            handler(
                "on_class_poke",
                vec![Type::Int],
                vec![Type::Int],
                add_to(4, true),
            ),
        ];
        drop(on_hit);
        m.events = vec![EventDecl {
            name: "Target.Poke".into(),
            fields: vec![EventField::new("amount", Type::Int)],
        }];
        let sub = |event: &str, handler: u32, scope: SubscriptionScope| Subscription {
            event: EventRef::Name(event.into()),
            handler,
            scope,
        };
        m.subscriptions = vec![
            sub("Hit", 0, SubscriptionScope::Self_),
            sub("LevelLoaded", 1, SubscriptionScope::Global),
            sub("Target.Poke", 2, SubscriptionScope::Self_),
            sub("Target.Poke", 3, SubscriptionScope::Class),
        ];
        m
    }

    /// A global script: `begin_play` sends `Target.Poke(5)` to object `b`
    /// and `Target.Poke(2)` to the `Target` class; `bad()` emits
    /// `Target.Poke` with a string.
    fn sender_module() -> Module {
        let mut m = Module::new("Sender");
        m.constants = vec![
            Constant::Str("b".into()),
            Constant::Str("Target.Poke".into()),
            Constant::Int(5),
            Constant::Str("Target".into()),
            Constant::Int(2),
            Constant::Str("oops".into()),
        ];
        m.imports = vec![
            import("world::find_by_stable_id", vec![Type::Str], Type::Entity),
            import(
                "event::send",
                vec![Type::Entity, Type::Str, Type::Int],
                Type::Unit,
            ),
            import(
                "event::emit_to_class",
                vec![Type::Str, Type::Str, Type::Int],
                Type::Unit,
            ),
            import("event::emit", vec![Type::Str, Type::Str], Type::Unit),
        ];
        m.functions = vec![
            function(
                "begin_play",
                vec![],
                vec![Type::Str, Type::Entity, Type::Str, Type::Int, Type::Str],
                vec![
                    Instr::Const { dst: 0, index: 0 },
                    Instr::CallNative {
                        import: 0,
                        args: vec![0],
                        dst: Some(1),
                    },
                    Instr::Const { dst: 2, index: 1 },
                    Instr::Const { dst: 3, index: 2 },
                    Instr::CallNative {
                        import: 1,
                        args: vec![1, 2, 3],
                        dst: None,
                    },
                    Instr::Const { dst: 4, index: 3 },
                    Instr::Const { dst: 3, index: 4 },
                    Instr::CallNative {
                        import: 2,
                        args: vec![4, 2, 3],
                        dst: None,
                    },
                    Instr::Return { value: None },
                ],
            ),
            function(
                "bad",
                vec![],
                vec![Type::Str, Type::Str],
                vec![
                    Instr::Const { dst: 0, index: 1 },
                    Instr::Const { dst: 1, index: 5 },
                    Instr::CallNative {
                        import: 3,
                        args: vec![0, 1],
                        dst: None,
                    },
                    Instr::Return { value: None },
                ],
            ),
        ];
        m
    }

    fn events_project() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        write_class(dir.path(), "Target", TARGET, Some(target_module()), None);
        write_class(dir.path(), "Sender", SENDER, Some(sender_module()), None);
        std::fs::create_dir_all(dir.path().join("Pulsar")).unwrap();
        std::fs::write(
            super::super::scripting_config_path(dir.path()),
            json!({ "global_scripts": ["Sender"] }).to_string(),
        )
        .unwrap();
        dir
    }

    fn target_level(root: &Path) -> PathBuf {
        let class = Some((TARGET, "Target"));
        level(root, &[("a", None, class), ("b", None, class)])
    }

    fn id(stable: &str) -> String {
        instance_id_for(stable, &TARGET.into())
    }

    fn int(game: &TickLoop, instance: &str, var: &str) -> i64 {
        let driver = game.scripts.as_ref().unwrap().lock().unwrap();
        match driver.runtime().variable(instance, var) {
            Some(Value::Int(i)) => *i,
            other => panic!("{instance}.{var}: {other:?}"),
        }
    }

    fn entity(game: &TickLoop, stable: &str) -> Entity {
        game.scene_store.read().world.entity_for(stable).unwrap()
    }

    fn subscriptions_of(game: &TickLoop, instance: &str) -> usize {
        game.scripts
            .as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .events()
            .unwrap()
            .subscriptions_of(instance)
    }

    /// Declared events, sends to one entity and to a class, LevelLoaded
    /// once per instance, and a hit that reaches only its own entity.
    #[test]
    fn script_events_reach_only_their_targets() {
        let project = events_project();
        let level = target_level(project.path());
        let (mut game, _log) = standalone(project.path(), &level);
        let poke = game.events.descriptor_by_name("Target.Poke");
        assert!(
            poke.is_some(),
            "the project's events are declared when scripting is enabled"
        );

        game.tick_once(); // a and b start; Sender sends in begin_play
        let poke = game
            .events
            .descriptor_by_name("Target.Poke")
            .expect("declared by Target");
        assert_eq!(subscriptions_of(&game, &id("a")), 4);
        assert_eq!(
            game.events.subscriber_count(poke.id, class_channel(TARGET)),
            2,
            "both instances on their class channel"
        );
        assert_eq!(
            int(&game, &id("b"), "pokes"),
            0,
            "delivered, not run, until the next script phase"
        );

        game.tick_once(); // handlers run
        assert_eq!(
            (int(&game, &id("a"), "pokes"), int(&game, &id("b"), "pokes")),
            (0, 5),
            "only b"
        );
        assert_eq!(
            (
                int(&game, &id("a"), "class_pokes"),
                int(&game, &id("b"), "class_pokes")
            ),
            (2, 2)
        );
        assert_eq!(
            (
                int(&game, &id("a"), "level_loads"),
                int(&game, &id("b"), "level_loads")
            ),
            (1, 1)
        );

        // Physics reports a hit on a (simulated: published on its entity
        // channel, as the physics step would).
        let (a, b) = (entity(&game, "a"), entity(&game, "b"));
        game.events.publish(
            entity_channel(a.bits()),
            Hit {
                entity: a.bits(),
                other: b.bits(),
                impulse: 3.0,
                ..Default::default()
            },
        );
        game.tick_once();
        assert_eq!(
            (int(&game, &id("a"), "hits"), int(&game, &id("b"), "hits")),
            (1, 0),
            "only a's handler"
        );
        {
            let driver = game.scripts.as_ref().unwrap().lock().unwrap();
            assert_eq!(
                driver.runtime().variable(&id("a"), "last_other"),
                Some(&Value::Entity(b))
            );
        }

        // An object placed later never sees LevelLoaded; the others saw it once.
        let def = ClassRegistry::scan(project.path())
            .by_name("Target")
            .unwrap()
            .load_definition()
            .unwrap();
        pulsar_class::world::instantiate_class(
            &mut game.scene_store.write().world,
            &def,
            ClassInstance::default(),
            SpawnObject::new("Target").with_id("late"),
        )
        .unwrap();
        for _ in 0..3 {
            game.tick_once();
        }
        assert_eq!(int(&game, &id("late"), "level_loads"), 0);
        assert_eq!(
            (
                int(&game, &id("a"), "level_loads"),
                int(&game, &id("b"), "level_loads")
            ),
            (1, 1)
        );

        // A bad event call is a script error, not a panic.
        {
            let mut driver = game.scripts.as_ref().unwrap().lock().unwrap();
            let sender = global_instance_id(&SENDER.into());
            let mut store = game.scene_store.write();
            let err = driver
                .runtime_mut()
                .send_event(&sender, "bad", &[], &mut store.world)
                .unwrap_err();
            assert!(
                err.to_string().contains("Target.Poke") && err.to_string().contains("field 0"),
                "{err}"
            );
        }
    }

    /// Despawning an instance drops its subscriptions (and its queued calls).
    #[test]
    fn despawning_an_instance_removes_its_subscriptions() {
        let project = events_project();
        let level = target_level(project.path());
        let (mut game, _log) = pie(project.path(), &level);
        game.tick_once();
        let hit = game.events.descriptor_by_name("Hit").unwrap().id;
        let b = entity(&game, "b");
        assert_eq!(
            game.events.subscriber_count(hit, entity_channel(b.bits())),
            1
        );

        // A hit queued for b, then b is deleted before it is delivered.
        game.events.publish(
            entity_channel(b.bits()),
            Hit {
                entity: b.bits(),
                other: 0,
                impulse: 1.0,
                ..Default::default()
            },
        );
        game.scene_store.write().world.despawn_tree(b);
        game.tick_once();
        assert_eq!(subscriptions_of(&game, &id("b")), 0);
        assert_eq!(
            game.events.subscriber_count(hit, entity_channel(b.bits())),
            0
        );
        let poke = game.events.descriptor_by_name("Target.Poke").unwrap().id;
        assert_eq!(
            game.events.subscriber_count(poke, class_channel(TARGET)),
            1,
            "only a is left"
        );
        let driver = game.scripts.as_ref().unwrap().lock().unwrap();
        assert!(driver.runtime().class_of(&id("b")).is_none());
        assert_eq!(driver.events().unwrap().pending_calls(), 0);
    }

    fn hub_is_clean(game: &TickLoop) {
        let driver = game.scripts.as_ref().unwrap().lock().unwrap();
        let events = driver.events().unwrap();
        assert_eq!(events.subscription_count(), 0, "no script subscriptions");
        assert_eq!(events.pending_calls(), 0, "no queued handler calls");
        assert_eq!(events.bridge().timer_count(), 0);
        assert_eq!(game.events.queued_len(), 0, "no queued events");
        let store = game.scene_store.read();
        for info in game.events.events() {
            let id = info.descriptor.id;
            assert_eq!(
                game.events.subscriber_count(id, Channel::Global),
                0,
                "{}",
                info.descriptor.name
            );
            assert_eq!(game.events.subscriber_count(id, class_channel(TARGET)), 0);
            for stable in ["a", "b"] {
                let e = store.world.entity_for(stable).unwrap();
                assert_eq!(
                    game.events.subscriber_count(id, entity_channel(e.bits())),
                    0
                );
            }
        }
    }

    /// Play, stop, play again on the editor's world: stopping leaves no
    /// subscriptions or queued events, and the second session starts fresh
    /// (LevelLoaded once per instance again).
    #[test]
    fn pie_play_stop_play_leaves_nothing_behind() {
        let project = events_project();
        let level = target_level(project.path());
        let editor =
            RuntimeLevel::load_with_classes(&level, &ClassRegistry::scan(project.path())).unwrap();
        for session in 0..2 {
            let mut game = TickLoop::with_scene_store(editor.scene(), TickMode::default(), 0);
            game.enable_scripting(project.path());
            for _ in 0..3 {
                game.tick_once();
            }
            assert_eq!(int(&game, &id("a"), "level_loads"), 1, "session {session}");
            assert_eq!(int(&game, &id("b"), "pokes"), 5, "session {session}");
            // Stop with work in flight: a queued hit and a queued script send.
            let a = entity(&game, "a");
            game.events.publish(
                entity_channel(a.bits()),
                Hit {
                    entity: a.bits(),
                    other: 0,
                    impulse: 1.0,
                    ..Default::default()
                },
            );
            game.end_scripts();
            hub_is_clean(&game);
        }
    }

    // ---- a plugin library publishing to scripts ----------------------------

    fn plugin() -> &'static std::sync::Mutex<libloading::Library> {
        static PLUGIN: std::sync::OnceLock<std::sync::Mutex<libloading::Library>> =
            std::sync::OnceLock::new();
        PLUGIN.get_or_init(|| {
            let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../pulsar_events/tests/fixtures/plugin/Cargo.toml");
            // `<target>/debug/deps/<this test>` -> `<target>/tmp`, the
            // directory pulsar_events' own plugin test builds into.
            let exe = std::env::current_exe().unwrap();
            let target_dir = exe
                .ancestors()
                .nth(3)
                .unwrap()
                .join("tmp")
                .join("pulsar-events-test-plugin");
            let status = std::process::Command::new(
                std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()),
            )
            .args(["build", "--release", "--quiet", "--manifest-path"])
            .arg(&manifest)
            .arg("--target-dir")
            .arg(&target_dir)
            .env_remove("RUSTFLAGS")
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .status()
            .expect("cargo");
            assert!(status.success(), "building the test plugin failed");
            let path = target_dir
                .join("release")
                .join(libloading::library_filename("pulsar_events_test_plugin"));
            std::sync::Mutex::new(
                // SAFETY: loading runs the fixture's initializers; it is a test
                // plugin built just above from this repository, and the
                // library is kept for the process (never unloaded).
                unsafe { libloading::Library::new(&path) }.expect("load the test plugin"),
            )
        })
    }

    /// A separately compiled plugin, holding the session hub through
    /// Gamma's `ForeignBus`, publishes a `Hit` (its own copy of the type):
    /// the target's script handler runs; the other instance's does not.
    #[test]
    fn a_plugin_event_reaches_a_script_handler() {
        let project = events_project();
        let level = target_level(project.path());
        let (mut game, _log) = standalone(project.path(), &level);
        game.tick_once();
        let lib = plugin().lock().unwrap();
        // SAFETY: the fixture exports `fixture_attach_hub` with this signature
        // (`pulsar_events/tests/fixtures/plugin`).
        let attach: libloading::Symbol<
            unsafe extern "C" fn(pulsar_events::gamma::ffi::RawBus) -> u32,
        > = unsafe { lib.get(b"fixture_attach_hub") }.unwrap();
        // SAFETY: `attach`'s contract is a fresh `EventHub::export_raw()`, which
        // this is; the hub outlives the plugin's use of it (`fixture_shutdown`
        // below drops it first).
        assert_eq!(unsafe { attach(game.events.export_raw()) }, 0);
        // SAFETY: the fixture exports `fixture_publish_hit` with this signature.
        let publish_hit: libloading::Symbol<extern "C" fn(u64, u64, f64) -> u32> =
            unsafe { lib.get(b"fixture_publish_hit") }.unwrap();
        let (a, b) = (entity(&game, "a"), entity(&game, "b"));
        assert_eq!(publish_hit(b.bits(), a.bits(), 4.0), 0);
        game.tick_once();
        assert_eq!(
            (int(&game, &id("a"), "hits"), int(&game, &id("b"), "hits")),
            (0, 1)
        );
        {
            let driver = game.scripts.as_ref().unwrap().lock().unwrap();
            assert_eq!(
                driver.runtime().variable(&id("b"), "last_other"),
                Some(&Value::Entity(a))
            );
        }
        // SAFETY: the fixture exports `fixture_shutdown` as `extern "C" fn()`.
        unsafe { lib.get::<extern "C" fn()>(b"fixture_shutdown").unwrap()() };
    }
}

// ---- Play-in-Editor sessions ------------------------------------------

#[cfg(feature = "client")]
mod pie_session {
    use super::*;
    use crate::embed::PieSession;
    use pulsar_events::{AssetKind, AssetUpdated, ProblemSeverity};
    use pulsar_pie_abi::control;
    use pulsar_script_vm::{DebugInfo, EventRef, SourceLoc, Subscription, SubscriptionScope};

    const COUNTER: &str = "counter-guid";

    /// `Counter`: `tick` adds `step` to `count`; `begin_play` starts a
    /// looping 100 s timer, then waits 0.05 s and sets `late`; `on_key`
    /// handles `KeyDown` on the global channel.
    fn counter_module(step: i64) -> Module {
        let mut m = Module::new("Counter");
        m.variables = vec![
            Variable {
                name: "count".into(),
                ty: Type::Int,
                default: None,
                id: None,
            },
            Variable {
                name: "late".into(),
                ty: Type::Bool,
                default: None,
                id: None,
            },
            Variable {
                name: "timer".into(),
                ty: Type::Int,
                default: None,
                id: None,
            },
        ];
        m.constants = vec![
            Constant::Int(step),
            Constant::Float(0.05),
            Constant::Bool(true),
            Constant::Float(100.0),
        ];
        m.imports = vec![import(
            "timer::set",
            vec![Type::Float, Type::Bool],
            Type::Int,
        )];
        m.functions = vec![
            function(
                "begin_play",
                vec![],
                vec![Type::Float, Type::Bool, Type::Int],
                vec![
                    Instr::Const { dst: 0, index: 3 },
                    Instr::Const { dst: 1, index: 2 },
                    Instr::CallNative {
                        import: 0,
                        args: vec![0, 1],
                        dst: Some(2),
                    },
                    Instr::StoreVar { var: 2, src: 2 },
                    Instr::Const { dst: 0, index: 1 },
                    Instr::Wait { seconds: 0 },
                    Instr::Const { dst: 1, index: 2 },
                    Instr::StoreVar { var: 1, src: 1 },
                    Instr::Return { value: None },
                ],
            ),
            function(
                "tick",
                vec![Type::Float],
                vec![Type::Int, Type::Int],
                vec![
                    Instr::LoadVar { dst: 1, var: 0 },
                    Instr::Const { dst: 2, index: 0 },
                    Instr::Binary {
                        op: BinOp::Add,
                        dst: 1,
                        a: 1,
                        b: 2,
                    },
                    Instr::StoreVar { var: 0, src: 1 },
                    Instr::Return { value: None },
                ],
            ),
            function(
                "on_key",
                vec![Type::Int],
                vec![],
                vec![Instr::Return { value: None }],
            ),
        ];
        m.subscriptions = vec![Subscription {
            event: EventRef::Name("KeyDown".into()),
            handler: 2,
            scope: SubscriptionScope::Global,
        }];
        m
    }

    fn counter_project() -> tempfile::TempDir {
        counter_project_with(COUNTER)
    }

    /// Asset updates go to every session in the process (tests run in
    /// parallel): a test that publishes one uses its own class GUID.
    fn counter_project_with(guid: &str) -> tempfile::TempDir {
        let dir = project();
        write_class(dir.path(), "Counter", guid, Some(counter_module(1)), None);
        dir
    }

    /// What `begin_pie` + the PIE host do: the editor world already holds
    /// the level, the game adopts it, `setup()` enables scripting.
    fn start(root: &Path, store: &engine_backend::scene::SharedScene) -> (PieSession, Log) {
        let mut game = TickLoop::with_scene_store(
            Arc::clone(store),
            TickMode::Fixed {
                dt: std::time::Duration::from_millis(20),
            },
            0,
        );
        let log = install_log(&mut game.enable_scripting(root).lock().unwrap());
        (PieSession::new(game, Some("test.level".into())), log)
    }

    fn editor_world(root: &Path, level: &Path) -> engine_backend::scene::SharedScene {
        RuntimeLevel::load_with_classes(level, &ClassRegistry::scan(root))
            .unwrap()
            .scene()
    }

    fn var(session: &PieSession, id: &str, name: &str) -> Option<Value> {
        let driver = session.tick_loop.scripts.as_ref().unwrap().lock().unwrap();
        driver.runtime().variable(id, name).cloned()
    }

    fn counter_id(stable: &str) -> String {
        instance_id_for(stable, &COUNTER.into())
    }

    /// What `level_editor_play_inspect` asks a running game.
    #[test]
    fn a_running_game_is_read_by_name_and_a_condition_follows_its_ticks() {
        use crate::inspect::{Condition, Inspect, Op};
        let project = counter_project();
        let level = level(
            project.path(),
            &[
                ("c1", None, Some((COUNTER, "Counter"))),
                ("rock", None, None),
            ],
        );
        let store = editor_world(project.path(), &level);
        let (mut session, _log) = start(project.path(), &store);
        session.tick();
        session.tick();

        let read = session
            .inspect(&Inspect {
                objects: vec!["c1".into(), "nobody".into()],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(read["details"][0]["class"], "Counter");
        assert_eq!(
            read["details"][0]["position"],
            serde_json::json!([0.0, 0.0, 0.0])
        );
        assert!(read["details"][0]["variables"]["count"].as_i64().unwrap() >= 1);
        assert_eq!(read["missing"], serde_json::json!(["nobody"]));
        assert!(read.get("objects").is_none(), "only what was named: {read}");

        let all = session.inspect(&Inspect::default()).unwrap();
        assert_eq!(all["total_objects"], 2);
        let one = session
            .inspect(&Inspect {
                limit: 1,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(one["objects"].as_array().unwrap().len(), 1);
        assert_eq!(one["next_offset"], 1);

        let now = read["details"][0]["variables"]["count"].as_i64().unwrap();
        let wait = Inspect {
            condition: Some(Condition {
                object: "c1".into(),
                variable: Some("count".into()),
                component: None,
                field: None,
                op: Op::Greater,
                value: serde_json::json!(now),
                pinned: None,
            }),
            only_when_met: true,
            ..Default::default()
        };
        let not_yet = session.inspect(&wait).unwrap();
        assert_eq!(not_yet["condition"]["met"], false);
        assert_eq!(not_yet["condition"]["object_id"], "c1");
        assert!(not_yet.get("objects").is_none());
        session.tick();
        let met = session.inspect(&wait).unwrap();
        assert_eq!(met["condition"]["met"], true);
        assert_eq!(met["total_objects"], 2, "met: the whole answer");

        let ask = |object: &str, variable: &str| {
            let mut query = wait.clone();
            let condition = query.condition.as_mut().unwrap();
            condition.object = object.into();
            condition.variable = Some(variable.into());
            session.inspect(&query)
        };
        let error = ask("c1", "cuont").unwrap_err();
        assert!(error.contains("count"), "a typo is told at once: {error}");
        let absent = ask("nobody", "count").unwrap();
        assert_eq!(absent["condition"]["met"], false);
        assert!(absent["condition"]["why"]
            .as_str()
            .unwrap()
            .contains("nobody"));

        let answer = session.request("{\"nonsense\":{}}");
        assert!(answer.contains("does not understand"), "{answer}");
        session.shutdown();
    }

    /// What `level_editor_play_call` asks a running game.
    #[test]
    fn a_method_is_listed_and_called_and_a_wrong_call_runs_nothing() {
        use crate::play_call::Call;
        use crate::test_probe::VmProbe;
        let project = counter_project();
        let level = level(project.path(), &[("rock", None, None)]);
        let store = editor_world(project.path(), &level);
        let (mut session, _log) = start(project.path(), &store);
        session.tick();
        {
            let world = &mut store.write().world;
            let rock = world.entity_for("rock").unwrap();
            for charges in [3, i32::MAX] {
                pulsar_world_registry::attach_value(world, rock, VmProbe { charges })
                    .expect("attached");
            }
        }
        let charges = |session: &PieSession| {
            session
                .inspect(&crate::inspect::Inspect {
                    objects: vec!["rock".into()],
                    ..Default::default()
                })
                .unwrap()["details"][0]["components"][0]["fields"]["charges"]
                .clone()
        };

        let listed = session
            .call(&Call {
                object: "rock".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(listed["components"][0]["class_name"], "VmProbe");
        assert_eq!(listed["components"][1]["index"], 1);
        let methods = listed["components"][0]["methods"].as_array().unwrap();
        let names: Vec<_> = methods
            .iter()
            .map(|m| m["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["spend", "set_charges", "give", "add_charges"]);
        assert_eq!(methods[3]["parameters"][0]["name"], "amount");

        let call = Call {
            object: "rock".into(),
            component: Some("VmProbe".into()),
            method: Some("add_charges".into()),
            args: vec![json!(4)],
            ..Default::default()
        };
        for (wrong, reason) in [
            (
                Call {
                    object: "nobody".into(),
                    ..call.clone()
                },
                "rock",
            ),
            (
                Call {
                    component: Some("Nothing".into()),
                    ..call.clone()
                },
                "VmProbe",
            ),
            (
                Call {
                    index: Some(2),
                    ..call.clone()
                },
                "below 2",
            ),
            (
                Call {
                    method: Some("add_charge".into()),
                    ..call.clone()
                },
                "add_charges",
            ),
            (
                Call {
                    args: Vec::new(),
                    ..call.clone()
                },
                "amount",
            ),
            (
                Call {
                    args: vec![json!("four")],
                    ..call.clone()
                },
                "amount",
            ),
        ] {
            let error = session.call(&wrong).unwrap_err();
            assert!(error.contains(reason), "{reason}: {error}");
        }
        assert_eq!(charges(&session), 3, "nothing ran");

        session.control(control::PAUSE, 0);
        let done = session.call(&call).unwrap();
        assert_eq!(done["returned"], 7);
        assert_eq!(done["paused"], true);
        assert_eq!(charges(&session), 7);

        // What the component's `#[component_methods]` block offers.
        let block = |method: &str, index, args| Call {
            method: Some(method.into()),
            index: Some(index),
            args,
            ..call.clone()
        };
        let spent = session.call(&block("spend", 1, vec![json!(7)])).unwrap();
        assert_eq!(
            spent["returned"],
            i32::MAX - 7,
            "the second one of the class"
        );
        session
            .call(&block("give", 1, vec![json!("rock"), json!(2)]))
            .unwrap();
        assert_eq!(charges(&session), 9);
        session.call(&block("spend", 0, vec![json!(2)])).unwrap();
        session
            .call(&block("add_charges", 1, vec![json!(9)]))
            .unwrap();
        let error = session
            .call(&block("give", 0, vec![json!(null), json!(2)]))
            .unwrap_err();
        assert!(error.contains("give` ran and failed"), "{error}");
        assert!(error.contains("no VmProbe"), "{error}");
        // The block's method, not the one the class registers by that name.
        session
            .call(&block("set_charges", 0, vec![json!(1)]))
            .unwrap();
        assert_eq!(charges(&session), 10);
        session
            .call(&block("add_charges", 0, vec![json!(-3)]))
            .unwrap();

        let request = serde_json::to_string(&crate::inspect::Request::Call(Call {
            index: Some(1),
            ..call
        }))
        .unwrap();
        let answer = session.request(&request);
        assert!(answer.contains("panicked"), "{answer}");
        assert_eq!(charges(&session), 7, "the game goes on");
        session.shutdown();
    }

    /// Done-when: two placed instances each run bound to their own
    /// entity, and a third placed during Play starts on the next tick.
    #[test]
    fn placed_instances_run_bound_and_a_drop_during_play_starts() {
        let project = counter_project();
        let level = level(
            project.path(),
            &[
                ("c1", None, Some((COUNTER, "Counter"))),
                ("c2", None, Some((COUNTER, "Counter"))),
            ],
        );
        let store = editor_world(project.path(), &level);
        let (mut session, _log) = start(project.path(), &store);
        session.tick();
        session.tick();
        {
            let driver = session.tick_loop.scripts.as_ref().unwrap().lock().unwrap();
            let world = &store.read().world;
            let bound: Vec<(String, String)> = driver
                .bound_instances()
                .into_iter()
                .map(|(entity, id)| (id, world.stable_id_of(entity).unwrap().to_owned()))
                .collect();
            assert_eq!(
                bound,
                [
                    (counter_id("c1"), "c1".to_owned()),
                    (counter_id("c2"), "c2".to_owned())
                ]
            );
        }
        assert_eq!(
            var(&session, &counter_id("c1"), "count"),
            Some(Value::Int(2))
        );
        assert_eq!(
            var(&session, &counter_id("c2"), "count"),
            Some(Value::Int(2))
        );

        // The editor drops a third one while playing.
        let def = ClassRegistry::scan(project.path())
            .by_name("Counter")
            .unwrap()
            .load_definition()
            .unwrap();
        pulsar_class::world::instantiate_class(
            &mut store.write().world,
            &def,
            ClassInstance::default(),
            SpawnObject::new("Counter").with_id("c3"),
        )
        .unwrap();
        session.tick();
        assert_eq!(
            var(&session, &counter_id("c3"), "count"),
            Some(Value::Int(1)),
            "started and ticked"
        );
        assert_eq!(
            var(&session, &counter_id("c1"), "count"),
            Some(Value::Int(3))
        );
        session.shutdown();
    }

    /// A class compiled during Play (a new module.json and an
    /// `AssetUpdated`, as the Blueprint editor publishes) changes behaviour
    /// at the next tick with no rebuild: variables keep their values and a
    /// waiting call whose code keeps its layout finishes in the new code.
    #[test]
    fn class_reload_during_play_changes_behaviour_and_keeps_state() {
        const GUID: &str = "counter-reload-guid";
        let project = counter_project_with(GUID);
        let level = level(project.path(), &[("c1", None, Some((GUID, "Counter")))]);
        let store = editor_world(project.path(), &level);
        let (mut session, _log) = start(project.path(), &store);
        session.tick();
        session.tick();
        let id = instance_id_for("c1", &GUID.into());
        let timers = |s: &PieSession| {
            s.tick_loop
                .scripts
                .as_ref()
                .unwrap()
                .lock()
                .unwrap()
                .events()
                .unwrap()
                .bridge()
                .timer_count()
        };
        assert_eq!(timers(&session), 1);
        assert_eq!(var(&session, &id, "count"), Some(Value::Int(2)));
        assert_eq!(
            var(&session, &id, "late"),
            Some(Value::Bool(false)),
            "still waiting"
        );
        let waiting = |s: &PieSession| {
            s.tick_loop
                .scripts
                .as_ref()
                .unwrap()
                .lock()
                .unwrap()
                .runtime()
                .waiting_calls(&id)
        };
        assert_eq!(waiting(&session), 1);

        // The graph is edited and compiled: `tick` now adds 10.
        let dir = project.path().join("src/classes/Counter");
        store_module(project.path(), &dir, GUID, &counter_module(10));
        session.asset_updated(
            AssetUpdated::new(AssetKind::Blueprint)
                .with_id(GUID)
                .with_path(dir),
        );
        assert_eq!(
            var(&session, &id, "count"),
            Some(Value::Int(2)),
            "applied at the next frame, not now"
        );
        session.tick();
        assert_eq!(
            var(&session, &id, "count"),
            Some(Value::Int(12)),
            "new code, old value"
        );
        // It was due this frame: it survived the reload (a dropped call
        // never sets `late`) and finished.
        assert_eq!(waiting(&session), 0);
        assert_eq!(
            var(&session, &id, "late"),
            Some(Value::Bool(true)),
            "the waiting call survived the reload"
        );
        session.tick();
        assert_eq!(var(&session, &id, "count"), Some(Value::Int(22)));
        assert_eq!(
            timers(&session),
            1,
            "the instance's timer survived the reload"
        );
        assert!(session.problems().is_empty(), "{:?}", session.problems());
        session.shutdown();
    }

    /// A class edited into something that cannot be loaded while the game
    /// plays keeps running its old code; the next good one takes over.
    /// Two games in one process, each with its own project and world, whose
    /// class has the same id: neither runs the other's code or counts on the
    /// other's variables.
    #[test]
    fn two_games_in_one_process_share_no_script_state() {
        const GUID: &str = "counter-two-games-guid";
        let game = |step: i64| {
            let project = project();
            let module = counter_module(step);
            write_class(project.path(), "Counter", GUID, Some(module), None);
            let level = level(project.path(), &[("c1", None, Some((GUID, "Counter")))]);
            let store = editor_world(project.path(), &level);
            let (session, _log) = start(project.path(), &store);
            (project, session)
        };
        let (_first_project, mut first) = game(1);
        let (_second_project, mut second) = game(10);
        let id = instance_id_for("c1", &GUID.into());

        first.tick();
        first.tick();
        assert_eq!(var(&first, &id, "count"), Some(Value::Int(2)));
        assert_ne!(var(&second, &id, "count"), Some(Value::Int(20)));
        second.tick();
        first.tick();
        assert_eq!(var(&first, &id, "count"), Some(Value::Int(3)));
        assert_eq!(var(&second, &id, "count"), Some(Value::Int(10)));
    }

    #[test]
    fn a_class_that_does_not_load_during_play_keeps_its_old_code() {
        const GUID: &str = "counter-broken-guid";
        let project = counter_project_with(GUID);
        let level = level(project.path(), &[("c1", None, Some((GUID, "Counter")))]);
        let store = editor_world(project.path(), &level);
        let (mut session, _log) = start(project.path(), &store);
        session.tick();
        session.tick();
        let id = instance_id_for("c1", &GUID.into());
        assert_eq!(var(&session, &id, "count"), Some(Value::Int(2)));

        let dir = project.path().join("src/classes/Counter");
        let edit = |session: &mut PieSession, module: &Module| {
            store_module(project.path(), &dir, GUID, module);
            session.asset_updated(
                AssetUpdated::new(AssetKind::Blueprint)
                    .with_id(GUID)
                    .with_path(dir.clone()),
            );
            session.tick();
        };
        let mut broken = counter_module(10);
        broken
            .imports
            .push(import("nope::missing", vec![], Type::Unit));
        edit(&mut session, &broken);
        assert_eq!(
            var(&session, &id, "count"),
            Some(Value::Int(3)),
            "the old code still runs, on the old values"
        );
        assert!(
            !session.take_problems().is_empty(),
            "and the failure is said"
        );

        edit(&mut session, &counter_module(10));
        assert_eq!(var(&session, &id, "count"), Some(Value::Int(13)));
        session.shutdown();
    }

    /// Pause stops the simulation, step runs single frames, resume goes on.
    #[test]
    fn pause_step_and_resume() {
        let project = counter_project();
        let level = level(project.path(), &[("c1", None, Some((COUNTER, "Counter")))]);
        let store = editor_world(project.path(), &level);
        let (mut session, _log) = start(project.path(), &store);
        let id = counter_id("c1");
        session.tick();
        assert_eq!(session.control(control::PAUSE, 0), 1);
        assert_eq!(session.control(control::IS_PAUSED, 0), 1);
        let frame = session.control(control::FRAME, 0);
        for _ in 0..3 {
            session.tick();
        }
        assert_eq!(var(&session, &id, "count"), Some(Value::Int(1)), "paused");
        assert_eq!(session.control(control::FRAME, 0), frame);
        assert_eq!(session.control(control::STEP, 2), 1);
        for _ in 0..3 {
            session.tick();
        }
        assert_eq!(
            var(&session, &id, "count"),
            Some(Value::Int(3)),
            "two steps"
        );
        assert_eq!(session.control(control::FRAME, 0), frame + 2);
        session.control(control::RESUME, 0);
        assert_eq!(
            session.control(control::STEP, 1),
            0,
            "steps only while paused"
        );
        session.tick();
        assert_eq!(var(&session, &id, "count"), Some(Value::Int(4)));
        session.shutdown();
    }

    const FUSE: &str = "fuse-guid";

    /// `Fuse`: `begin_play` starts a repeating 0.05 s timer (`fire`, which
    /// reports `timer`) and a looping event timer, then waits 0.1 s (a Delay)
    /// and reports `delay`.
    fn fuse_module() -> Module {
        let mut m = Module::new("Fuse");
        m.constants = vec![
            Constant::Str("fire".into()),
            Constant::Float(0.05),
            Constant::Float(0.1),
            Constant::Float(100.0),
            Constant::Bool(true),
            Constant::Str("timer".into()),
            Constant::Str("delay".into()),
        ];
        m.imports = vec![
            import("schedule::repeat", vec![Type::Str, Type::Float], Type::Int),
            import("timer::set", vec![Type::Float, Type::Bool], Type::Int),
            import("test::event", vec![Type::Str], Type::Unit),
        ];
        m.functions = vec![
            function(
                "begin_play",
                vec![],
                vec![Type::Str, Type::Float, Type::Int, Type::Bool],
                vec![
                    Instr::Const { dst: 0, index: 0 },
                    Instr::Const { dst: 1, index: 1 },
                    Instr::CallNative {
                        import: 0,
                        args: vec![0, 1],
                        dst: Some(2),
                    },
                    Instr::Const { dst: 1, index: 3 },
                    Instr::Const { dst: 3, index: 4 },
                    Instr::CallNative {
                        import: 1,
                        args: vec![1, 3],
                        dst: Some(2),
                    },
                    Instr::Const { dst: 1, index: 2 },
                    Instr::Wait { seconds: 1 },
                    Instr::Const { dst: 0, index: 6 },
                    Instr::CallNative {
                        import: 2,
                        args: vec![0],
                        dst: None,
                    },
                    Instr::Return { value: None },
                ],
            ),
            function(
                "fire",
                vec![],
                vec![Type::Str],
                vec![
                    Instr::Const { dst: 0, index: 5 },
                    Instr::CallNative {
                        import: 2,
                        args: vec![0],
                        dst: None,
                    },
                    Instr::Return { value: None },
                ],
            ),
        ];
        m
    }

    /// Timers and Delays stand still while the game is paused, move by a step
    /// at a time, and never fire for an object destroyed while they were
    /// pending.
    #[test]
    fn timers_and_delays_hold_through_pause_and_die_with_their_object() {
        let project = tempfile::tempdir().unwrap();
        write_class(project.path(), "Fuse", FUSE, Some(fuse_module()), None);
        let class = Some((FUSE, "Fuse"));
        let level = level(project.path(), &[("a", None, class), ("b", None, class)]);
        let store = editor_world(project.path(), &level);
        let (mut session, log) = start(project.path(), &store);
        let timers = |s: &PieSession| {
            let driver = s.tick_loop.scripts.as_ref().unwrap().lock().unwrap();
            driver.events().unwrap().bridge().timer_count()
        };
        session.tick();
        assert_eq!(timers(&session), 2);
        assert_eq!(session.control(control::PAUSE, 0), 1);
        for _ in 0..100 {
            session.tick();
        }
        assert_eq!(events(&log), [], "paused: nothing is due");
        assert_eq!(session.control(control::STEP, 1), 1);
        session.tick();
        assert_eq!(events(&log), [], "one step is 20 ms");

        // `b` is destroyed with its timers and its Delay pending.
        {
            let mut store = store.write();
            let b = store.world.entity_for("b").unwrap();
            store.world.despawn_tree(b);
        }
        session.control(control::RESUME, 0);
        for _ in 0..20 {
            session.tick();
        }
        let heard = events(&log);
        assert!(heard.contains(&ev("timer", "a")), "{heard:?}");
        assert!(heard.contains(&ev("delay", "a")), "{heard:?}");
        assert!(heard.iter().all(|(_, who)| who == "a"), "{heard:?}");
        assert_eq!(timers(&session), 1, "only `a`'s event timer is left");
        assert!(session.problems().is_empty(), "{:?}", session.problems());
        session.shutdown();
    }

    /// Script errors and link errors come back as problems
    /// naming the class, function and graph node.
    #[test]
    fn script_errors_report_class_function_and_node() {
        let project = counter_project();
        let mut faulty = Module::new("Faulty");
        faulty.constants = vec![Constant::Int(1), Constant::Int(0)];
        let mut tick = function(
            "tick",
            vec![Type::Float],
            vec![Type::Int, Type::Int],
            vec![
                Instr::Const { dst: 1, index: 0 },
                Instr::Const { dst: 2, index: 1 },
                Instr::Binary {
                    op: BinOp::Div,
                    dst: 1,
                    a: 1,
                    b: 2,
                },
                Instr::Return { value: None },
            ],
        );
        let mut debug = DebugInfo::default();
        debug.record(0, &SourceLoc::node("graph_save.json", "lit_1"));
        debug.record(1, &SourceLoc::node("graph_save.json", "lit_1"));
        debug.record(2, &SourceLoc::node("graph_save.json", "divide_7"));
        debug.record(3, &SourceLoc::node("graph_save.json", "event_tick"));
        tick.debug = Some(debug);
        faulty.functions = vec![tick];
        write_class(project.path(), "Faulty", "faulty-guid", Some(faulty), None);

        let mut broken = Module::new("Broken");
        broken.imports = vec![import("nope::missing", vec![], Type::Unit)];
        let mut begin = function(
            "begin_play",
            vec![],
            vec![],
            vec![
                Instr::CallNative {
                    import: 0,
                    args: vec![],
                    dst: None,
                },
                Instr::Return { value: None },
            ],
        );
        let mut debug = DebugInfo::default();
        debug.record(0, &SourceLoc::node("graph_save.json", "call_3"));
        begin.debug = Some(debug);
        broken.functions = vec![begin];
        write_class(project.path(), "Broken", "broken-guid", Some(broken), None);

        let level = level(
            project.path(),
            &[
                ("f", None, Some(("faulty-guid", "Faulty"))),
                ("b", None, Some(("broken-guid", "Broken"))),
            ],
        );
        let store = editor_world(project.path(), &level);
        let (mut session, _log) = start(project.path(), &store);
        session.tick();
        let problems = session.take_problems();
        let link = problems
            .iter()
            .find(|p| p.class.as_deref() == Some("Broken"))
            .expect("link error reported");
        assert_eq!(link.severity, ProblemSeverity::Error);
        assert_eq!(link.function.as_deref(), Some("begin_play"));
        assert_eq!(link.node.as_deref(), Some("call_3"));
        assert!(link.message.contains("nope::missing"), "{}", link.message);
        let runtime = problems
            .iter()
            .find(|p| p.class.as_deref() == Some("Faulty"))
            .expect("runtime error reported");
        assert_eq!(runtime.function.as_deref(), Some("tick"));
        assert_eq!(runtime.node.as_deref(), Some("divide_7"));
        assert_eq!(runtime.instance.as_deref(), Some("f::faulty-guid"));
        assert_eq!(runtime.class_id.as_deref(), Some("faulty-guid"));
        assert_eq!(
            runtime.path.as_deref(),
            Some(
                project
                    .path()
                    .join("src/classes/Faulty/graph_save.json")
                    .as_path()
            )
        );
        assert!(
            runtime.message.contains("division by zero"),
            "{}",
            runtime.message
        );
        assert_eq!(
            runtime.summary(),
            "Faulty::tick (node divide_7) [f::faulty-guid]: integer division by zero"
        );
        assert!(session.take_problems().is_empty(), "taken");
        session.tick();
        assert_eq!(
            session.problems().len(),
            1,
            "the failing tick reports again each frame"
        );
        session.shutdown();
    }

    /// Play → stop → play: the first session's scripts, subscriptions,
    /// queued events and timers are gone when it stops, and once the editor
    /// restored its world (runtime spawns removed) the second session starts
    /// exactly like the first.
    #[test]
    fn play_stop_play_leaves_nothing_behind() {
        let project = counter_project();
        let level = level(
            project.path(),
            &[
                ("spawner", None, Some((SPAWNER, "Spawner"))),
                ("c1", None, Some((COUNTER, "Counter"))),
            ],
        );
        let store = editor_world(project.path(), &level);
        let before: std::collections::BTreeSet<String> = store
            .read()
            .world
            .query::<&engine_backend::scene::StableId>()
            .map(|(_, id)| id.0.clone())
            .collect();

        let mut first_instances = Vec::new();
        for round in 0..2 {
            let (mut session, _log) = start(project.path(), &store);
            session.tick();
            let started: Vec<String> = {
                let driver = session.tick_loop.scripts.as_ref().unwrap().lock().unwrap();
                driver.runtime().instance_ids().to_vec()
            };
            if round == 0 {
                first_instances = started.clone();
            } else {
                assert_eq!(
                    started, first_instances,
                    "the second Play starts like the first"
                );
            }
            session.tick();
            session.tick();
            assert!(session.problems().is_empty(), "{:?}", session.problems());
            session
                .tick_loop
                .publish_input(pulsar_events::builtin::KeyDown { key: 1 });
            let hub = session.tick_loop.events.clone();
            {
                let driver = session.tick_loop.scripts.as_ref().unwrap().lock().unwrap();
                let events = driver.events().unwrap();
                assert!(
                    events.subscription_count() > 0,
                    "Counter listens to KeyDown"
                );
                assert_eq!(events.bridge().timer_count(), 1, "Counter's looping timer");
            }
            assert!(hub.queued_len() > 0, "input waits for the next flush");

            session.shutdown();
            {
                let driver = session.tick_loop.scripts.as_ref().unwrap().lock().unwrap();
                let events = driver.events().unwrap();
                assert_eq!(events.subscription_count(), 0, "no subscription left");
                assert_eq!(events.pending_calls(), 0, "no queued handler call left");
                assert_eq!(events.bridge().timer_count(), 0, "no timer left");
            }
            assert_eq!(hub.queued_len(), 0, "no queued event left");
            let key_down = hub.descriptor_by_name("KeyDown").unwrap().id;
            assert_eq!(
                hub.subscriber_count(key_down, pulsar_events::gamma::Channel::Global),
                0
            );
            drop(session);

            // What the editor's restore does with objects spawned during
            // Play: they carry runtime StableIds and are removed.
            let mut scene = store.write();
            let spawned: Vec<(String, Entity)> = scene
                .world
                .query::<&engine_backend::scene::StableId>()
                .map(|(e, id)| (id.0.clone(), e))
                .filter(|(id, _)| !before.contains(id))
                .collect();
            assert!(
                !spawned.is_empty() && spawned.iter().all(|(id, _)| id.starts_with("Minion_rt")),
                "{spawned:?}"
            );
            for (_, entity) in spawned {
                scene.world.despawn_tree(entity);
            }
        }
    }
}

/// A frame through the shared-scene path runs the same script phase and
/// says how long it held each lock; both locks are free afterwards.
#[test]
fn a_shared_frame_reports_its_lock_times_and_releases_the_scene() {
    let project = project();
    let registry = ClassRegistry::scan(project.path());
    let mut driver = ScriptDriver::with_parts(
        super::new_runtime(),
        project.path(),
        registry,
        Default::default(),
    );
    let _log = install_log(&mut driver);
    let scene: engine_backend::scene::SharedScene =
        std::sync::Arc::new(parking_lot::RwLock::new(engine_backend::scene::new_scene()));

    let report = driver.run_frame_shared(&scene, 0.016);
    assert!(
        report.script_errors.is_empty(),
        "{:?}",
        report.script_errors
    );
    let locks = report.locks.expect("a shared frame is timed");
    assert!(
        locks.write_hold > std::time::Duration::ZERO && locks.read_hold > std::time::Duration::ZERO,
        "{locks:?}"
    );
    assert!(scene.try_write().is_some(), "the write lock is released");
    assert!(scene.try_read().is_some(), "and the read lock");
}

/// A frame that reads the scene many times in its turn is not stopped halfway
/// by the script phase, nor by what plugins do in it.
#[test]
fn the_script_phase_waits_for_the_turn_of_a_frame() {
    use engine_backend::scene::lock::SceneLockExt as _;
    let project = project();
    let registry = ClassRegistry::scan(project.path());
    let mut driver = ScriptDriver::with_parts(
        super::new_runtime(),
        project.path(),
        registry,
        Default::default(),
    );
    let _log = install_log(&mut driver);
    let scene: engine_backend::scene::SharedScene =
        std::sync::Arc::new(parking_lot::RwLock::new(engine_backend::scene::new_scene()));

    let frame = scene.turn();
    std::thread::scope(|threads| {
        let (started, begins) = std::sync::mpsc::channel();
        let phase = threads.spawn({
            let (driver, scene) = (&mut driver, &scene);
            move || {
                started.send(()).expect("the test waits for it");
                driver.run_frame_shared(scene, 0.016)
            }
        });
        begins.recv().expect("the script phase begins");
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(!phase.is_finished(), "the script phase got in between");
        assert!(scene.try_read().is_some(), "nor is it waiting for the lock");
        drop(frame);
        let report = phase.join().expect("the script phase");
        assert!(report.script_errors.is_empty(), "{report:?}");
    });
}

// ---- engine roles (traits) ----------------------------------------------------

mod roles {
    use super::*;
    use crate::roles::RoleEntity;
    use crate::scripting::traits::HookOutcome;
    use pulsar_events::entity_channel;
    use pulsar_events::gamma::DynValue;
    use pulsar_traits::builtin::{
        GAME_MODE_ROLE, GAME_MODE_TRAIT_ID, GAME_STATE_ROLE, PLAYER_CHARACTER_ROLE,
        PLAYER_CHARACTER_TRAIT_ID, PLAYER_CONTROLLER_ROLE, PLAYER_CONTROLLER_TRAIT_ID,
    };
    use pulsar_traits::WorldRoles;

    fn marked(game: &TickLoop) -> usize {
        game.scene_store.read().world.query::<&RoleEntity>().count()
    }

    #[test]
    fn selected_role_blueprints_start_in_order_and_their_trait_events_run() {
        let project = role_project();
        let level = level(project.path(), &[]);
        let (mut game, log) = standalone(project.path(), &level);
        game.set_world_roles(all_roles());
        game.tick_once();
        assert_eq!(
            names(&log),
            ["mode:start", "state:init", "mode:joined", "state:added"],
            "mode, then state, then the local player joins"
        );
        game.tick_once();
        assert_eq!(
            names(&log)[4..],
            ["hero:spawned", "pad:possess", "hero:possessed"],
            "the character runs a frame after the roles; then possession"
        );
        // The possession hooks run once; `on_input` every frame after.
        game.tick_once();
        game.tick_once();
        assert_eq!(
            names(&log)[7..],
            ["pad:input", "pad:input"],
            "possession hooks ran once, the controller hears on_input per frame"
        );

        // Every role is an entity of its class, in spawn order.
        let spawned = role_entities(&game);
        assert_eq!(
            spawned.iter().map(|(role, _)| *role).collect::<Vec<_>>(),
            [
                GAME_MODE_ROLE,
                GAME_STATE_ROLE,
                PLAYER_CONTROLLER_ROLE,
                PLAYER_CHARACTER_ROLE
            ]
        );
        let mut driver = game.scripts.as_ref().unwrap().lock().unwrap();
        let store = game.scene_store.read();
        for (role, entity) in &spawned {
            assert!(
                driver.instance_of(*entity).is_some(),
                "{role:?} runs a script"
            );
            assert!(
                driver.entity_implements(
                    &store.world,
                    *entity,
                    pulsar_traits::roles::role(role).unwrap().trait_id
                ),
                "{role:?} implements its trait"
            );
        }
        assert!(
            !driver.entity_implements(&store.world, spawned[0].1, PLAYER_CHARACTER_TRAIT_ID),
            "the game mode is not a character"
        );
    }

    /// Nobody plays on a dedicated server: the game's rules run, and no player
    /// joins them, is spawned or gives input.
    #[test]
    fn a_dedicated_server_runs_the_rules_and_has_no_player() {
        let project = role_project();
        let level = level(project.path(), &[]);
        let (mut game, log) = standalone(project.path(), &level);
        game.set_world_roles(all_roles());
        game.serve(([127, 0, 0, 1], 0).into(), None, Some(4))
            .expect("listens");
        assert_eq!(game.net_role(), crate::net::NetRole::DedicatedServer);
        for _ in 0..4 {
            game.tick_once();
        }
        assert_eq!(names(&log), ["mode:start", "state:init"]);
        let roles: Vec<_> = role_entities(&game).iter().map(|(role, _)| *role).collect();
        assert_eq!(roles, [GAME_MODE_ROLE, GAME_STATE_ROLE]);
    }

    #[test]
    fn unset_roles_do_nothing_and_a_missing_class_is_a_failure_not_a_panic() {
        let project = role_project();
        let level = level(project.path(), &[]);
        let (mut game, log) = standalone(project.path(), &level);
        game.set_world_roles(WorldRoles::resolve(
            &selection(&[(GAME_MODE_ROLE, "Mode"), (GAME_STATE_ROLE, "Ghost")]),
            None,
        ));
        game.tick_once();
        assert_eq!(names(&log), ["mode:start", "mode:joined"]);
        assert_eq!(
            role_entities(&game)
                .iter()
                .map(|(role, _)| *role)
                .collect::<Vec<_>>(),
            [GAME_MODE_ROLE]
        );

        // No roles at all: nothing runs and nothing is spawned.
        let (mut empty, log) = standalone(project.path(), &level);
        empty.tick_once();
        assert!(names(&log).is_empty());
        assert!(role_entities(&empty).is_empty());
        assert_eq!(marked(&empty), 0);
    }

    /// A windowed game loads its startup level without blocking: the first
    /// script phases run while the level is prepared on a worker. The level's
    /// roles must start once it commits, not once with an empty set before it.
    #[test]
    fn a_non_blocking_startup_level_starts_its_roles_once_it_commits() {
        // The content root is process-global: hold the shared lock so no
        // other test installs a root between this test's request and the
        // level worker's read.
        let _content = crate::CONTENT_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let project = role_project();
        let level = level(project.path(), &[]);
        // World Settings selects the role implementers, as the editor saves it.
        let mut json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&level).unwrap()).unwrap();
        json["world_settings"] = json!({
            "game_mode_blueprint": "src/classes/Mode/graph_save.json",
            "game_state_blueprint": "src/classes/State/graph_save.json",
            "player_controller_blueprint": "src/classes/Pad/graph_save.json",
            "player_character_blueprint": "src/classes/Hero/graph_save.json",
        });
        std::fs::write(&level, json.to_string()).unwrap();

        let mut game = TickLoop::new(TickMode::default(), 0);
        let log = install_log(&mut game.enable_scripting(project.path()).lock().unwrap());
        // A windowed game installs its content before the first tick, and the
        // level flow reads the process's content; this test installs its own
        // (and puts the previous one back) instead of racing the other tests.
        let content_before = pulsar_content::current();
        pulsar_content::set_current(Some(pulsar_content::ContentRoot::project(project.path())));
        // Non-blocking (the default): the level is read on a worker.
        game.request_level("test.level");
        let started = std::time::Instant::now();
        while game.current_level().is_none() {
            if started.elapsed().as_secs() >= 30 {
                let events = game.control().take_level_events();
                pulsar_content::set_current(content_before);
                panic!("the level never loaded: {events:?}");
            }
            game.tick_once();
            if game.current_level().is_none() {
                assert!(
                    names(&log).is_empty(),
                    "no role ran before the level committed: {:?}",
                    names(&log)
                );
                assert!(role_entities(&game).is_empty());
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        // The level committed, and its roles started in that tick's script phase.
        assert_eq!(
            names(&log),
            ["mode:start", "state:init", "mode:joined", "state:added"],
            "the level's roles started once it was in the world"
        );
        game.tick_once();
        assert_eq!(
            names(&log)[4..],
            ["hero:spawned", "pad:possess", "hero:possessed"],
            "the character spawns and possession follows"
        );
        assert_eq!(role_entities(&game).len(), 4);
        assert_eq!(marked(&game), 4);
        pulsar_content::set_current(content_before);
    }

    /// The controller is an entity, so a `Self`-scoped handler hears events
    /// published on its own channel, which an unbound instance never could.
    #[test]
    fn the_controller_has_an_entity_and_its_self_scoped_handler_fires() {
        let project = role_project();
        let level = level(project.path(), &[]);
        let (mut game, log) = standalone(project.path(), &level);
        game.set_world_roles(all_roles());
        game.tick_once();
        game.tick_once();
        let input = |log: &Log| {
            events(log)
                .into_iter()
                .filter(|(name, _)| name != "pad:input")
                .count()
        };
        let before = input(&log);

        let controller = game
            .scripts
            .as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .role_entity(PLAYER_CONTROLLER_ROLE)
            .expect("the controller has an entity");
        let stable = game
            .scene_store
            .read()
            .world
            .stable_id_of(controller)
            .unwrap()
            .to_owned();
        {
            let driver = game.scripts.as_ref().unwrap().lock().unwrap();
            assert_eq!(
                driver.entity_of_instance(driver.instance_of(controller).unwrap()),
                Some(controller)
            );
        }

        // Another entity's channel does not reach it; its own does.
        let hero = role_entities(&game)[3].1;
        game.events
            .publish_named(
                entity_channel(hero.bits()),
                "Pad.on_possess",
                vec![DynValue::I64(7)],
            )
            .unwrap();
        game.events
            .publish_named(
                entity_channel(controller.bits()),
                "Pad.on_possess",
                vec![DynValue::I64(7)],
            )
            .unwrap();
        game.tick_once();
        game.tick_once();
        assert_eq!(
            input(&log),
            before + 1,
            "exactly the controller's handler ran"
        );
        let log = events(&log);
        let handled: Vec<_> = log.iter().filter(|(name, _)| name != "pad:input").collect();
        assert_eq!(*handled[before], ev("pad:possess", &stable));
    }

    /// Play-in-Editor adopts the editor's world: stopping must leave the role
    /// entities out of it, and playing again starts fresh.
    #[test]
    fn stopping_leaves_no_role_entities_in_the_shared_world() {
        let project = role_project();
        let level = level(project.path(), &[("a", None, Some((MINION, "Minion")))]);
        write_class(
            project.path(),
            "Minion",
            MINION,
            Some(minion_module()),
            None,
        );
        let (mut game, _) = pie(project.path(), &level);
        game.set_world_roles(all_roles());
        game.tick_once();
        game.tick_once();
        let spawned = role_entities(&game);
        assert_eq!(spawned.len(), 4);
        assert_eq!(marked(&game), 4, "stamped for a later session to find");
        let level_objects = game.scene_store.read().world.entity_for("a").unwrap();

        game.end_scripts();
        {
            let store = game.scene_store.read();
            assert_eq!(store.world.query::<&RoleEntity>().count(), 0);
            for (role, entity) in &spawned {
                assert!(!store.world.is_alive(*entity), "{role:?} is gone");
            }
            assert!(
                store.world.is_alive(level_objects),
                "the level is untouched"
            );
        }
        assert!(role_entities(&game).is_empty());

        // The next session over the same world spawns its own four.
        let mut again =
            TickLoop::with_scene_store(Arc::clone(&game.scene_store), TickMode::default(), 0);
        let log = install_log(&mut again.enable_scripting(project.path()).lock().unwrap());
        again.set_world_roles(all_roles());
        again.tick_once();
        again.tick_once();
        assert_eq!(marked(&again), 4);
        assert_eq!(
            names(&log).iter().filter(|n| n.contains(':')).count(),
            7,
            "hooks ran again"
        );
        again.end_scripts();
        assert_eq!(marked(&again), 0);
    }

    /// A reload session over a world still holding the previous session's
    /// role entities (it never stopped) re-binds them: no duplicates.
    #[test]
    fn a_reload_rebinds_the_role_entities_instead_of_duplicating_them() {
        let project = role_project();
        let level = level(project.path(), &[]);
        let (mut first, _) = pie(project.path(), &level);
        first.set_world_roles(all_roles());
        first.tick_once();
        first.tick_once();
        let before = role_entities(&first);
        assert_eq!(marked(&first), 4);

        let mut second =
            TickLoop::with_scene_store(Arc::clone(&first.scene_store), TickMode::default(), 0);
        second.begin_script_reload();
        let log = install_log(&mut second.enable_scripting(project.path()).lock().unwrap());
        second.set_world_roles(all_roles());
        second.tick_once();
        second.tick_once();
        assert_eq!(marked(&second), 4, "the same four, not eight");
        assert_eq!(role_entities(&second), before, "the entities were re-bound");
        // The fresh session's scripts run on them (the character was running
        // already, so possession finished a frame early and `on_input` began).
        let hooks: Vec<_> = names(&log)
            .into_iter()
            .filter(|n| n != "pad:input")
            .collect();
        assert_eq!(hooks.len(), 7, "{hooks:?}");

        // A leftover of a role the level no longer assigns is removed.
        let mut third =
            TickLoop::with_scene_store(Arc::clone(&first.scene_store), TickMode::default(), 0);
        third.enable_scripting(project.path());
        third.set_world_roles(WorldRoles::resolve(
            &selection(&[(GAME_MODE_ROLE, "Mode")]),
            None,
        ));
        third.tick_once();
        assert_eq!(marked(&third), 1);
    }

    fn custom_trait(root: &Path) {
        let dir = root.join("types/traits");
        std::fs::create_dir_all(&dir).unwrap();
        let method = |name: &str, default: bool| {
            let mut m = json!({ "name": name, "signature": { "params": [] } });
            if default {
                m["defaultBody"] = json!("{}");
            }
            m
        };
        std::fs::write(
            dir.join("pawn.trait.json"),
            json!({
                "schemaVersion": 1, "typeKind": "trait", "name": "Pawn", "displayName": "Pawn",
                "id": "test.pawn", "supertraits": [PLAYER_CHARACTER_TRAIT_ID],
                "methods": [method("on_ping", true), method("on_pong", false)],
                "meta": {},
            })
            .to_string(),
        )
        .unwrap();
        pulsar_traits::TraitIndex::rebuild(root).unwrap();
    }

    #[test]
    fn the_trait_query_is_true_for_an_implementing_class_and_false_otherwise() {
        let project = role_project();
        let mut hero = hero_hooks();
        hero.push(("on_pong", vec![], "knight:pong"));
        write_role_class(project.path(), "Knight", &["test.pawn"], &hero);
        custom_trait(project.path());

        let (mut driver, _) = driver_over(project.path());
        // By class: a name or a GUID, a trait by id.
        assert!(driver.class_implements("Hero", PLAYER_CHARACTER_TRAIT_ID));
        assert!(driver.class_implements("Hero-guid", PLAYER_CHARACTER_TRAIT_ID));
        assert!(!driver.class_implements("Hero", GAME_MODE_TRAIT_ID));
        assert!(
            !driver.class_implements("Plain", PLAYER_CHARACTER_TRAIT_ID),
            "declares nothing"
        );
        assert!(
            !driver.class_implements("Ghost", PLAYER_CHARACTER_TRAIT_ID),
            "no such class"
        );
        assert!(!driver.class_implements("Hero", "no.such.trait"));
        // Supertraits count: Knight declares only `Pawn`.
        assert!(driver.class_implements("Knight", "test.pawn"));
        assert!(driver.class_implements("Knight", PLAYER_CHARACTER_TRAIT_ID));
        assert!(!driver.class_implements("Knight", GAME_MODE_TRAIT_ID));
        assert!(!driver.class_implements("Hero", "test.pawn"));

        // By entity: through its ClassInstance.
        let mut scene = engine_backend::scene::new_scene();
        let world = &mut scene.world;
        let def = ClassRegistry::scan(project.path())
            .by_name("Hero")
            .unwrap()
            .load_definition()
            .unwrap();
        let hero_entity = pulsar_class::world::instantiate_class(
            world,
            &def,
            ClassInstance::default(),
            SpawnObject::new("Hero").with_id("hero"),
        )
        .unwrap()
        .root();
        assert!(driver.entity_implements(world, hero_entity, PLAYER_CHARACTER_TRAIT_ID));
        assert!(!driver.entity_implements(world, hero_entity, PLAYER_CONTROLLER_TRAIT_ID));
        let bare = world.spawn();
        assert!(!driver.entity_implements(world, bare, PLAYER_CHARACTER_TRAIT_ID));
    }

    /// Hooks resolve through the trait, supertraits included, and tell an
    /// optional method nobody placed a node for from a broken contract.
    #[test]
    fn hooks_dispatch_through_the_trait_and_violations_are_reported() {
        let project = role_project();
        // Knight extends PlayerCharacter and provides `on_pong` but not the
        // optional `on_ping`; Squire forgot the required `on_pong`.
        let mut knight = hero_hooks();
        knight.push(("on_pong", vec![], "knight:pong"));
        write_role_class(project.path(), "Knight", &["test.pawn"], &knight);
        write_role_class(project.path(), "Squire", &["test.pawn"], &hero_hooks());
        // Declares the trait but lacks `on_possessed`.
        let lacking: Vec<Hook<'_>> = hero_hooks()
            .into_iter()
            .filter(|(method, ..)| *method != "on_possessed")
            .collect();
        write_role_class(
            project.path(),
            "Lacking",
            &[PLAYER_CHARACTER_TRAIT_ID],
            &lacking,
        );
        custom_trait(project.path());

        let (mut driver, log) = driver_over(project.path());
        driver.set_world_roles(WorldRoles::resolve(
            &selection(&[(PLAYER_CHARACTER_ROLE, "Knight")]),
            None,
        ));
        let mut world = World::new();
        let mut report = driver.run_frame(&mut world, 0.0);
        report
            .failures
            .extend(driver.run_frame(&mut world, 0.0).failures);
        // The role method reached the Knight through the supertrait.
        assert_eq!(names(&log), ["hero:spawned", "hero:possessed"]);
        assert!(report.failures.is_empty(), "{:?}", report.failures);

        let knight = driver.role_entity(PLAYER_CHARACTER_ROLE).unwrap();
        let mut report = crate::scripting::DriverReport::default();
        let mut call = |driver: &mut ScriptDriver, method: &str, report: &mut _| {
            driver.call_trait(&mut world, knight, "test.pawn", method, &[], report)
        };
        assert_eq!(
            call(&mut driver, "on_pong", &mut report),
            HookOutcome::Called
        );
        assert_eq!(
            call(&mut driver, "on_ping", &mut report),
            HookOutcome::NotHandled,
            "optional, no node placed"
        );
        assert_eq!(
            call(&mut driver, "on_nothing", &mut report),
            HookOutcome::Violation,
            "not a method of the trait"
        );
        assert_eq!(report.failures.len(), 1, "{:?}", report.failures);
        assert!(report.failures[0].contains("on_nothing"));
        assert_eq!(names(&log).last().unwrap(), "knight:pong");

        // A class that breaks the contract is reported, once, by name.
        let (mut driver, log) = driver_over(project.path());
        driver.set_world_roles(WorldRoles::resolve(
            &selection(&[(PLAYER_CHARACTER_ROLE, "Lacking")]),
            None,
        ));
        let mut world = World::new();
        let mut failures = driver.run_frame(&mut world, 0.0).failures;
        failures.extend(driver.run_frame(&mut world, 0.0).failures);
        failures.extend(driver.run_frame(&mut world, 0.0).failures);
        assert_eq!(
            names(&log),
            ["hero:spawned"],
            "the handlers it has still run"
        );
        assert_eq!(failures.len(), 1, "{failures:?}");
        assert!(failures[0].contains("Lacking") && failures[0].contains("on_possessed"));

        // Squire declares `Pawn` and lacks the required `on_pong`.
        let (mut driver, _) = driver_over(project.path());
        driver.set_world_roles(WorldRoles::resolve(
            &selection(&[(PLAYER_CHARACTER_ROLE, "Squire")]),
            None,
        ));
        let mut world = World::new();
        let mut failures = driver.run_frame(&mut world, 0.0).failures;
        failures.extend(driver.run_frame(&mut world, 0.0).failures);
        assert_eq!(failures.len(), 1, "{failures:?}");
        assert!(failures[0].contains("Squire") && failures[0].contains("on_pong"));
    }

    /// A pawn that does not implement the character trait is not possessed.
    #[test]
    fn possession_requires_the_player_character_trait() {
        let project = role_project();
        let (mut driver, log) = driver_over(project.path());
        // Plain is selected as the character but declares no traits.
        driver.set_world_roles(WorldRoles::resolve(
            &selection(&[
                (PLAYER_CONTROLLER_ROLE, "Pad"),
                (PLAYER_CHARACTER_ROLE, "Plain"),
            ]),
            None,
        ));
        let mut world = World::new();
        let mut failures = driver.run_frame(&mut world, 0.0).failures;
        failures.extend(driver.run_frame(&mut world, 0.0).failures);
        assert!(names(&log).is_empty(), "no possession: {:?}", names(&log));
        assert!(
            failures.iter().any(|f| f.contains("possession")),
            "{failures:?}"
        );

        // A class whose Blueprint cannot be read is not judged: the level's
        // choice stands, as it does for content shipped without the source.
        let (mut driver, log) = driver_over(project.path());
        driver.set_world_roles(WorldRoles::resolve(
            &selection(&[
                (PLAYER_CONTROLLER_ROLE, "Pad"),
                (PLAYER_CHARACTER_ROLE, "Opaque"),
            ]),
            None,
        ));
        let mut world = World::new();
        driver.run_frame(&mut world, 0.0);
        driver.run_frame(&mut world, 0.0);
        assert_eq!(names(&log), ["pad:possess"]);
    }

    /// A pawn whose class has no compiled script is never possessed; the
    /// report says possession waits on it, once, instead of waiting in
    /// silence (#2392).
    #[test]
    fn possession_of_a_scriptless_class_says_why_it_waits() {
        let project = role_project();
        // A class with a Blueprint that declares the character trait but no
        // compiled module: nothing runs for it.
        write_class(project.path(), "Bare", "Bare-guid", None, None);
        std::fs::write(
            project.path().join("src/classes/Bare/graph_save.json"),
            json!({
                "format_version": 1, "main_graph": {}, "variables": [],
                "blueprint_metadata": { "implemented_trait_ids": [PLAYER_CHARACTER_TRAIT_ID] },
            })
            .to_string(),
        )
        .unwrap();
        pulsar_traits::TraitIndex::rebuild(project.path()).unwrap();

        let (mut driver, log) = driver_over(project.path());
        driver.set_world_roles(WorldRoles::resolve(
            &selection(&[(PLAYER_CHARACTER_ROLE, "Bare")]),
            None,
        ));
        let mut world = World::new();
        let mut failures = driver.run_frame(&mut world, 0.0).failures;
        failures.extend(driver.run_frame(&mut world, 0.0).failures);
        assert!(names(&log).is_empty(), "no possession: {:?}", names(&log));
        let waits: Vec<_> = failures
            .iter()
            .filter(|f| f.contains("no running script"))
            .collect();
        assert_eq!(waits.len(), 1, "the wait is reported once: {failures:?}");
        assert!(
            waits[0].contains("Bare"),
            "the message names the class: {}",
            waits[0]
        );
    }
}
