//! Putting instances away and bringing them back.

use pulsar_scenedb::{ComponentRef, Entity, World};
use pulsar_script_math as _;
use pulsar_script_runtime::{EntityName, ScriptRuntime, StaysLoaded};
use pulsar_script_vm::{
    script_component, script_plain_value, script_value_type, BinOp, Constant, Instr, MapKey,
    Module, ModuleBuilder, NativeRegistry, Object, Type, Value,
};

struct Part;

script_component!(Part, "AwayPart");

/// Says nothing about what it holds, though it can be saved.
#[derive(Clone, Default)]
struct Unsaid;

script_value_type!(
    Unsaid,
    "AwayUnsaid",
    decode = |_| Ok(Unsaid),
    encode = |_| "0".into()
);

/// Plain data without a saved form.
#[derive(Clone, Default)]
struct Unwritten;

script_value_type!(Unwritten, "AwayUnwritten");
script_plain_value!(Unwritten, "AwayUnwritten");

fn object<T: Clone + Send + Sync + 'static>(name: &'static str, value: T) -> Value {
    Value::Object(Object::new(name, value))
}

fn vec3(x: f32) -> Value {
    object("Vec3", glam::Vec3::new(x, 2.0, 3.0))
}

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
            ("points", Type::list(Type::object("AwayUnsaid"))),
            ("__bp_target", Type::Entity),
        ];
        holder(natives, &variables)
    });
    let kept = |runtime: &ScriptRuntime| runtime.may_be_put_away("a", &name);
    assert_eq!(kept(&runtime), Ok(()), "empty ones hold nothing");

    let point = object("AwayUnsaid", Unsaid);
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

/// `begin_play` puts a vector in `at`, and in `path`, a list, and `spare`,
/// which saved games leave out.
fn marker(natives: &NativeRegistry) -> Module {
    let mut module = ModuleBuilder::new("Marker", natives);
    let at = variable(&mut module, "at", Type::object("Vec3"));
    let path = variable(&mut module, "path", Type::list(Type::object("Vec3")));
    let spare = variable(&mut module, "spare", Type::object("Vec3"));
    module.leave_out_of_saves(spare);
    let function = module
        .declare_function("begin_play", vec![], Type::Unit, true)
        .expect("new");
    let mut f = module.begin_function(function);
    let constant = Constant::Value {
        ty: "Vec3".into(),
        json: "[1.0, 2.0, 3.0]".into(),
    };
    let (vector, _) = module.load_constant(&mut f, constant).expect("a register");
    module.store_var(&mut f, at, vector).expect("a vector");
    module.store_var(&mut f, spare, vector).expect("a vector");
    let point = Constant::Value {
        ty: "Vec3".into(),
        json: "[4.0, 5.0, 6.0]".into(),
    };
    let points = Constant::List {
        element: Type::object("Vec3"),
        items: vec![point],
    };
    let (list, _) = module.load_constant(&mut f, points).expect("a register");
    module.store_var(&mut f, path, list).expect("a list");
    f.ret(None);
    module.finish_function(function, f).expect("whole");
    module.finish().expect("a module")
}

#[test]
fn a_script_with_vectors_goes_and_comes_back_with_them() {
    let (mut runtime, _world) = begun(marker);
    let before = ["at", "path", "spare"].map(|name| get(&runtime, name).clone());
    let away = runtime.put_away("a", &unnamed).expect("plain data");
    assert_eq!(away.saved().variables.len(), 2, "at and path are written");

    runtime.spawn("a", "Marker", None, &[]).expect("new");
    let report = runtime.come_back("a", &away, &|_| None).expect("it fits");
    assert!(report.unreadable.is_empty(), "{:?}", report.unreadable);
    let text = |value: &Value| format!("{value:?}");
    let after = ["at", "path", "spare"].map(|name| get(&runtime, name).clone());
    assert_eq!(after.each_ref().map(text), before.each_ref().map(text));
    let Value::Object(at) = get(&runtime, "at") else {
        panic!("a vector")
    };
    assert_eq!(at.downcast_ref(), Some(&glam::Vec3::new(1.0, 2.0, 3.0)));
}

/// What a native value may hold, wherever in a variable it is.
#[test]
fn only_plain_values_that_can_be_written_down_leave() {
    let holding = |ty: &Type, value: Value| {
        let shapes = [
            (ty.clone(), value.clone()),
            (Type::list(ty.clone()), Value::list(vec![value.clone()])),
            (
                Type::Tuple(vec![Type::Int, ty.clone()]),
                Value::tuple(vec![Value::Int(1), value.clone()]),
            ),
            (
                Type::map(Type::Int, ty.clone()),
                Value::Map(std::sync::Arc::new([(MapKey::Int(1), value)].into())),
            ),
        ];
        shapes.map(|(ty, value)| {
            let (mut runtime, _) = begun(|natives| holder(natives, &[("held", ty)]));
            runtime.set_variable("a", "held", value).expect("fits");
            runtime.may_be_put_away("a", &unnamed)
        })
    };
    let refused = |held| {
        Err(StaysLoaded::Variable {
            name: "held".into(),
            held,
        })
    };
    let all = |expected: Result<(), StaysLoaded>| [(); 4].map(|()| expected.clone());

    let vector = Type::object("Vec3");
    assert_eq!(holding(&vector, vec3(1.0)), all(Ok(())));
    let unsaid = Type::object("AwayUnsaid");
    assert_eq!(
        holding(&unsaid, object("AwayUnsaid", Unsaid)),
        all(refused("a native value"))
    );
    let cannot = all(refused("a native value that cannot be saved"));
    let unwritten = Type::object("AwayUnwritten");
    assert_eq!(
        holding(&unwritten, object("AwayUnwritten", Unwritten)),
        cannot
    );
    assert_eq!(holding(&vector, vec3(f32::NAN)), cannot);
}

/// What saved games leave out is kept as it is, so it needs no saved form.
#[test]
fn a_plain_value_kept_in_memory_needs_no_saved_form() {
    let (mut runtime, _) = begun(|natives| {
        let mut module = ModuleBuilder::new("Scratch", natives);
        for (name, ty) in [("a", "AwayUnwritten"), ("b", "Vec3")] {
            let scratch = variable(&mut module, name, Type::object(ty));
            module.leave_out_of_saves(scratch);
        }
        module.finish().expect("a module")
    });
    runtime
        .set_variable("a", "a", object("AwayUnwritten", Unwritten))
        .expect("fits");
    runtime
        .set_variable("a", "b", vec3(f32::NAN))
        .expect("fits");
    let away = runtime.put_away("a", &unnamed).expect("kept as they are");
    runtime.spawn("a", "Scratch", None, &[]).expect("new");
    runtime.come_back("a", &away, &|_| None).expect("it fits");
    let Value::Object(vector) = get(&runtime, "b") else {
        panic!("a vector")
    };
    assert!(vector
        .downcast_ref::<glam::Vec3>()
        .is_some_and(|v| v.x.is_nan()));
    assert!(matches!(get(&runtime, "a"), Value::Object(o) if o.type_name() == "AwayUnwritten"));
}
