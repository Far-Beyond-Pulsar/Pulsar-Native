//! Heap usage must not grow over ticks.
//!
//! Every live heap block and byte in the process is counted, whichever library
//! allocated it ([`heap`]). Each scenario runs a real [`TickLoop`] past a
//! warm-up (so caches, queues and collections reach their steady capacity),
//! then samples the live heap every [`WINDOW`] ticks. Together the windows
//! between the samples are `WINDOWS * WINDOW` ticks; a leak of even one block
//! per few thousand ticks, or of a byte per few dozen ticks, shows up as growth
//! beyond the tolerance. The last two repeat something larger instead: one game
//! that goes back and forth between two levels, and a level loaded, played and
//! closed again. Neither may leave anything behind.
//!
//! A window in which a thread started or ended is set aside, and another one is
//! run in its place. What the loaded libraries keep for each thread comes and
//! goes with it, and Windows replaces the workers of its own thread pool
//! whenever it likes: 79 blocks more on one run, none on the next (#2932).
//!
//! Everything runs in one `#[test]` so no other test thread allocates while
//! a scenario is measured; every scenario runs, and the test fails listing
//! each one that grew.
//!
//! No controller or wheel is read ([`read_no_input_devices`]).

#![expect(clippy::disallowed_methods)]

mod heap;

use std::path::Path;

use engine_backend::scene::{RuntimeLevel, SceneWorldExt};
use engine_state::settings::{global_config, ConfigValue, NS_PROJECT};
use heap::{heap, threads, Heap};
use installed_plugins::input_plugin::runtime::settings as input_settings;
use pulsar_class::ClassRegistry;
use pulsar_game::scripting::scripting_config_path;
use pulsar_game::tick::TickLoop;
use pulsar_game::TickMode;
use pulsar_script_vm::{
    BinOp, Constant, EventDecl, EventField, EventRef, Function, Import, Instr, Module, Param,
    Signature, Subscription, SubscriptionScope, Type, UnOp, Variable,
};
use serde_json::json;

// ---- measurement --------------------------------------------------------------

/// Ticks before the first sample, for capacities to settle.
const WARMUP: u32 = 3_000;
/// Warm-up for scenarios that change `ClassInstance` every tick. The script
/// driver reads that component through a SceneDB change journal: a ring
/// that grows until it holds `DEFAULT_JOURNAL_CAPACITY` entries (about
/// 1 MiB) and then evicts the oldest, so memory is bounded but only flat
/// once the ring is full. Churn records at least one entry per tick.
const JOURNAL_WARMUP: u32 =
    pulsar_scenedb::change_journal::DEFAULT_JOURNAL_CAPACITY as u32 + WARMUP;
/// Ticks between samples.
const WINDOW: u32 = 1_000;
/// Windows counted.
const WINDOWS: u32 = 9;
/// Windows run before a scenario gives up on finding [`WINDOWS`] of them in
/// which no thread started or ended. One that starts threads all the time is a
/// fault of its own.
const MOST_WINDOWS: u32 = 3 * WINDOWS;
/// Sessions between samples of a scenario that repeats whole sessions.
const SESSIONS: u32 = 10;
/// Sessions before the first sample: the thread registry remembers the last 64
/// threads that ended (`editor_task_queue::threads`), and a session ends one.
const SESSION_WARMUP: u32 = 80;
/// Objects in each of the two levels [`level_changes`] switches between.
const SWITCHED: usize = 100;
/// Rounds (there and back) before its first sample. A round records four
/// changes an object in the `ClassInstance` journal (two removed, two added),
/// which has to be full before the heap is flat ([`JOURNAL_WARMUP`]).
const ROUND_WARMUP: u32 = pulsar_scenedb::change_journal::DEFAULT_JOURNAL_CAPACITY as u32
    / (4 * SWITCHED as u32)
    + SESSION_WARMUP;
/// Growth allowed over all counted windows together. Instance ids of
/// runtime spawns (`<Class>_rt<n>`) legitimately gain a digit at 10^k, a
/// few bytes in total; a real leak over 9 000 ticks is far above this.
const TOLERANCE_BYTES: isize = 256;
const TOLERANCE_BLOCKS: isize = 2;

struct Sample {
    heap: Heap,
    /// Whether the window that ended here counts: the process had the same
    /// threads at both ends of it.
    counts: bool,
}

struct Outcome {
    name: &'static str,
    samples: Vec<Sample>,
    /// How many of what ran between two samples.
    window: (u32, &'static str),
    /// Why the scenario did not do the work it measures, if it didn't.
    idle: Option<String>,
}

impl Outcome {
    fn growth(&self) -> Heap {
        let mut growth = Heap {
            bytes: 0,
            blocks: 0,
        };
        for ends in self.samples.windows(2).filter(|ends| ends[1].counts) {
            growth.bytes += ends[1].heap.bytes - ends[0].heap.bytes;
            growth.blocks += ends[1].heap.blocks - ends[0].heap.blocks;
        }
        growth
    }

    /// The windows run, counted or not.
    fn windows(&self) -> u32 {
        self.samples.len() as u32 - 1
    }

    fn counted(&self) -> u32 {
        self.samples.iter().filter(|sample| sample.counts).count() as u32
    }

    /// The scenario ran its scripts as intended. Its game ends here as a host
    /// ends one: what a plugin keeps for a running game is freed now, not in
    /// the middle of a later scenario, where it would hide a leak.
    fn check(
        mut self,
        mut game: TickLoop,
        work: impl FnOnce(&TickLoop) -> Result<(), String>,
    ) -> Self {
        let stats = game.script_stats();
        let mut problems: Vec<String> = self.idle.take().into_iter().collect();
        if stats.script_errors > 0 || stats.load_errors > 0 {
            problems.push(format!(
                "{} script errors, {} load errors",
                stats.script_errors, stats.load_errors
            ));
        }
        if let Err(why) = work(&game) {
            problems.push(why);
        }
        game.end_session();
        if !problems.is_empty() {
            self.idle = Some(problems.join("; "));
        }
        self
    }

    fn leaked(&self) -> bool {
        let g = self.growth();
        g.bytes > TOLERANCE_BYTES || g.blocks > TOLERANCE_BLOCKS
    }

    fn report(&self) -> String {
        let g = self.growth();
        let (window, unit) = self.window;
        let steps = self.counted() * window;
        // `|` stands for a window that was set aside.
        let list = |value: fn(&Heap) -> isize| {
            let mut list = String::new();
            for (i, sample) in self.samples.iter().enumerate() {
                list += match (i, sample.counts) {
                    (0, _) => "",
                    (_, true) => " ",
                    (_, false) => " | ",
                };
                list += &value(&sample.heap).to_string();
            }
            list
        };
        let idle = self
            .idle
            .as_ref()
            .map(|why| format!(" [DID NOT RUN AS INTENDED: {why}]"))
            .unwrap_or_default();
        format!(
            "{}{idle}: {:+} bytes / {:+} blocks over {steps} {unit} ({:.3} bytes each)\n  live bytes:  {}\n  live blocks: {}",
            self.name,
            g.bytes,
            g.blocks,
            g.bytes as f64 / f64::from(steps),
            list(|heap| heap.bytes),
            list(|heap| heap.blocks),
        )
    }
}

fn measure(
    name: &'static str,
    game: &mut TickLoop,
    each_tick: impl FnMut(&mut TickLoop),
) -> Outcome {
    measure_after(WARMUP, name, game, each_tick)
}

fn measure_after(
    warmup: u32,
    name: &'static str,
    game: &mut TickLoop,
    mut each_tick: impl FnMut(&mut TickLoop),
) -> Outcome {
    sample(name, warmup, (WINDOW, "ticks"), || {
        each_tick(game);
        game.tick_once();
    })
}

/// The live heap between two steps, without what another thread holds for a
/// moment: the lowest of a few reads. What leaked is in every one of them.
fn settled_heap() -> Heap {
    let mut lowest = heap();
    for _ in 0..4 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        let now = heap();
        lowest.bytes = lowest.bytes.min(now.bytes);
        lowest.blocks = lowest.blocks.min(now.blocks);
    }
    lowest
}

/// The live heap, and the threads it belongs to: `None` if one started or ended
/// during every try.
fn heap_and_threads() -> (Heap, Option<u64>) {
    let mut now = heap();
    for _ in 0..10 {
        let before = threads();
        now = settled_heap();
        if threads() == before {
            return (now, Some(before));
        }
    }
    (now, None)
}

/// The live heap around every `window` of `step`s, past `warmup` of them.
fn sample(
    name: &'static str,
    warmup: u32,
    window: (u32, &'static str),
    mut step: impl FnMut(),
) -> Outcome {
    for _ in 0..warmup {
        step();
    }
    let mut samples = Vec::with_capacity(MOST_WINDOWS as usize + 1);
    let (heap, mut had) = heap_and_threads();
    samples.push(Sample {
        heap,
        counts: false,
    });
    let mut counted = 0;
    for _ in 0..MOST_WINDOWS {
        for _ in 0..window.0 {
            step();
        }
        let (heap, has) = heap_and_threads();
        let counts = has.is_some() && has == had;
        samples.push(Sample { heap, counts });
        had = has;
        counted += u32::from(counts);
        if counted == WINDOWS {
            break;
        }
    }
    Outcome {
        name,
        samples,
        window,
        idle: (counted < WINDOWS).then(|| {
            format!("threads started or ended in all but {counted} of {MOST_WINDOWS} windows")
        }),
    }
}

/// The first tick of a game starts the input plugin's device threads, and the
/// wheel one enumerates DirectInput every two seconds, holding kilobytes of the
/// process heap while it does. A scan in flight at the first sample and gone by
/// the next hid the control's leak (#2932). What those threads hold depends on
/// the machine's drivers, not on ticks, so the project's settings turn the
/// devices off: each session stops its threads on its first frame.
fn read_no_input_devices() {
    let config = global_config();
    input_settings::register(config);
    let input = config
        .owner_handle(NS_PROJECT, input_settings::OWNER)
        .expect("the input settings are registered");
    for key in ["gamepad_enabled", "wheel_enabled"] {
        input
            .set(key, ConfigValue::Bool(false))
            .expect("an input setting");
    }
}

// ---- class modules ------------------------------------------------------------

fn function(name: &str, params: Vec<Type>, extra: Vec<Type>, code: Vec<Instr>) -> Function {
    let mut registers = params.clone();
    registers.extend(extra);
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

fn import(name: &str, params: Vec<Type>, ret: Type) -> Import {
    Import {
        name: name.into(),
        sig: Signature::new(params.into_iter().map(Param::new), ret),
    }
}

fn var(name: &str, ty: Type) -> Variable {
    Variable {
        name: name.into(),
        ty,
        default: None,
        id: None,
    }
}

/// `tick(dt)`: `total += dt; label = "t=" + to_str(total)` (a fresh string
/// every tick, replacing the last one).
fn ticker_module() -> Module {
    let mut m = Module::new("Ticker");
    m.variables = vec![var("total", Type::Float), var("label", Type::Str)];
    m.constants = vec![Constant::Str("t=".into())];
    m.functions = vec![function(
        "tick",
        vec![Type::Float],
        vec![Type::Float, Type::Str, Type::Str],
        vec![
            Instr::LoadVar { dst: 1, var: 0 },
            Instr::Binary {
                op: BinOp::Add,
                dst: 1,
                a: 1,
                b: 0,
            },
            Instr::StoreVar { var: 0, src: 1 },
            Instr::Unary {
                op: UnOp::ToStr,
                dst: 2,
                src: 1,
            },
            Instr::Const { dst: 3, index: 0 },
            Instr::Binary {
                op: BinOp::Add,
                dst: 3,
                a: 3,
                b: 2,
            },
            Instr::StoreVar { var: 1, src: 3 },
            Instr::Return { value: None },
        ],
    )];
    m
}

/// `begin_play`: `me = self`. Spawned and destroyed by `Churner`.
fn minion_module() -> Module {
    let mut m = Module::new("Minion");
    m.variables = vec![var("me", Type::Entity)];
    m.functions = vec![
        function(
            "begin_play",
            vec![],
            vec![Type::Entity],
            vec![
                Instr::SelfEntity { dst: 0 },
                Instr::StoreVar { var: 0, src: 0 },
                Instr::Return { value: None },
            ],
        ),
        function(
            "end_play",
            vec![],
            vec![],
            vec![Instr::Return { value: None }],
        ),
    ];
    m
}

/// A global script. `tick`: destroy last tick's `Minion`, spawn a new one.
fn churner_module() -> Module {
    let mut m = Module::new("Churner");
    m.variables = vec![var("last", Type::Entity)];
    m.constants = vec![Constant::Str("Minion".into()), Constant::Float(0.0)];
    m.imports = vec![
        import(
            "world::spawn",
            vec![Type::Str, Type::Float, Type::Float, Type::Float],
            Type::Entity,
        ),
        import("world::destroy", vec![Type::Entity], Type::Unit),
    ];
    m.functions = vec![function(
        "tick",
        vec![Type::Float],
        vec![Type::Entity, Type::Str, Type::Float],
        vec![
            Instr::LoadVar { dst: 1, var: 0 },
            Instr::CallNative {
                import: 1,
                args: vec![1],
                dst: None,
            },
            Instr::Const { dst: 2, index: 0 },
            Instr::Const { dst: 3, index: 1 },
            Instr::CallNative {
                import: 0,
                args: vec![2, 3, 3, 3],
                dst: Some(1),
            },
            Instr::StoreVar { var: 0, src: 1 },
            Instr::Return { value: None },
        ],
    )];
    m
}

/// `begin_play`: `loop { wait 0; frames += 1 }`, which suspends every tick
/// forever (how a Blueprint While loop runs).
fn waiter_module() -> Module {
    let mut m = Module::new("Waiter");
    m.variables = vec![var("frames", Type::Int)];
    m.constants = vec![Constant::Float(0.0), Constant::Int(1)];
    m.functions = vec![function(
        "begin_play",
        vec![],
        vec![Type::Float, Type::Int, Type::Int],
        vec![
            Instr::Const { dst: 0, index: 0 },
            Instr::Wait { seconds: 0 },
            Instr::LoadVar { dst: 1, var: 0 },
            Instr::Const { dst: 2, index: 1 },
            Instr::Binary {
                op: BinOp::Add,
                dst: 1,
                a: 1,
                b: 2,
            },
            Instr::StoreVar { var: 0, src: 1 },
            Instr::Jump { target: 1 },
        ],
    )];
    m
}

/// Declares `Listener.Ping(amount)`. `tick` emits it to the `Listener`
/// class; handlers count pings and `KeyDown`s (published by the host every
/// tick).
fn listener_module() -> Module {
    let mut m = Module::new("Listener");
    m.variables = vec![var("pings", Type::Int), var("keys", Type::Int)];
    m.constants = vec![
        Constant::Str("Listener".into()),
        Constant::Str("Listener.Ping".into()),
        Constant::Int(1),
    ];
    m.imports = vec![import(
        "event::emit_to_class",
        vec![Type::Str, Type::Str, Type::Int],
        Type::Unit,
    )];
    let count = |name: &str, var: u32| {
        let mut f = function(
            name,
            vec![Type::Int],
            vec![Type::Int, Type::Int],
            vec![
                Instr::LoadVar { dst: 1, var },
                Instr::Const { dst: 2, index: 2 },
                Instr::Binary {
                    op: BinOp::Add,
                    dst: 1,
                    a: 1,
                    b: 2,
                },
                Instr::StoreVar { var, src: 1 },
                Instr::Return { value: None },
            ],
        );
        f.exported = false;
        f
    };
    m.functions = vec![
        function(
            "tick",
            vec![Type::Float],
            vec![Type::Str, Type::Str, Type::Int],
            vec![
                Instr::Const { dst: 1, index: 0 },
                Instr::Const { dst: 2, index: 1 },
                Instr::Const { dst: 3, index: 2 },
                Instr::CallNative {
                    import: 0,
                    args: vec![1, 2, 3],
                    dst: None,
                },
                Instr::Return { value: None },
            ],
        ),
        count("on_ping", 0),
        count("on_key", 1),
    ];
    m.events = vec![EventDecl {
        name: "Listener.Ping".into(),
        fields: vec![EventField::new("amount", Type::Int)],
    }];
    m.subscriptions = vec![
        Subscription {
            event: EventRef::Name("Listener.Ping".into()),
            handler: 1,
            scope: SubscriptionScope::Class,
        },
        Subscription {
            event: EventRef::Name("KeyDown".into()),
            handler: 2,
            scope: SubscriptionScope::Global,
        },
    ];
    m
}

/// `tick`: `LightComponent::of(self).set_enabled(random_bool())`, the
/// graph "on_tick -> Set Enabled(light, random_bool)".
fn light_toggler_module() -> Module {
    let mut m = Module::new("LightToggler");
    m.imports = vec![
        import(
            "LightComponent::of",
            vec![Type::Entity],
            Type::Component("LightComponent".into()),
        ),
        import("std::random_bool", vec![], Type::Bool),
        import(
            "LightComponent::set_enabled",
            vec![Type::Component("LightComponent".into()), Type::Bool],
            Type::Unit,
        ),
    ];
    m.functions = vec![function(
        "tick",
        vec![Type::Float],
        vec![
            Type::Entity,
            Type::Component("LightComponent".into()),
            Type::Bool,
        ],
        vec![
            Instr::SelfEntity { dst: 1 },
            Instr::CallNative {
                import: 0,
                args: vec![1],
                dst: Some(2),
            },
            Instr::CallNative {
                import: 1,
                args: vec![],
                dst: Some(3),
            },
            Instr::CallNative {
                import: 2,
                args: vec![2, 3],
                dst: None,
            },
            Instr::Return { value: None },
        ],
    )];
    m
}

// ---- project fixtures ------------------------------------------------------------

/// Store `module` as the compiled module of the class at `dir`, in its
/// project's module store.
fn store_module(dir: &Path, module: &Module) {
    let (entry, store) = pulsar_class::ModuleStore::for_class_dir(dir).unwrap();
    store
        .write(
            &entry,
            "blueprint",
            String::new(),
            module.to_json().unwrap().as_bytes(),
        )
        .unwrap();
}

fn write_class(root: &Path, name: &str, module: Module) -> String {
    let guid = format!("{}-guid", name.to_lowercase());
    let dir = root.join("src").join("classes").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("class.json"),
        json!({ "class_id": guid }).to_string(),
    )
    .unwrap();
    store_module(&dir, &module);
    guid
}

/// A level with `count` objects of class `(guid, name)`.
fn write_level(root: &Path, guid: &str, class: &str, count: usize) -> std::path::PathBuf {
    let mut components = serde_json::Map::new();
    let objects: Vec<serde_json::Value> = (0..count)
        .map(|i| {
            let id = format!("{class}_{i}");
            components.insert(
                id.clone(),
                json!([{ "class_name": "ClassInstance", "enabled": true,
                         "data": { "class": guid, "class_name": class } }]),
            );
            json!({
                "id": id, "name": id, "object_type": "Empty", "parent": null,
                "visible": true, "locked": false, "props": {},
                "transform": { "position": [i as f32, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0] }
            })
        })
        .collect();
    let path = root.join("test.level");
    std::fs::write(
        &path,
        json!({ "version": "2.1", "objects": objects, "components": components }).to_string(),
    )
    .unwrap();
    path
}

/// The standalone startup path: scripting on the loop's own world, then
/// the level loaded into it.
fn standalone(root: &Path, level: Option<&Path>) -> TickLoop {
    let mut game = TickLoop::new(TickMode::default(), 0);
    game.enable_scripting(root);
    if let Some(level) = level {
        let registry = ClassRegistry::scan(root);
        let mut store = game.scene_store.write();
        RuntimeLevel::load_into_with_classes(level, &mut store.world, &registry).unwrap();
    }
    game
}

/// Play-in-Editor: the game adopts an already loaded world.
fn pie(root: &Path, level: &Path) -> TickLoop {
    let editor = RuntimeLevel::load_with_classes(level, &ClassRegistry::scan(root)).unwrap();
    let mut game = TickLoop::with_scene_store(editor.scene(), TickMode::default(), 0);
    game.enable_scripting(root);
    game
}

fn global_scripts(root: &Path, names: &[&str]) {
    let path = scripting_config_path(root);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, json!({ "global_scripts": names }).to_string()).unwrap();
}

/// Variable `var` of every live instance of `class`.
fn vars(game: &TickLoop, class: &str, var: &str) -> Vec<pulsar_script_vm::Value> {
    let driver = game
        .scripts
        .as_ref()
        .expect("scripting enabled")
        .lock()
        .unwrap();
    let runtime = driver.runtime();
    runtime
        .instance_ids()
        .iter()
        .filter(|id| runtime.class_of(id) == Some(class))
        .filter_map(|id| runtime.variable(id, var).cloned())
        .collect()
}

// ---- scenarios ---------------------------------------------------------------------

fn idle() -> Outcome {
    let project = tempfile::tempdir().unwrap();
    let mut game = standalone(project.path(), None);
    measure("idle tick loop", &mut game, |_| {}).check(game, |_| Ok(()))
}

fn scripted_ticks() -> Outcome {
    let project = tempfile::tempdir().unwrap();
    let guid = write_class(project.path(), "Ticker", ticker_module());
    let level = write_level(project.path(), &guid, "Ticker", 50);
    let mut game = standalone(project.path(), Some(&level));
    measure(
        "50 instances with a tick handler building strings",
        &mut game,
        |_| {},
    )
    .check(game, |game| {
        let labels = vars(game, "Ticker", "label");
        match labels.first() {
            Some(pulsar_script_vm::Value::Str(label))
                if labels.len() == 50 && label.starts_with("t=") =>
            {
                Ok(())
            }
            other => Err(format!("{} labels, first {other:?}", labels.len())),
        }
    })
}

fn spawn_destroy_churn() -> Outcome {
    let project = tempfile::tempdir().unwrap();
    write_class(project.path(), "Minion", minion_module());
    write_class(project.path(), "Churner", churner_module());
    global_scripts(project.path(), &["Churner"]);
    let mut game = standalone(project.path(), None);
    measure_after(
        JOURNAL_WARMUP,
        "spawn one class instance and destroy the last every tick",
        &mut game,
        |_| {},
    )
    .check(game, |game| {
        let stats = game.script_stats();
        let expected = game.ticks();
        // Every tick spawns one Minion and destroys the previous one.
        if stats.spawned + 1 >= expected
            && stats.destroyed + 2 >= expected
            && stats.started >= expected
        {
            Ok(())
        } else {
            Err(format!(
                "spawned {} destroyed {} started {} in {expected} ticks",
                stats.spawned, stats.destroyed, stats.started
            ))
        }
    })
}

fn latent_waits() -> Outcome {
    let project = tempfile::tempdir().unwrap();
    let guid = write_class(project.path(), "Waiter", waiter_module());
    let level = write_level(project.path(), &guid, "Waiter", 50);
    let mut game = standalone(project.path(), Some(&level));
    measure(
        "50 instances suspended in a per-frame wait loop",
        &mut game,
        |_| {},
    )
    .check(game, |game| {
        let frames = vars(game, "Waiter", "frames");
        let ticks = game.ticks() as i64;
        let all_ran = frames.len() == 50
            && frames
                .iter()
                .all(|f| matches!(f, pulsar_script_vm::Value::Int(n) if *n + 2 >= ticks));
        if all_ran {
            Ok(())
        } else {
            Err(format!("frames {:?}", frames.first()))
        }
    })
}

fn events() -> Outcome {
    let project = tempfile::tempdir().unwrap();
    let guid = write_class(project.path(), "Listener", listener_module());
    let level = write_level(project.path(), &guid, "Listener", 20);
    let mut game = standalone(project.path(), Some(&level));
    measure("20 instances emitting and handling events, a KeyDown every tick", &mut game, |game| {
        game.publish_input(pulsar_events::builtin::KeyDown { key: 7 });
    })
    .check(game, |game| {
        // Each instance gets 20 class pings a tick (one per sender) and a key.
        let (pings, keys) = (vars(game, "Listener", "pings"), vars(game, "Listener", "keys"));
        let ticks = game.ticks() as i64;
        let ok = |values: &[pulsar_script_vm::Value], per_tick: i64| {
            values.len() == 20
                && values.iter().all(|v| matches!(v, pulsar_script_vm::Value::Int(n) if *n + 3 * per_tick >= per_tick * ticks))
        };
        if ok(&pings, 20) && ok(&keys, 1) { Ok(()) } else { Err(format!("pings {:?} keys {:?}", pings.first(), keys.first())) }
    })
}

fn light_toggling() -> Outcome {
    let project = tempfile::tempdir().unwrap();
    let guid = write_class(project.path(), "LightToggler", light_toggler_module());
    let level = write_level(project.path(), &guid, "LightToggler", 20);
    let mut game = standalone(project.path(), Some(&level));
    {
        let mut store = game.scene_store.write();
        let entities: Vec<_> = (0..20)
            .map(|i| {
                store
                    .world
                    .entity_for(&format!("LightToggler_{i}"))
                    .expect("placed")
            })
            .collect();
        for entity in entities {
            store.world.insert(
                entity,
                installed_plugins::lights_plugin::lights_component::LightComponent::default(),
            );
        }
    }
    let mut toggles = 0u32;
    let mut last: Option<Vec<bool>> = None;
    let outcome = measure(
        "20 instances setting their light's enabled flag every tick",
        &mut game,
        |game| {
            // Watch the flags change between ticks (random, so almost always).
            let store = game.scene_store.read();
            let now: Vec<bool> = (0..20)
                .filter_map(|i| store.world.entity_for(&format!("LightToggler_{i}")))
                .filter_map(|e| {
                    store
                        .world
                        .get::<installed_plugins::lights_plugin::lights_component::LightComponent>(
                            e,
                        )
                        .map(|l| l.general.enabled)
                })
                .collect();
            if last.as_ref().is_some_and(|last| *last != now) {
                toggles += 1;
            }
            last = Some(now);
        },
    );
    outcome.check(game, |_| {
        if toggles * 2 > WARMUP {
            Ok(())
        } else {
            Err(format!("the lights changed on only {toggles} ticks"))
        }
    })
}

fn pie_everything() -> Outcome {
    let project = tempfile::tempdir().unwrap();
    let guid = write_class(project.path(), "Ticker", ticker_module());
    write_class(project.path(), "Minion", minion_module());
    write_class(project.path(), "Churner", churner_module());
    write_class(project.path(), "Waiter", waiter_module());
    global_scripts(project.path(), &["Churner", "Waiter"]);
    let level = write_level(project.path(), &guid, "Ticker", 20);
    let mut game = pie(project.path(), &level);
    measure_after(
        JOURNAL_WARMUP,
        "Play-in-Editor path: ticks, churn and waits together",
        &mut game,
        |game| {
            game.publish_input(pulsar_events::builtin::KeyDown { key: 7 });
        },
    )
    .check(game, |game| {
        let (labels, frames) = (
            vars(game, "Ticker", "label"),
            vars(game, "Waiter", "frames"),
        );
        let spawned = game.script_stats().spawned;
        if labels.len() == 20 && frames.len() == 1 && spawned + 1 >= game.ticks() {
            Ok(())
        } else {
            Err(format!(
                "{} tickers, {} waiters, {spawned} spawns",
                labels.len(),
                frames.len()
            ))
        }
    })
}

/// A level loaded, played for a few ticks and closed, over and over.
fn whole_sessions() -> Outcome {
    let project = tempfile::tempdir().unwrap();
    let guid = write_class(project.path(), "Ticker", ticker_module());
    write_class(project.path(), "Minion", minion_module());
    write_class(project.path(), "Churner", churner_module());
    write_class(project.path(), "Waiter", waiter_module());
    global_scripts(project.path(), &["Churner", "Waiter"]);
    let level = write_level(project.path(), &guid, "Ticker", 20);
    let mut played = 0;
    let mut outcome = sample(
        "a level loaded, played and closed",
        SESSION_WARMUP,
        (SESSIONS, "sessions"),
        || {
            let mut game = pie(project.path(), &level);
            for _ in 0..5 {
                game.tick_once();
            }
            played += usize::from(vars(&game, "Ticker", "label").len() == 20);
            game.end_session();
            drop(game);
            // The task queue keeps the last 500 finished tasks as history, and
            // a session finishes a few (the input threads): bounded, but not
            // full until hundreds of sessions in. It is not the session's to
            // leave behind, so it is cleared before the heap is counted.
            editor_task_queue::global().clear_history();
        },
    );
    if played != (SESSION_WARMUP + outcome.windows() * SESSIONS) as usize {
        outcome.idle = Some(format!("the scripts ran in {played} sessions"));
    }
    outcome
}

/// One running game that changes level and back, over and over: each change
/// ends a level (its instances, their waits and their components) and loads
/// the next one from its file.
fn level_changes() -> Outcome {
    let project = tempfile::tempdir().unwrap();
    let ticker = write_class(project.path(), "Ticker", ticker_module());
    let waiter = write_class(project.path(), "Waiter", waiter_module());
    let first = write_level(project.path(), &ticker, "Ticker", SWITCHED);
    std::fs::rename(first, project.path().join("a.level")).unwrap();
    let second = write_level(project.path(), &waiter, "Waiter", SWITCHED);
    std::fs::rename(second, project.path().join("b.level")).unwrap();
    let mut game = standalone(project.path(), None);
    game.set_blocking_level_loads(true);
    let mut changes = 0u32;
    let mut wrong = None;
    let mut outcome = sample(
        "one game changing between two levels",
        ROUND_WARMUP,
        (SESSIONS, "rounds"),
        || {
            for (level, class, var) in [
                ("a.level", "Ticker", "label"),
                ("b.level", "Waiter", "frames"),
            ] {
                game.request_level(level);
                for _ in 0..3 {
                    game.tick_once();
                }
                let running = vars(&game, class, var).len();
                if game.current_level() != Some(level) || running != SWITCHED {
                    wrong
                        .get_or_insert_with(|| format!("{level}: {running} {class} instances run"));
                }
                changes += 1;
            }
            editor_task_queue::global().clear_history();
        },
    );
    if changes != 2 * (ROUND_WARMUP + outcome.windows() * SESSIONS) {
        wrong.get_or_insert_with(|| format!("{changes} level changes"));
    }
    outcome.idle = outcome.idle.take().or(wrong);
    outcome.check(game, |_| Ok(()))
}

/// Blocks held by the thread that [`control_leak`] starts.
const THREAD_BLOCKS: isize = 100;

/// Negative control: the measurement flags a leak of one byte every
/// thousand ticks (9 blocks over the measured windows), and does not count
/// what a thread holds that starts in the middle of them.
fn control_leak() -> Outcome {
    let project = tempfile::tempdir().unwrap();
    let mut game = standalone(project.path(), None);
    let mut thread = None;
    let outcome = measure(
        "control: leaks one byte every 1000 ticks",
        &mut game,
        |game| {
            if game.ticks() % 1000 == 0 {
                // Seen by the optimizer as used, or a release build drops the allocation.
                std::hint::black_box(Box::leak(Box::new(0u8)));
            }
            // On macOS the threads are not looked at (`heap::threads`).
            if cfg!(not(target_os = "macos")) && game.ticks() == u64::from(WARMUP + 3 * WINDOW / 2)
            {
                let (end, ended) = std::sync::mpsc::channel::<()>();
                let held = std::thread::spawn(move || {
                    let blocks: Vec<Box<u8>> = (0..THREAD_BLOCKS).map(|_| Box::new(0)).collect();
                    let _ = ended.recv();
                    drop(std::hint::black_box(blocks));
                });
                thread = Some((end, held));
            }
        },
    );
    if let Some((end, held)) = thread {
        drop(end);
        held.join().expect("the control's thread ends");
    }
    outcome.check(game, |_| Ok(()))
}

#[test]
fn heap_does_not_grow_over_ticks() {
    read_no_input_devices();
    let control = control_leak();
    assert!(
        control.leaked(),
        "the measurement must catch a slow leak:\n{}",
        control.report()
    );
    assert!(
        control.idle.is_none() && control.growth().blocks < THREAD_BLOCKS,
        "what a thread holds that started in a window must not count:\n{}",
        control.report()
    );
    let outcomes = [
        idle(),
        scripted_ticks(),
        spawn_destroy_churn(),
        latent_waits(),
        events(),
        light_toggling(),
        pie_everything(),
        level_changes(),
        whole_sessions(),
    ];
    let report: Vec<String> = std::iter::once(&control)
        .chain(&outcomes)
        .map(Outcome::report)
        .collect();
    println!("{}", report.join("\n"));
    let leaks: Vec<String> = outcomes
        .iter()
        .filter(|o| o.leaked() || o.idle.is_some())
        .map(Outcome::report)
        .collect();
    assert!(
        leaks.is_empty(),
        "heap grew over ticks, or a scenario did not run its scripts (tolerance {TOLERANCE_BYTES} bytes / {TOLERANCE_BLOCKS} blocks):\n{}",
        leaks.join("\n")
    );
}
