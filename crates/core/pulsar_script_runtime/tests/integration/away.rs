//! Putting instances away and bringing them back.

use pulsar_scenedb::{ComponentRef, Entity, World};
use pulsar_script_math as _;
use pulsar_script_runtime::{EntityName, ScriptRuntime, StaysLoaded};
use pulsar_script_vm::{
    script_component, BinOp, Constant, Instr, Module, ModuleBuilder, NativeRegistry, Object, Type,
    Value,
};

struct Part;

script_component!(Part, "AwayPart");

fn runtime() -> ScriptRuntime {
    ScriptRuntime::new(
        std::env::temp_dir().join(format!("pulsar_script_away_{}", std::process::id())),
    )
}

/// What an entity is called; the tests name none unless they say so.
fn unnamed(_: Entity) -> EntityName {
    EntityName::Nothing
}

fn variable(module: &mut ModuleBuilder<'_>, name: &str, ty: Type) -> u32 {
    module.add_variable(name, ty, None, None).expect("new")
}

/// `begin_play` counts `begins`, `end_play` counts `ends`, `on_return` keeps
/// the seconds in `away`. `wait` waits a second, `frames` two frames and
/// `later` sets a timer. `count`, a hidden `__bp_done` and an unsaved
/// `scratch` are for the test to set.
fn counter(natives: &NativeRegistry) -> Module {
    let mut module = ModuleBuilder::new("Counter", natives);
    let count = variable(&mut module, "count", Type::Int);
    let begins = variable(&mut module, "begins", Type::Int);
    let ends = variable(&mut module, "ends", Type::Int);
    let away = variable(&mut module, "away", Type::Float);
    variable(&mut module, "__bp_done", Type::Bool);
    let scratch = variable(&mut module, "scratch", Type::Int);
    module.leave_out_of_saves(scratch);
    for (name, variable) in [("begin_play", begins), ("end_play", ends)] {
        let function = module
            .declare_function(name, vec![], Type::Unit, true)
            .expect("new");
        let mut f = module.begin_function(function);
        let before = module.load_var(&mut f, variable).expect("a register");
        let (one, _) = module
            .load_constant(&mut f, Constant::Int(1))
            .expect("a register");
        let sum = f.binary(BinOp::Add, before, one).expect("ok").expect("int");
        module.store_var(&mut f, variable, sum).expect("an int");
        f.ret(None);
        module.finish_function(function, f).expect("whole");
    }
    let function = module
        .declare_function("on_return", vec![Type::Float], Type::Unit, true)
        .expect("new");
    let mut f = module.begin_function(function);
    let seconds = f.param_reg(0);
    module.store_var(&mut f, away, seconds).expect("a float");
    f.ret(None);
    module.finish_function(function, f).expect("whole");

    let function = module
        .declare_function("wait", vec![], Type::Unit, true)
        .expect("new");
    let mut f = module.begin_function(function);
    let (second, _) = module
        .load_constant(&mut f, Constant::Float(1.0))
        .expect("a register");
    f.wait(second);
    f.ret(None);
    module.finish_function(function, f).expect("whole");

    let function = module
        .declare_function("frames", vec![], Type::Unit, true)
        .expect("new");
    let mut f = module.begin_function(function);
    let (two, _) = module
        .load_constant(&mut f, Constant::Int(2))
        .expect("a register");
    module
        .call_native(&mut f, "wait::frames", &[two])
        .expect("linked");
    f.ret(None);
    module.finish_function(function, f).expect("whole");

    let function = module
        .declare_function("later", vec![], Type::Unit, true)
        .expect("new");
    let mut f = module.begin_function(function);
    let (name, _) = module
        .load_constant(&mut f, Constant::Str("tock".into()))
        .expect("a register");
    let (second, _) = module
        .load_constant(&mut f, Constant::Float(1.0))
        .expect("a register");
    module
        .call_native(&mut f, "schedule::call", &[name, second])
        .expect("linked");
    f.ret(None);
    module.finish_function(function, f).expect("whole");

    let function = module
        .declare_function("tock", vec![], Type::Unit, true)
        .expect("new");
    let mut f = module.begin_function(function);
    let before = module.load_var(&mut f, count).expect("a register");
    module.store_var(&mut f, count, before).expect("an int");
    f.ret(None);
    module.finish_function(function, f).expect("whole");
    module.finish().expect("a module")
}

/// A class that only holds variables of the types `variables`.
fn holder(natives: &NativeRegistry, variables: &[(&str, Type)]) -> Module {
    let mut module = ModuleBuilder::new("Holder", natives);
    for (name, ty) in variables {
        variable(&mut module, name, ty.clone());
    }
    module.finish().expect("a module")
}

fn begun(module: impl FnOnce(&NativeRegistry) -> Module) -> (ScriptRuntime, World) {
    let mut runtime = runtime();
    let mut world = World::new();
    let module = module(runtime.natives());
    let class = module.name.clone();
    runtime.load_class(module).expect("it links");
    runtime.spawn("a", &class, None, &[]).expect("new");
    assert!(runtime.dispatch_pending_begin_play(&mut world).is_empty());
    (runtime, world)
}

fn get<'a>(runtime: &'a ScriptRuntime, name: &str) -> &'a Value {
    runtime.variable("a", name).expect("it has it")
}

#[test]
fn an_instance_goes_on_without_beginning_or_ending_again() {
    let (mut runtime, mut world) = begun(counter);
    runtime
        .set_variable("a", "count", Value::Int(7))
        .expect("an int");
    for (name, value) in [("__bp_done", Value::Bool(true)), ("scratch", Value::Int(3))] {
        runtime.set_variable("a", name, value).expect("fits");
    }
    let away = runtime.put_away("a", &unnamed).expect("nothing pending");
    assert!(runtime.instance_ids().is_empty());
    let names: Vec<_> = away.saved().variables.iter().map(|v| &v.name).collect();
    assert!(!names
        .iter()
        .any(|name| *name == "scratch" || *name == "__bp_done"));

    runtime.spawn("a", "Counter", None, &[]).expect("new");
    runtime.come_back("a", &away, &|_| None).expect("it fits");
    assert!(runtime.has_begun("a"));
    assert!(runtime.dispatch_pending_begin_play(&mut world).is_empty());
    runtime.on_return("a", 12.5, &mut world).expect("it runs");
    assert_eq!(get(&runtime, "count"), &Value::Int(7));
    assert_eq!(get(&runtime, "begins"), &Value::Int(1));
    assert_eq!(get(&runtime, "ends"), &Value::Int(0));
    assert_eq!(get(&runtime, "away"), &Value::Float(12.5));
    assert_eq!(get(&runtime, "__bp_done"), &Value::Bool(true));
    assert_eq!(get(&runtime, "scratch"), &Value::Int(3));
}

#[test]
fn pending_work_keeps_an_instance_until_it_is_done() {
    for (call, why) in [
        ("wait", StaysLoaded::Waiting),
        ("frames", StaysLoaded::Waiting),
        ("later", StaysLoaded::Timer),
    ] {
        let (mut runtime, mut world) = begun(counter);
        assert!(runtime.is_idle("a"));
        runtime
            .send_event("a", call, &[], &mut world)
            .expect("it runs");
        assert!(!runtime.is_idle("a"), "{call}");
        assert_eq!(runtime.may_be_put_away("a", &unnamed), Err(why), "{call}");
        assert!(runtime.put_away("a", &unnamed).is_err());
        assert!(runtime.class_of("a").is_some(), "it stays");
        for _ in 0..3 {
            assert!(runtime.tick_all(&mut world, 0.6).is_empty());
        }
        assert!(runtime.is_idle("a"), "{call} is done");
        assert!(runtime.may_be_put_away("a", &unnamed).is_ok(), "{call}");
    }
}

#[test]
fn a_call_stopped_in_the_debugger_keeps_an_instance() {
    let (mut runtime, mut world) = begun(counter);
    runtime.set_breakpoint("a", "tock", 1).expect("there");
    runtime
        .send_event("a", "tock", &[], &mut world)
        .expect("it stops");
    assert!(!runtime.is_idle("a"));
    assert_eq!(
        runtime.may_be_put_away("a", &unnamed),
        Err(StaysLoaded::Paused)
    );
    runtime
        .resume_paused("a", 0, pulsar_script_vm::DebugCommand::Continue, &mut world)
        .expect("it goes on");
    assert!(runtime.is_idle("a"));
}

#[test]
fn only_an_instance_that_has_begun_goes() {
    let mut runtime = runtime();
    let module = counter(runtime.natives());
    runtime.load_class(module).expect("it links");
    runtime.spawn("a", "Counter", None, &[]).expect("new");
    for id in ["a", "nobody"] {
        assert_eq!(
            runtime.may_be_put_away(id, &unnamed),
            Err(StaysLoaded::NotRunning)
        );
    }
    assert!(!runtime.is_idle("nobody"));
}

#[test]
fn a_construction_script_keeps_an_instance() {
    let (runtime, _world) = begun(|natives| {
        let mut module = ModuleBuilder::new("Built", natives);
        let function = module
            .declare_function("construct", vec![], Type::Unit, true)
            .expect("new");
        let mut f = module.begin_function(function);
        f.emit(Instr::Return { value: None });
        module.finish_function(function, f).expect("whole");
        module.finish().expect("a module")
    });
    assert_eq!(
        runtime.may_be_put_away("a", &unnamed),
        Err(StaysLoaded::ConstructionScript)
    );
}

#[test]
fn a_variable_that_would_not_come_back_keeps_an_instance() {
    let mut world = World::new();
    let [named, nameless] = [(); 2].map(|_| world.spawn());
    let name = |entity: Entity| match entity {
        entity if entity == named => EntityName::Named("door".into()),
        entity if entity == nameless => EntityName::NotSaved,
        _ => EntityName::Nothing,
    };
    let (mut runtime, _) = begun(|natives| {
        let variables = [
            ("target", Type::Entity),
            ("targets", Type::list(Type::Entity)),
            ("points", Type::list(Type::object("Vec3"))),
            ("__bp_target", Type::Entity),
        ];
        holder(natives, &variables)
    });
    let kept = |runtime: &ScriptRuntime| runtime.may_be_put_away("a", &name);
    assert_eq!(kept(&runtime), Ok(()), "empty ones hold nothing");

    let point = Value::Object(Object::new("Vec3", glam::Vec3::ONE));
    for (variable, holding, empty) in [
        (
            "target",
            Value::Entity(nameless),
            Value::Entity(Entity::DANGLING),
        ),
        (
            "targets",
            Value::list(vec![Value::Entity(nameless)]),
            Value::list(Vec::new()),
        ),
        ("points", Value::list(vec![point]), Value::list(Vec::new())),
        (
            "__bp_target",
            Value::Entity(named),
            Value::Entity(Entity::DANGLING),
        ),
    ] {
        runtime.set_variable("a", variable, holding).expect("fits");
        assert!(
            matches!(&kept(&runtime), Err(StaysLoaded::Variable { name, .. }) if name == variable),
            "{variable}: {:?}",
            kept(&runtime)
        );
        runtime.set_variable("a", variable, empty).expect("fits");
        assert_eq!(kept(&runtime), Ok(()), "{variable}");
    }
    runtime
        .set_variable("a", "target", Value::Entity(named))
        .expect("fits");
    assert_eq!(kept(&runtime), Ok(()), "it is found again by name");
}

/// A component reference, but for the ones the host binds anew.
#[test]
fn a_component_reference_of_its_own_keeps_an_instance() {
    let ty = Type::Component("AwayPart".into());
    let (mut runtime, mut world) = begun(|natives| {
        let variables = [
            ("part", ty.clone()),
            ("__slot:1", ty.clone()),
            ("__component:x", ty.clone()),
        ];
        holder(natives, &variables)
    });
    let part = Value::Component(ComponentRef::of::<Part>(world.spawn()));
    for name in ["__slot:1", "__component:x"] {
        runtime.set_variable("a", name, part.clone()).expect("fits");
    }
    let named = |entity| match entity {
        Entity::DANGLING => EntityName::Nothing,
        _ => EntityName::Named("door".into()),
    };
    assert_eq!(runtime.may_be_put_away("a", &named), Ok(()));
    runtime.set_variable("a", "part", part).expect("fits");
    assert!(matches!(
        runtime.may_be_put_away("a", &named),
        Err(StaysLoaded::Variable { name, .. }) if name == "part"
    ));
}

/// A variable change that no handler has heard yet is work to do, and one an
/// instance comes back with is not.
#[test]
fn a_change_handler_neither_is_left_behind_nor_runs_again() {
    let door = |natives: &NativeRegistry| {
        let mut module = ModuleBuilder::new("Door", natives);
        let open = variable(&mut module, "open", Type::Bool);
        let heard = variable(&mut module, "heard", Type::Int);
        let changed = module
            .declare_function("changed", vec![], Type::Unit, false)
            .expect("new");
        let mut f = module.begin_function(changed);
        let before = module.load_var(&mut f, heard).expect("a register");
        let (one, _) = module
            .load_constant(&mut f, Constant::Int(1))
            .expect("a register");
        let sum = f.binary(BinOp::Add, before, one).expect("ok").expect("int");
        module.store_var(&mut f, heard, sum).expect("an int");
        f.ret(None);
        module.finish_function(changed, f).expect("whole");
        module.watch_variable(open, changed);
        module.finish().expect("a module")
    };
    let (mut runtime, mut world) = begun(door);
    runtime
        .set_variable("a", "open", Value::Bool(true))
        .expect("a bool");
    assert!(!runtime.is_idle("a"));
    assert_eq!(
        runtime.may_be_put_away("a", &unnamed),
        Err(StaysLoaded::HandlerDue)
    );
    assert!(runtime.run_change_handlers(&mut world).is_empty());

    let away = runtime.put_away("a", &unnamed).expect("heard");
    runtime.spawn("a", "Door", None, &[]).expect("new");
    runtime.come_back("a", &away, &|_| None).expect("it fits");
    assert!(runtime.run_change_handlers(&mut world).is_empty());
    assert_eq!(get(&runtime, "heard"), &Value::Int(1));
}
