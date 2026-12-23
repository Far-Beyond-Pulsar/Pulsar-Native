//! Functions that run when a variable changed, whoever changed it.

use pulsar_scenedb::World;
use pulsar_script_runtime::ScriptRuntime;
use pulsar_script_vm::{BinOp, Constant, Module, ModuleBuilder, NativeRegistry, Type, Value};

/// `heard` counts the changes of `open`; `toggle` turns it over twice, or
/// once.
fn door() -> Module {
    let natives = NativeRegistry::new();
    let mut module = ModuleBuilder::new("Door", &natives);
    let open = module
        .add_variable("open", Type::Bool, None, None)
        .expect("new");
    let heard = module
        .add_variable("heard", Type::Int, None, None)
        .expect("new");
    let set = |module: &mut ModuleBuilder<'_>, name: &str, values: &[bool]| {
        let function = module
            .declare_function(name, vec![], Type::Unit, true)
            .expect("new");
        let mut f = module.begin_function(function);
        for value in values {
            let (value, _) = module
                .load_constant(&mut f, Constant::Bool(*value))
                .expect("a register");
            module.store_var(&mut f, open, value).expect("a bool");
        }
        f.ret(None);
        module.finish_function(function, f).expect("whole");
    };
    set(&mut module, "open_it", &[true]);
    set(&mut module, "open_and_close", &[true, false]);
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
}

#[test]
fn a_change_is_heard_once_whoever_made_it() {
    let mut world = World::new();
    let mut runtime = ScriptRuntime::with_natives(NativeRegistry::new(), std::env::temp_dir());
    runtime.load_class(door()).expect("it links");
    runtime.spawn("a", "Door", None, &[]).expect("new");
    let heard = |runtime: &ScriptRuntime, id: &str| {
        let heard = runtime.variable(id, "heard").and_then(Value::as_int);
        heard.expect("a number")
    };
    // Before it begins it hears nothing; what was set before it did counts.
    runtime
        .set_variable("a", "open", Value::Bool(true))
        .expect("a bool");
    assert!(runtime.run_change_handlers(&mut world).is_empty());
    assert_eq!(heard(&runtime, "a"), 0);
    runtime.dispatch_pending_begin_play(&mut world);
    for _ in 0..2 {
        assert!(runtime.run_change_handlers(&mut world).is_empty());
        assert_eq!(heard(&runtime, "a"), 1);
    }
    // There and back within a tick is no change; a script's own write is one.
    let send = |runtime: &mut ScriptRuntime, world: &mut World, name: &str| {
        runtime.send_event("a", name, &[], world).expect("it runs");
        runtime.run_change_handlers(world);
    };
    runtime
        .set_variable("a", "open", Value::Bool(false))
        .expect("a bool");
    runtime.run_change_handlers(&mut world);
    send(&mut runtime, &mut world, "open_and_close");
    assert_eq!(heard(&runtime, "a"), 2);
    send(&mut runtime, &mut world, "open_it");
    assert_eq!(heard(&runtime, "a"), 3);
    // One that is placed open has not changed.
    let open = [("open".to_owned(), Value::Bool(true))];
    runtime.spawn("b", "Door", None, &open).expect("new");
    runtime.dispatch_pending_begin_play(&mut world);
    // New code starts from what is, so a reload is no change either.
    runtime.reload_class(door()).expect("it links");
    runtime.run_change_handlers(&mut world);
    assert_eq!((heard(&runtime, "a"), heard(&runtime, "b")), (3, 0));
}
