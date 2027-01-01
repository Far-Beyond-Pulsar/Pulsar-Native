//! `Transform` through the script VM: component methods, the motion gate,
//! and typed failures.

use std::sync::Arc;

use glam::Vec3;
use pulsar_scene_model::motion::{ensure_can_move, MotionGate};
use pulsar_scene_model::{Transform, TransformValue};
use pulsar_scenedb::{ComponentChangeKind, Entity, World};
use pulsar_script_math::literal;
use pulsar_script_vm::{
    Budget, Constant, Function, Host, Import, Instr, Module, NativeRegistry, Param, Program,
    ScriptError, ScriptErrorKind, Signature, Type, Value, Vm,
};

use pulsar_world_registry as _;

/// Stand-in for the renderer's `Movability` component: an entity with this
/// is pinned in place.
#[derive(Debug)]
struct Pinned;

inventory::submit! {
    MotionGate {
        name: "Pinned",
        check: |world, entity| {
            if world.get::<Pinned>(entity).is_some() { Err("the object is pinned".into()) } else { Ok(()) }
        },
    }
}

fn transform() -> Type {
    Type::component("Transform")
}

fn vec3() -> Type {
    Type::object("Vec3")
}

fn vec3_const(x: f32, y: f32, z: f32) -> Constant {
    Constant::Value {
        ty: "Vec3".into(),
        json: literal::vec3(Vec3::new(x, y, z)),
    }
}

/// `fn(entity) { Transform::of(entity).<method>(<vec3 literal>) }`
fn call_with_vec3(method: &str, literal: Constant) -> Program {
    let mut module = Module::new("script");
    module.imports = vec![
        Import {
            name: "Transform::of".into(),
            sig: Signature::new(vec![Param::new(Type::Entity)], transform()),
        },
        Import {
            name: format!("Transform::{method}"),
            sig: Signature::new(
                vec![Param::new(transform()), Param::new(vec3())],
                Type::Unit,
            ),
        },
    ];
    module.constants = vec![literal];
    module.functions = vec![Function {
        name: "run".into(),
        exported: true,
        params: vec![Type::Entity],
        ret: Type::Unit,
        registers: vec![Type::Entity, transform(), vec3()],
        code: vec![
            Instr::CallNative {
                import: 0,
                args: vec![0],
                dst: Some(1),
            },
            Instr::Const { dst: 2, index: 0 },
            Instr::CallNative {
                import: 1,
                args: vec![1, 2],
                dst: None,
            },
            Instr::Return { value: None },
        ],
        debug: None,
    }];
    Program::link(Arc::new(module), &NativeRegistry::with_engine_natives()).expect("link")
}

fn run(program: &Program, world: &mut World, target: Entity) -> Result<Value, ScriptError> {
    let me = world.spawn();
    let mut instance = program.instantiate();
    let func = program.entry("run").unwrap();
    let mut host = Host::new(world, me);
    Vm::new().call(
        program,
        &mut instance,
        func,
        &[Value::Entity(target)],
        &mut host,
        &mut Budget::new(1000),
    )
}

fn object(world: &mut World) -> Entity {
    let e = world.spawn();
    world.insert(
        e,
        Transform::new(TransformValue {
            position: [1.0, 2.0, 3.0],
            ..Default::default()
        }),
    );
    e
}

#[test]
fn scripts_move_an_object_through_transform_methods() {
    let mut world = World::new();
    let e = object(&mut world);
    run(
        &call_with_vec3("set_position", vec3_const(5.0, 6.0, 7.0)),
        &mut world,
        e,
    )
    .unwrap();
    assert_eq!(
        world.get::<Transform>(e).unwrap().load().position,
        [5.0, 6.0, 7.0]
    );

    run(
        &call_with_vec3("translate", vec3_const(1.0, 1.0, 1.0)),
        &mut world,
        e,
    )
    .unwrap();
    assert_eq!(
        world.get::<Transform>(e).unwrap().load().position,
        [6.0, 7.0, 8.0]
    );

    run(
        &call_with_vec3("set_rotation_degrees", vec3_const(0.0, 90.0, 0.0)),
        &mut world,
        e,
    )
    .unwrap();
    assert_eq!(
        world.get::<Transform>(e).unwrap().load().rotation,
        [0.0, 90.0, 0.0]
    );

    run(
        &call_with_vec3("set_scale", vec3_const(2.0, 2.0, 2.0)),
        &mut world,
        e,
    )
    .unwrap();
    assert_eq!(
        world.get::<Transform>(e).unwrap().load().scale,
        [2.0, 2.0, 2.0]
    );
}

#[test]
fn writes_are_journaled_like_any_other_mutation() {
    let mut world = World::new();
    let e = object(&mut world);
    let program = call_with_vec3("set_position", vec3_const(9.0, 9.0, 9.0));
    let mut cursor = world.open_change_cursor::<Transform>();
    run(&program, &mut world, e).unwrap();
    let mut changes = Vec::new();
    let _ = world.read_changes(&mut cursor, &mut changes);
    assert_eq!(changes.len(), 1, "{changes:?}");
    assert_eq!(changes[0].kind, ComponentChangeKind::Mutated);
}

#[test]
fn a_gated_object_cannot_be_moved_and_is_left_untouched() {
    let mut world = World::new();
    let e = object(&mut world);
    world.insert(e, Pinned);
    assert!(ensure_can_move(&world, e).is_err());

    let program = call_with_vec3("set_position", vec3_const(5.0, 5.0, 5.0));
    let err = run(&program, &mut world, e).unwrap_err();
    assert!(
        matches!(&err.kind, ScriptErrorKind::Native { name, message }
        if name == "Transform::set_position" && message.contains("pinned")),
        "{err}"
    );
    assert_eq!(
        world.get::<Transform>(e).unwrap().load().position,
        [1.0, 2.0, 3.0]
    );

    // Every setter is gated, not just set_position.
    for method in ["translate", "set_rotation_degrees", "set_scale"] {
        let err = run(
            &call_with_vec3(method, vec3_const(1.0, 1.0, 1.0)),
            &mut world,
            e,
        )
        .unwrap_err();
        assert!(
            matches!(err.kind, ScriptErrorKind::Native { .. }),
            "{method}: {err}"
        );
    }
    assert_eq!(
        world.get::<Transform>(e).unwrap().load(),
        TransformValue {
            position: [1.0, 2.0, 3.0],
            ..Default::default()
        }
    );

    // Removing the pin lets it move again.
    world.remove::<Pinned>(e);
    run(&program, &mut world, e).unwrap();
    assert_eq!(
        world.get::<Transform>(e).unwrap().load().position,
        [5.0, 5.0, 5.0]
    );
}

/// A division by zero in a script does not reach what is drawn and saved.
#[test]
fn a_value_that_is_not_finite_is_refused_and_changes_nothing() {
    let mut world = World::new();
    let e = object(&mut world);
    let before = world.get::<Transform>(e).unwrap().load();
    let transform = pulsar_scenedb::component_id::<Transform>();
    for method in [
        "set_position",
        "translate",
        "set_rotation_degrees",
        "set_scale",
    ] {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let value = Vec3::new(1.0, bad, 1.0);
            let error = world
                .call_component_method(e, transform, method, &mut [Box::new(value)])
                .unwrap_err()
                .to_string();
            assert!(error.contains("not a finite number"), "{method}: {error}");
            assert_eq!(world.get::<Transform>(e).unwrap().load(), before);
        }
    }
}

#[test]
fn a_child_has_a_position_in_its_parent_and_one_in_the_world() {
    let mut world = World::new();
    let (parent, child) = (object(&mut world), object(&mut world));
    world.insert(child, pulsar_scene_model::Parent(parent));
    let transform = pulsar_scenedb::component_id::<Transform>();
    let mut read = |method| {
        let value = world.call_component_method(child, transform, method, &mut []);
        *value.unwrap().unwrap().downcast::<Vec3>().unwrap()
    };
    assert_eq!(read("position"), Vec3::new(1.0, 2.0, 3.0));
    assert_eq!(read("world_position"), Vec3::new(2.0, 4.0, 6.0));
}

/// Scripts see a right-handed world with Y up, where an object faces -Z, and a
/// scale of 1 leaves lengths as they are.
#[test]
fn an_unturned_object_has_unit_scale_and_right_handed_axes() {
    let mut world = World::new();
    let e = world.spawn();
    world.insert(e, Transform::new(TransformValue::default()));
    let transform = pulsar_scenedb::component_id::<Transform>();
    let read = |world: &mut World, entity: Entity, method: &str| {
        let value = world.call_component_method(entity, transform, method, &mut []);
        *value.unwrap().unwrap().downcast::<Vec3>().unwrap()
    };

    assert_eq!(read(&mut world, e, "scale"), Vec3::ONE);
    let right = read(&mut world, e, "right_vector");
    let up = read(&mut world, e, "up_vector");
    let forward = read(&mut world, e, "forward_vector");
    assert_eq!((right, up, forward), (Vec3::X, Vec3::Y, Vec3::NEG_Z));
    assert_eq!(right.cross(up), -forward);

    run(
        &call_with_vec3("set_rotation_degrees", vec3_const(0.0, 90.0, 0.0)),
        &mut world,
        e,
    )
    .unwrap();
    let forward = read(&mut world, e, "forward_vector");
    assert!(forward.distance(Vec3::NEG_X) < 1e-6, "{forward}");

    // One unit in a child is one unit in the world until the parent is scaled.
    let child = world.spawn();
    world.insert(
        child,
        Transform::new(TransformValue {
            position: [1.0, 0.0, 0.0],
            ..Default::default()
        }),
    );
    world.insert(child, pulsar_scene_model::Parent(e));
    run(
        &call_with_vec3("set_rotation_degrees", vec3_const(0.0, 0.0, 0.0)),
        &mut world,
        e,
    )
    .unwrap();
    assert_eq!(read(&mut world, child, "world_position"), Vec3::X);
    run(
        &call_with_vec3("set_scale", vec3_const(2.0, 2.0, 2.0)),
        &mut world,
        e,
    )
    .unwrap();
    assert_eq!(read(&mut world, child, "position"), Vec3::X);
    assert_eq!(read(&mut world, child, "world_position"), Vec3::X * 2.0);
}

#[test]
fn stale_and_missing_targets_fail_instead_of_writing() {
    let mut world = World::new();
    let program = call_with_vec3("set_position", vec3_const(1.0, 1.0, 1.0));

    let dead = object(&mut world);
    world.despawn(dead);
    assert!(
        run(&program, &mut world, dead).is_err(),
        "a despawned entity has no Transform reference"
    );

    let bare = world.spawn();
    let err = run(&program, &mut world, bare).unwrap_err();
    assert!(matches!(err.kind, ScriptErrorKind::Native { .. }), "{err}");
    assert!(world.get::<Transform>(bare).is_none());

    assert!(ensure_can_move(&world, Entity::DANGLING).is_err());
}

#[test]
fn getters_are_side_effect_free_but_not_deterministic() {
    let registry = NativeRegistry::with_engine_natives();
    for name in [
        "Transform::position",
        "Transform::world_position",
        "Transform::rotation_degrees",
        "Transform::scale",
        "Transform::forward_vector",
        "Transform::right_vector",
        "Transform::up_vector",
    ] {
        let native = registry
            .get(name)
            .unwrap_or_else(|| panic!("{name} is registered"));
        assert!(native.flags.side_effect_free, "{name}");
        assert!(
            !native.flags.deterministic,
            "{name}: a world read must not be constant-folded"
        );
    }
    for name in [
        "Transform::set_position",
        "Transform::translate",
        "Transform::set_scale",
    ] {
        assert!(
            !registry.get(name).unwrap().flags.side_effect_free,
            "{name}"
        );
    }
}

/// Mutation equivalence: a script's
/// write reaches the transform's GPU row exactly as a typed write of the
/// same value does, with no refresh call.
#[test]
fn a_script_write_reaches_the_gpu_row_like_a_typed_write() {
    use pulsar_scenedb::gpu::{
        BufferKey, EngineGpuContext, GpuMirrorHandle, SceneGpuConfig, SceneGpuStore,
    };

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
        eprintln!("skipping: no GPU adapter available");
        return;
    };
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let ctx = EngineGpuContext::new(Arc::new(device), Arc::new(queue));
    let store = Arc::new(SceneGpuStore::new(
        &ctx,
        SceneGpuConfig {
            classes: vec![],
            tombstone_headroom: 0,
            max_cells_metadata: 0,
        },
    ));
    let mut world = World::new();
    world.attach_gpu_mirror(GpuMirrorHandle::new(
        Arc::clone(&store),
        Arc::clone(ctx.queue()),
    ));

    let scripted = object(&mut world);
    let typed = object(&mut world);
    let shared = object(&mut world);
    world.flush_gpu_mirror(ctx.queue()).unwrap();
    {
        let mut moved = world.get::<Transform>(shared).unwrap().load();
        moved.position = [5.0, 6.0, 7.0];
        moved.scale = [2.0, 2.0, 2.0];
        world
            .shared_view()
            .write::<Transform>(shared, moved)
            .unwrap();
    }

    run(
        &call_with_vec3("set_position", vec3_const(5.0, 6.0, 7.0)),
        &mut world,
        scripted,
    )
    .unwrap();
    run(
        &call_with_vec3("set_scale", vec3_const(2.0, 2.0, 2.0)),
        &mut world,
        scripted,
    )
    .unwrap();
    {
        let mut t = world.get_mut::<Transform>(typed).unwrap();
        let t = t.get_mut();
        t.position = [5.0, 6.0, 7.0];
        t.scale = [2.0, 2.0, 2.0];
    }
    world.flush_gpu_mirror(ctx.queue()).unwrap();

    // `object_transforms` (`TransformRow`): the position's f32 pair,
    // rotation, scale; 48 bytes per entity.
    let handle = store
        .resolve_buffer_handle(BufferKey::of("object_transforms"))
        .unwrap();
    let rows = 1 + scripted.index().max(typed.index()).max(shared.index()) as u64;
    let staging = ctx.device().create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: rows * 48,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = ctx.device().create_command_encoder(&Default::default());
    encoder.copy_buffer_to_buffer(&handle.buffer, 0, &staging, 0, rows * 48);
    ctx.queue().submit([encoder.finish()]);
    staging
        .slice(..)
        .map_async(wgpu::MapMode::Read, |r| r.unwrap());
    ctx.device()
        .poll(wgpu::PollType::wait_indefinitely())
        .unwrap();
    let words: Vec<f32> = staging
        .slice(..)
        .get_mapped_range()
        .unwrap()
        .chunks_exact(4)
        .map(|w| f32::from_ne_bytes(w.try_into().unwrap()))
        .collect();
    let row = |e: Entity| words[e.index() as usize * 12..e.index() as usize * 12 + 12].to_vec();
    assert_eq!(row(scripted), row(typed));
    assert_eq!(
        row(shared),
        row(typed),
        "a shared write reaches the same row"
    );
    assert_eq!(
        row(scripted),
        [5.0, 6.0, 7.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 2.0, 2.0, 2.0]
    );
}
