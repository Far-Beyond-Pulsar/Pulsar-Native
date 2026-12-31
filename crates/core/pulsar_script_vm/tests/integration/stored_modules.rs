//! Compiled modules that earlier builds wrote, stored as files and read back. A round trip in
//! one build cannot see that a name, or the order of an enum, changed on both sides at once.
//!
//! When a test here fails, the change it found would break files that people have:
//!
//! - A JSON module of an earlier version must stay readable. Its file is never written again.
//! - The binary form is read only by the version that wrote it, so a change of its bytes needs a
//!   new `FORMAT_VERSION`. Then add the files of the new version: run this file's ignored test.

use std::path::PathBuf;
use std::sync::Arc;

use pulsar_script_vm::{
    BinOp, CollOp, Constant, DebugInfo, EventDecl, EventField, EventRef, Function, Import, Instr,
    Module, ModuleDecodeError, NativeRegistry, Param, Program, RegisterSource, Remote, ReplicateTo,
    Replicated, RunsOn, Signature, SourceLoc, Subscription, SubscriptionScope, Type, UnOp,
    Variable, Watched, FORMAT_VERSION, MIN_FORMAT_VERSION,
};

fn file(name: &str) -> PathBuf {
    [env!("CARGO_MANIFEST_DIR"), "tests/fixtures/modules", name]
        .iter()
        .collect()
}

fn stored(name: &str) -> Vec<u8> {
    let file = file(name);
    std::fs::read(&file).unwrap_or_else(|error| {
        panic!(
            "{}: {error}. A new format version needs its own files: run the ignored test \
             `write_the_files_of_this_version`",
            file.display()
        )
    })
}

/// Every variant of every enum of the format, in its order, and every table with something in
/// it. It need not make sense as a script: it is never linked.
fn everything() -> Module {
    let mut module = Module::new("Everything");
    module.class_version = 3;
    module.constants = vec![
        Constant::Bool(true),
        Constant::Int(i64::MIN),
        Constant::Float(-0.25),
        Constant::Str("héllo".into()),
        Constant::Value {
            ty: "Vec3".into(),
            json: "[1.0,2.0,3.0]".into(),
        },
        Constant::Tuple(vec![Constant::Int(1), Constant::Bool(false)]),
        Constant::List {
            element: Type::Int,
            items: vec![Constant::Int(300)],
        },
        Constant::Map {
            key: Type::Str,
            value: Type::Int,
            entries: vec![(Constant::Str("a".into()), Constant::Int(-1))],
        },
    ];
    module.imports = vec![Import {
        name: "math::sin".into(),
        sig: Signature::new(
            [Param::new(Type::Float), Param::inout(Type::object("Vec3"))],
            Type::Float,
        ),
    }];
    module.variables = vec![
        Variable {
            name: "speed".into(),
            ty: Type::Float,
            default: Some(Constant::Float(1.5)),
            id: Some("var-1".into()),
        },
        Variable {
            name: "target".into(),
            ty: Type::Entity,
            default: None,
            id: None,
        },
    ];
    let mut debug = DebugInfo::default();
    debug.record(0, &SourceLoc::node("graph_save.json", "node_1"));
    debug.record(
        1,
        &SourceLoc {
            file: "a.ts".into(),
            node: String::new(),
            line: Some(3),
            column: Some(7),
        },
    );
    debug.register_sources.push(RegisterSource {
        register: 1,
        node: "node_1".into(),
        pin: "value".into(),
    });
    let mut code = vec![
        Instr::Const { dst: 0, index: 1 },
        Instr::Move { dst: 1, src: 2 },
    ];
    code.extend(
        [
            UnOp::Neg,
            UnOp::Not,
            UnOp::IntToFloat,
            UnOp::FloatToInt,
            UnOp::IntToI32Checked,
            UnOp::ToStr,
        ]
        .map(|op| Instr::Unary { op, dst: 1, src: 0 }),
    );
    code.extend(
        [
            BinOp::Add,
            BinOp::Sub,
            BinOp::Mul,
            BinOp::Div,
            BinOp::Rem,
            BinOp::Eq,
            BinOp::Ne,
            BinOp::Lt,
            BinOp::Le,
            BinOp::Gt,
            BinOp::Ge,
            BinOp::And,
            BinOp::Or,
        ]
        .map(|op| Instr::Binary {
            op,
            dst: 0,
            a: 1,
            b: 2,
        }),
    );
    code.extend([
        Instr::Jump { target: 22 },
        Instr::Branch {
            cond: 3,
            then: 23,
            otherwise: 24,
        },
        Instr::Call {
            func: 1,
            args: vec![4],
            dst: None,
        },
        Instr::CallNative {
            import: 0,
            args: vec![1, 5],
            dst: Some(1),
        },
        Instr::LoadVar { dst: 1, var: 0 },
        Instr::StoreVar { var: 0, src: 1 },
        Instr::SelfEntity { dst: 4 },
        Instr::Now { dst: 1 },
        Instr::Wait { seconds: 1 },
    ]);
    code.extend(
        [
            CollOp::MakeList,
            CollOp::ListLen,
            CollOp::ListGet,
            CollOp::ListSet,
            CollOp::ListPush,
            CollOp::ListInsert,
            CollOp::ListRemove,
            CollOp::MakeMap,
            CollOp::MapLen,
            CollOp::MapGet,
            CollOp::MapHas,
            CollOp::MapSet,
            CollOp::MapRemove,
            CollOp::MapKeys,
            CollOp::MakeTuple,
            CollOp::TupleGet(1),
        ]
        .map(|op| Instr::Collection {
            op,
            dst: 6,
            args: vec![6, 0],
        }),
    );
    code.push(Instr::Return { value: Some(0) });
    module.functions = vec![
        Function {
            name: "begin_play".into(),
            exported: true,
            params: vec![Type::Int],
            ret: Type::Int,
            registers: vec![
                Type::Int,
                Type::Float,
                Type::Str,
                Type::Bool,
                Type::Entity,
                Type::object("Vec3"),
                Type::list(Type::Int),
                Type::map(Type::Str, Type::component("Health")),
                Type::Tuple(vec![Type::Unit]),
            ],
            code,
            debug: Some(debug),
        },
        Function {
            name: "on_hit".into(),
            exported: false,
            params: vec![Type::Entity],
            ret: Type::Unit,
            registers: vec![Type::Entity],
            code: vec![Instr::Return { value: None }],
            debug: None,
        },
    ];
    module.events = vec![EventDecl {
        name: "Everything.Hit".into(),
        fields: vec![EventField::new("entity", Type::Entity)],
    }];
    module.subscriptions = [
        SubscriptionScope::Self_,
        SubscriptionScope::Global,
        SubscriptionScope::Class,
        SubscriptionScope::Component(1),
    ]
    .into_iter()
    .zip([
        EventRef::Name("Everything.Hit".into()),
        EventRef::Id(0xdead_beef),
        EventRef::Id(1),
        EventRef::Id(2),
    ])
    .map(|(scope, event)| Subscription {
        event,
        handler: 1,
        scope,
    })
    .collect();
    module.replicated = [ReplicateTo::Everyone, ReplicateTo::Owner]
        .map(|to| Replicated { variable: 0, to })
        .into();
    module.watched = vec![Watched {
        variable: 0,
        handler: 1,
    }];
    module.remote = [RunsOn::Server, RunsOn::Owner, RunsOn::Everyone]
        .map(|runs_on| Remote {
            function: 1,
            runs_on,
            reliable: true,
        })
        .into();
    module.unsaved = vec![1];
    module
}

#[test]
fn the_binary_form_changes_only_with_its_version() {
    let stored = stored(&format!("v{FORMAT_VERSION}.module.bin"));
    assert_eq!(Module::from_binary(&stored).unwrap(), everything());
    assert!(
        everything().to_binary() == stored,
        "the same module has other bytes: raise FORMAT_VERSION"
    );
}

#[test]
fn a_binary_module_of_another_version_says_so() {
    let mut older = stored(&format!("v{FORMAT_VERSION}.module.bin"));
    older[4..8].copy_from_slice(&(FORMAT_VERSION - 1).to_le_bytes());
    assert!(matches!(
        Module::decode(&older),
        Err(ModuleDecodeError::UnsupportedVersion { found, .. }) if found == FORMAT_VERSION - 1
    ));
}

#[test]
fn the_json_of_this_version_reads_back() {
    let stored = stored(&format!("v{FORMAT_VERSION}.module.json"));
    assert_eq!(Module::decode(&stored).unwrap(), everything());
}

/// `v7.module.json` is what the engine compiled from a Blueprint before version 8.
#[test]
fn a_module_an_earlier_build_compiled_still_loads() {
    let module = Module::decode(&stored("v7.module.json")).unwrap();
    assert_eq!(module.format_version, 7);
    assert!((MIN_FORMAT_VERSION..FORMAT_VERSION).contains(&module.format_version));
    let names: Vec<_> = module.functions.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["on_ctl", "on_fire", "on_reset"]);
    assert_eq!(module.variables.len(), 8);
    let instructions: usize = module.functions.iter().map(|f| f.code.len()).sum();
    assert_eq!(instructions, 120);
    assert!(module.functions.iter().all(|f| f.debug.is_some()));
    // Nothing was dropped on the way: what is written now says the same.
    let written: serde_json::Value = serde_json::from_str(&module.to_json().unwrap()).unwrap();
    let was: serde_json::Value = serde_json::from_slice(&stored("v7.module.json")).unwrap();
    assert_eq!(written, was);

    // It gets as far as its natives, which this crate does not have.
    let error = Program::link(Arc::new(module), &NativeRegistry::new())
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("std::append"), "{error}");
}

/// Writes the files that [`FORMAT_VERSION`] does not have yet. One that is there stays: it is
/// what a build of that version wrote.
#[test]
#[ignore = "writes into the repository; run it after raising FORMAT_VERSION"]
fn write_the_files_of_this_version() {
    let module = everything();
    for (kind, bytes) in [
        ("bin", module.to_binary()),
        ("json", module.to_json().unwrap().into_bytes()),
    ] {
        let file = file(&format!("v{FORMAT_VERSION}.module.{kind}"));
        if !file.exists() {
            std::fs::write(file, bytes).unwrap();
        }
    }
}
