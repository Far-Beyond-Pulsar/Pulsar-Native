//! Steady-state script phase benchmark. Setup, entity creation and begin_play
//! are outside the timed interval. Run with the workspace's matching dynamic
//! implementation libraries:
//! `cargo build --release --locked -p pulsar_script_runtime -p profiling_impl -p scenedb_impl --features scenedb_impl/gpu --lib`
//! `cargo bench --locked -p pulsar_script_runtime -p profiling_impl -p scenedb_impl --features scenedb_impl/gpu --bench runtime`
//! Pass `-- --sequential` to run the read stage on the calling thread,
//! and `--checked` for the editor's checked arithmetic limits.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use pulsar_scenedb::{Entity, World};
use pulsar_script_runtime::{EventHost, ScriptLimits, ScriptRuntime};
use pulsar_script_vm::{
    BinOp, Constant, EventCatalog, EventDecl, EventField, EventRef, EventSignature, EventSink,
    EventTarget, Function, Host, Import, Instr, Module, NativeFn, Param, Signature, Subscription,
    SubscriptionScope, Type, Value, Variable,
};

use Instr::*;

const WARMUP: usize = 3;
const SAMPLES: usize = 15;
const DELTA: f64 = 1.0 / 60.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Workload {
    Empty,
    Counter,
    Arithmetic,
    Read,
    Write,
    Events,
}

#[derive(Default)]
struct Counter(i64);

// The runtime delegates routing to its host. This benchmark host queues one
// typed event per entity and routes those events after the tick, as a game
// host would. It measures runtime calls and native publishing, without the
// game driver's separate subscription and event-bus implementation.
#[derive(Default)]
struct RingHost {
    queue: Mutex<Vec<(Entity, Vec<Value>)>>,
}

impl EventCatalog for RingHost {
    fn event_by_name(&self, name: &str) -> Option<EventSignature> {
        (name == "Ping").then(|| EventSignature {
            id: 1,
            name: "Ping".into(),
            fields: vec![EventField::new("amount", Type::Int)],
        })
    }

    fn event_by_id(&self, id: u64) -> Option<EventSignature> {
        (id == 1).then(|| self.event_by_name("Ping").unwrap())
    }
}

impl EventSink for RingHost {
    fn emit(&self, target: EventTarget, name: &str, fields: &[Value]) -> Result<(), String> {
        match (target, name, fields) {
            (EventTarget::Entity(entity), "Ping", [Value::Int(_)]) => {
                self.queue.lock().unwrap().push((entity, fields.to_vec()));
                Ok(())
            }
            _ => Err("unexpected benchmark event".into()),
        }
    }
}

impl EventHost for RingHost {
    fn declare(&self, _: &str, decl: &EventDecl) -> Result<(), String> {
        assert_eq!(self.event_by_name(&decl.name).unwrap().fields, decl.fields);
        Ok(())
    }
}

fn function(name: &str, params: Vec<Type>, extra: Vec<Type>, mut code: Vec<Instr>) -> Function {
    let mut registers = params.clone();
    registers.extend(extra);
    code.push(Return { value: None });
    Function {
        name: name.into(),
        exported: true,
        params,
        ret: Type::Unit,
        registers,
        code,
        debug: None,
    }
}

fn variable(name: &str, ty: Type) -> Variable {
    Variable {
        name: name.into(),
        ty,
        default: None,
        id: None,
    }
}

fn import(name: &str, params: Vec<Type>, ret: Type) -> Import {
    Import {
        name: name.into(),
        sig: Signature::new(params.into_iter().map(Param::new), ret),
    }
}

fn module(workload: Workload) -> Module {
    let mut module = Module::new("Benchmark");
    module.variables = vec![variable("count", Type::Int)];
    module.constants = vec![Constant::Int(1), Constant::Str("Ping".into())];
    let (registers, code) = match workload {
        Workload::Empty => (vec![], vec![]),
        Workload::Counter | Workload::Arithmetic => {
            let adds = if workload == Workload::Arithmetic {
                128
            } else {
                1
            };
            let mut code = vec![LoadVar { dst: 1, var: 0 }, Const { dst: 2, index: 0 }];
            code.extend(vec![
                Binary {
                    op: BinOp::Add,
                    dst: 1,
                    a: 1,
                    b: 2
                };
                adds
            ]);
            code.push(StoreVar { var: 0, src: 1 });
            (vec![Type::Int, Type::Int], code)
        }
        Workload::Read | Workload::Write => {
            module.imports = vec![import("bench::read", vec![], Type::Int)];
            let mut code = vec![CallNative {
                import: 0,
                args: vec![],
                dst: Some(1),
            }];
            if workload == Workload::Write {
                module
                    .imports
                    .push(import("bench::write", vec![Type::Int], Type::Unit));
                code.extend([
                    Const { dst: 2, index: 0 },
                    Binary {
                        op: BinOp::Add,
                        dst: 1,
                        a: 1,
                        b: 2,
                    },
                    CallNative {
                        import: 1,
                        args: vec![1],
                        dst: None,
                    },
                ]);
            }
            code.push(StoreVar { var: 0, src: 1 });
            (vec![Type::Int, Type::Int], code)
        }
        Workload::Events => {
            module.variables.push(variable("peer", Type::Entity));
            module.imports = vec![import(
                "event::send",
                vec![Type::Entity, Type::Str, Type::Int],
                Type::Unit,
            )];
            module.events = vec![EventDecl {
                name: "Ping".into(),
                fields: vec![EventField::new("amount", Type::Int)],
            }];
            module.subscriptions = vec![Subscription {
                event: EventRef::Name("Ping".into()),
                handler: 0,
                scope: SubscriptionScope::Self_,
            }];
            let mut handler = function(
                "on_ping",
                vec![Type::Int],
                vec![Type::Int],
                vec![
                    LoadVar { dst: 1, var: 0 },
                    Binary {
                        op: BinOp::Add,
                        dst: 1,
                        a: 1,
                        b: 0,
                    },
                    StoreVar { var: 0, src: 1 },
                ],
            );
            handler.exported = false;
            module.functions.push(handler);
            (
                vec![Type::Entity, Type::Str, Type::Int],
                vec![
                    LoadVar { dst: 1, var: 1 },
                    Const { dst: 2, index: 1 },
                    Const { dst: 3, index: 0 },
                    CallNative {
                        import: 0,
                        args: vec![1, 2, 3],
                        dst: None,
                    },
                ],
            )
        }
    };
    module
        .functions
        .push(function("tick", vec![Type::Float], registers, code));
    module
}

fn benchmark(workload: Workload, population: usize, sequential: bool, checked: bool) {
    let mut runtime = ScriptRuntime::new(std::env::temp_dir().join("pulsar-runtime-benchmark"));
    if sequential {
        runtime.set_parallel_threshold(usize::MAX);
    }
    if checked {
        runtime.set_limits(ScriptLimits::development());
    }
    runtime
        .register_native(
            NativeFn::builder("bench::read")
                .side_effect_free()
                .build(|host: &mut Host| host.world().get::<Counter>(host.entity).unwrap().0),
        )
        .unwrap();
    runtime
        .register_native(
            NativeFn::builder("bench::write").build(|host: &mut Host, value: i64| {
                let entity = host.entity;
                host.world_mut()
                    .unwrap()
                    .get_mut::<Counter>(entity)
                    .unwrap()
                    .0 = value;
            }),
        )
        .unwrap();
    let events = Arc::new(RingHost::default());
    if workload == Workload::Events {
        runtime.set_event_host(Some(events.clone()));
    }
    runtime.load_class(module(workload)).unwrap();
    let mut world = World::new();
    let entities: Vec<_> = (0..population).map(|_| world.spawn()).collect();
    let ids: Vec<_> = (0..population).map(|i| format!("actor-{i}")).collect();
    let routes: HashMap<_, _> = entities.iter().copied().zip(ids.iter()).collect();
    for (i, entity) in entities.iter().copied().enumerate() {
        world.insert(entity, Counter(7));
        let overrides = [(
            "peer".to_owned(),
            Value::Entity(entities[(i + 1) % population]),
        )];
        runtime
            .spawn(
                &ids[i],
                "Benchmark",
                Some(entity),
                if workload == Workload::Events {
                    &overrides
                } else {
                    &[]
                },
            )
            .unwrap();
    }
    assert!(runtime.dispatch_pending_begin_play(&mut world).is_empty());
    let handler = runtime
        .subscriptions("Benchmark")
        .unwrap()
        .first()
        .map(|sub| sub.handler);
    let mut samples = Vec::with_capacity(SAMPLES);
    for frame in 0..WARMUP + SAMPLES {
        let started = Instant::now();
        assert!(runtime.tick_all(&mut world, DELTA).is_empty());
        if let Some(handler) = handler {
            let pending = std::mem::take(&mut *events.queue.lock().unwrap());
            assert_eq!(pending.len(), population);
            for (entity, fields) in pending {
                runtime
                    .call_function(routes[&entity], handler, &fields, &mut world)
                    .unwrap();
            }
        }
        let elapsed = started.elapsed().as_secs_f64() * 1000.0;
        if frame >= WARMUP {
            samples.push(elapsed);
        }
    }
    let frames = (WARMUP + SAMPLES) as i64;
    let expected = match workload {
        Workload::Empty => 0,
        Workload::Counter | Workload::Events => frames,
        Workload::Arithmetic => frames * 128,
        Workload::Read => 7,
        Workload::Write => 7 + frames,
    };
    for (id, entity) in ids.iter().zip(&entities) {
        assert_eq!(runtime.variable(id, "count"), Some(&Value::Int(expected)));
        if workload == Workload::Write {
            assert_eq!(world.get::<Counter>(*entity).unwrap().0, expected);
        }
    }
    let instructions = runtime
        .instance_stats()
        .iter()
        .map(|s| s.instructions_executed)
        .sum::<u64>()
        / frames as u64;
    let stats = runtime.phase_stats();
    samples.sort_by(f64::total_cmp);
    let median = samples[SAMPLES / 2];
    let p95 = samples[(SAMPLES * 95).div_ceil(100) - 1];
    println!(
        "{workload:?},{population},{},{},{},{instructions},{median:.3},{p95:.3},{:.0}",
        stats.read_instances,
        stats.write_instances,
        stats.read_threads,
        population as f64 * 1000.0 / median
    );
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let sequential = args.iter().any(|arg| arg == "--sequential");
    let checked = args.iter().any(|arg| arg == "--checked");
    println!("workload,instances,read,write,read_threads,instructions_per_frame,median_ms,p95_ms,instances_per_second");
    for workload in [
        Workload::Empty,
        Workload::Counter,
        Workload::Arithmetic,
        Workload::Read,
        Workload::Write,
        Workload::Events,
    ] {
        for population in [100, 1_000, 10_000, 100_000] {
            benchmark(workload, population, sequential, checked);
        }
    }
}
