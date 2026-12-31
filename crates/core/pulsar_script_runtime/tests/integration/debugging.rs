//! Breakpoints by class and graph node: what they stop, and stepping.

use pulsar_scenedb::World;
use pulsar_script_runtime::{ClassBreakpoints, ScriptRuntime};
use pulsar_script_vm::{
    Constant, DebugCommand, Module, ModuleBuilder, NativeRegistry, SourceLoc, Type,
};

/// `run` stores `open` in the node `first`, then again in the node `second`.
fn door() -> Module {
    let natives = NativeRegistry::new();
    let mut module = ModuleBuilder::new("Door", &natives);
    let open = module
        .add_variable("open", Type::Bool, None, None)
        .expect("new");
    let run = module
        .declare_function("run", vec![], Type::Unit, true)
        .expect("new");
    let mut f = module.begin_function(run);
    for (node, value) in [("first", true), ("second", false)] {
        f.set_loc(SourceLoc::node("graph_save.json", node));
        let (value, _) = module
            .load_constant(&mut f, Constant::Bool(value))
            .expect("a register");
        module.store_var(&mut f, open, value).expect("a bool");
    }
    f.ret(None);
    module.finish_function(run, f).expect("whole");
    module.finish().expect("a module")
}

fn runtime() -> ScriptRuntime {
    let mut runtime = ScriptRuntime::new(
        std::env::temp_dir().join(format!("pulsar_script_debugging_{}", std::process::id())),
    );
    runtime.load_class(door()).expect("links");
    runtime
}

fn breakpoint(node: &str, object: Option<&str>) -> Vec<ClassBreakpoints> {
    vec![ClassBreakpoints {
        class: "Door.class".into(),
        nodes: vec![node.into()],
        object: object.map(str::to_owned),
        watch: false,
    }]
}

fn stopped_at(runtime: &ScriptRuntime, object: &str) -> Option<String> {
    let snapshot = runtime.debug_snapshot(object, 0)?;
    let location = snapshot.call_stack.last()?.location.as_ref()?;
    Some(location.node.clone())
}

#[test]
fn a_node_breakpoint_stops_the_chosen_object_and_steps_on() {
    let mut runtime = runtime();
    let mut world = World::new();
    // Set before the objects spawn: they get it.
    runtime.set_class_breakpoints(breakpoint("first", Some("b")));
    for object in ["a", "b"] {
        runtime.spawn(object, "Door", None, &[]).expect("spawns");
        runtime
            .send_event(object, "run", &[], &mut world)
            .expect("runs");
    }
    assert_eq!(stopped_at(&runtime, "a"), None);
    assert_eq!(stopped_at(&runtime, "b").as_deref(), Some("first"));

    runtime
        .resume_paused("b", 0, DebugCommand::StepOver, &mut world)
        .expect("steps");
    assert_eq!(stopped_at(&runtime, "b").as_deref(), Some("second"));
    runtime
        .resume_paused("b", 0, DebugCommand::Continue, &mut world)
        .expect("finishes");
    assert_eq!(stopped_at(&runtime, "b"), None);
}

#[test]
fn detaching_drops_the_breakpoints_and_names_the_stopped_calls() {
    let mut runtime = runtime();
    let mut world = World::new();
    runtime.spawn("a", "Door", None, &[]).expect("spawns");
    runtime.set_class_breakpoints(breakpoint("second", None));
    runtime
        .send_event("a", "run", &[], &mut world)
        .expect("runs");
    assert_eq!(runtime.clear_debugging(), ["a"]);
    runtime
        .resume_paused("a", 0, DebugCommand::Continue, &mut world)
        .expect("finishes");
    runtime
        .send_event("a", "run", &[], &mut world)
        .expect("runs");
    assert_eq!(stopped_at(&runtime, "a"), None);
}

#[test]
fn a_watched_class_tells_which_nodes_ran_without_stopping() {
    let mut runtime = runtime();
    let mut world = World::new();
    runtime.spawn("a", "Door", None, &[]).expect("spawns");
    let watch = |on| {
        vec![ClassBreakpoints {
            class: "Door".into(),
            watch: on,
            ..Default::default()
        }]
    };
    let mut run = |runtime: &mut ScriptRuntime| {
        runtime
            .send_event("a", "run", &[], &mut world)
            .expect("runs");
    };
    run(&mut runtime);
    assert!(runtime.take_ran_nodes().is_empty(), "not watched");

    runtime.set_class_breakpoints(watch(true));
    run(&mut runtime);
    let ran = runtime.take_ran_nodes();
    assert_eq!(
        ran.get("Door")
            .map(|nodes| nodes.iter().collect::<Vec<_>>()),
        Some(vec![&"first".to_owned(), &"second".to_owned()])
    );
    assert_eq!(stopped_at(&runtime, "a"), None);
    assert!(runtime.take_ran_nodes().is_empty(), "taken once");

    runtime.set_class_breakpoints(watch(false));
    run(&mut runtime);
    assert!(runtime.take_ran_nodes().is_empty(), "watched no more");
}
