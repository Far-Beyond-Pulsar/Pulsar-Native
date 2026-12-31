//! Binary module encoding: round trips against JSON and header
//! checks.

use proptest::prelude::*;
use pulsar_script_vm::{
    BinOp, Constant, DebugInfo, EventDecl, EventField, EventRef, Function, Import, Instr, Module,
    ModuleDecodeError, Param, Signature, SourceLoc, Subscription, SubscriptionScope, Type, UnOp,
    Variable, BINARY_MAGIC, FORMAT_VERSION,
};

/// A module using every part of the format.
fn everything() -> Module {
    let mut module = Module::new("Everything");
    module.constants = vec![
        Constant::Bool(true),
        Constant::Int(i64::MIN),
        Constant::Float(-0.25),
        Constant::Float(f64::MAX),
        Constant::Str("héllo \"world\"".into()),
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
            id: None,
        },
        Variable {
            name: "target".into(),
            ty: Type::Entity,
            default: None,
            id: None,
        },
        Variable {
            name: "__slot:abc".into(),
            ty: Type::component("Health"),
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
    module.functions = vec![
        Function {
            name: "begin_play".into(),
            exported: true,
            params: vec![],
            ret: Type::Unit,
            registers: vec![Type::Int, Type::Float, Type::Str, Type::Bool, Type::Entity],
            code: vec![
                Instr::Const { dst: 0, index: 1 },
                Instr::Move { dst: 1, src: 1 },
                Instr::Unary {
                    op: UnOp::IntToFloat,
                    dst: 1,
                    src: 0,
                },
                Instr::Binary {
                    op: BinOp::Mul,
                    dst: 0,
                    a: 0,
                    b: 0,
                },
                Instr::Branch {
                    cond: 3,
                    then: 5,
                    otherwise: 6,
                },
                Instr::Jump { target: 6 },
                Instr::CallNative {
                    import: 0,
                    args: vec![1, 1],
                    dst: Some(1),
                },
                Instr::Call {
                    func: 1,
                    args: vec![],
                    dst: None,
                },
                Instr::LoadVar { dst: 1, var: 0 },
                Instr::StoreVar { var: 0, src: 1 },
                Instr::SelfEntity { dst: 4 },
                Instr::Now { dst: 1 },
                Instr::Wait { seconds: 1 },
                Instr::Return { value: None },
            ],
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
        fields: vec![
            EventField::new("entity", Type::Entity),
            EventField::new("damage", Type::Float),
        ],
    }];
    module.subscriptions = vec![
        Subscription {
            event: EventRef::Name("Everything.Hit".into()),
            handler: 1,
            scope: SubscriptionScope::Self_,
        },
        Subscription {
            event: EventRef::Id(0xdead_beef),
            handler: 1,
            scope: SubscriptionScope::Class,
        },
    ];
    module
}

#[test]
fn binary_round_trips_and_matches_json() {
    let module = everything();
    let binary = module.to_binary();
    assert!(binary.starts_with(&BINARY_MAGIC));
    assert_eq!(&binary[4..8], &FORMAT_VERSION.to_le_bytes());
    assert_eq!(Module::from_binary(&binary).unwrap(), module);

    // JSON -> binary -> JSON is lossless, and `decode` tells them apart.
    let json = module.to_json().unwrap();
    let from_json = Module::decode(json.as_bytes()).unwrap();
    let from_binary = Module::decode(&from_json.to_binary()).unwrap();
    assert_eq!(from_binary, from_json);
    assert_eq!(from_binary.to_json().unwrap(), json);
    assert!(
        binary.len() < json.len() / 2,
        "binary {} vs json {}",
        binary.len(),
        json.len()
    );
}

/// Any type, nested a few levels.
fn any_type() -> impl Strategy<Value = Type> {
    let leaf = prop_oneof![
        Just(Type::Unit),
        Just(Type::Bool),
        Just(Type::Int),
        Just(Type::Float),
        Just(Type::Str),
        Just(Type::Entity),
        ".{0,8}".prop_map(Type::component),
        ".{0,8}".prop_map(Type::object),
    ];
    leaf.prop_recursive(3, 16, 4, |inner| {
        prop_oneof![
            inner.clone().prop_map(Type::list),
            (inner.clone(), inner.clone()).prop_map(|(k, v)| Type::map(k, v)),
            prop::collection::vec(inner, 0..4).prop_map(Type::Tuple),
        ]
    })
}

/// Any constant. A list's items need not match its element type: the format
/// stores what it is given, and the verifier refuses it later.
fn any_constant() -> impl Strategy<Value = Constant> {
    // No NaN or infinity: JSON cannot hold them.
    let float = prop::num::f64::NORMAL | prop::num::f64::ZERO | prop::num::f64::SUBNORMAL;
    let leaf = prop_oneof![
        any::<bool>().prop_map(Constant::Bool),
        any::<i64>().prop_map(Constant::Int),
        float.prop_map(Constant::Float),
        ".{0,12}".prop_map(Constant::Str),
        (".{0,8}", ".{0,12}").prop_map(|(ty, json)| Constant::Value { ty, json }),
    ];
    leaf.prop_recursive(3, 16, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Constant::Tuple),
            (any_type(), prop::collection::vec(inner.clone(), 0..4))
                .prop_map(|(element, items)| Constant::List { element, items }),
            (
                any_type(),
                any_type(),
                prop::collection::vec((inner.clone(), inner), 0..3)
            )
                .prop_map(|(key, value, entries)| Constant::Map {
                    key,
                    value,
                    entries
                }),
        ]
    })
}

fn any_instr() -> impl Strategy<Value = Instr> {
    prop_oneof![
        any::<(u16, u32)>().prop_map(|(dst, index)| Instr::Const { dst, index }),
        any::<(u16, u16, u16)>().prop_map(|(dst, a, b)| Instr::Binary {
            op: BinOp::Add,
            dst,
            a,
            b
        }),
        (
            any::<u32>(),
            prop::collection::vec(any::<u16>(), 0..4),
            any::<Option<u16>>()
        )
            .prop_map(|(func, args, dst)| Instr::Call { func, args, dst }),
        any::<(u16, u32, u32)>().prop_map(|(cond, then, otherwise)| Instr::Branch {
            cond,
            then,
            otherwise
        }),
        any::<Option<u16>>().prop_map(|value| Instr::Return { value }),
    ]
}

fn any_function() -> impl Strategy<Value = Function> {
    (
        ".{0,8}",
        any::<bool>(),
        prop::collection::vec(any_type(), 0..3),
        any_type(),
        prop::collection::vec(any_type(), 0..5),
        prop::collection::vec(any_instr(), 0..10),
        prop::option::of(".{0,8}"),
    )
        .prop_map(
            |(name, exported, params, ret, registers, code, node)| Function {
                name,
                exported,
                params,
                ret,
                registers,
                code,
                debug: node.map(|node| {
                    let mut debug = DebugInfo::default();
                    debug.record(0, &SourceLoc::node("g", node));
                    debug
                }),
            },
        )
}

fn any_module() -> impl Strategy<Value = Module> {
    (
        ".{0,12}",
        prop::collection::vec(any_constant(), 0..5),
        prop::collection::vec(any_function(), 0..4),
    )
        .prop_map(|(name, constants, functions)| {
            let mut module = Module::new(name);
            module.constants = constants;
            module.functions = functions;
            module
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn any_module_survives_binary_and_json(module in any_module()) {
        prop_assert_eq!(&Module::decode(&module.to_binary()).unwrap(), &module);
        // Binary is exact. JSON float parsing may round the last digit, so
        // the JSON leg compares against the JSON-parsed module.
        let from_json = Module::from_json(&module.to_json().unwrap()).unwrap();
        let decoded = Module::decode(&from_json.to_binary()).unwrap();
        prop_assert_eq!(&decoded, &from_json);
        prop_assert_eq!(decoded.to_json().unwrap(), from_json.to_json().unwrap());
    }

    /// Reading bytes that are no module is an error, never a crash.
    #[test]
    fn random_bytes_are_errors(bytes in prop::collection::vec(any::<u8>(), 0..256)) {
        prop_assert!(Module::decode(&bytes).is_err());
        let mut with_header = BINARY_MAGIC.to_vec();
        with_header.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
        with_header.extend_from_slice(&bytes);
        // Some bodies are valid modules: only a crash would be wrong.
        let _ = Module::decode(&with_header);
    }

    /// A damaged module may still read as some module, but never crashes.
    #[test]
    fn damaged_modules_never_crash(
        module in any_module(),
        damage in prop::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 1..8),
        keep in any::<prop::sample::Index>(),
    ) {
        let mut bytes = module.to_binary();
        for (at, byte) in damage {
            let at = at.index(bytes.len());
            bytes[at] = byte;
        }
        let _ = Module::decode(&bytes);
        let _ = Module::decode(&bytes[..keep.index(bytes.len())]);
    }
}

#[test]
fn bad_binary_modules_are_errors() {
    let binary = everything().to_binary();
    assert!(matches!(
        Module::from_binary(&binary[..6]),
        Err(ModuleDecodeError::Truncated)
    ));

    let mut other_version = binary.clone();
    other_version[4..8].copy_from_slice(&(FORMAT_VERSION + 1).to_le_bytes());
    assert!(matches!(
        Module::decode(&other_version),
        Err(ModuleDecodeError::UnsupportedVersion { found, expected }) if found == FORMAT_VERSION + 1 && expected == FORMAT_VERSION
    ));

    let mut trailing = binary.clone();
    trailing.push(0);
    assert!(matches!(
        Module::decode(&trailing),
        Err(ModuleDecodeError::Corrupt(_))
    ));
    assert!(matches!(
        Module::decode(&binary[..binary.len() - 3]),
        Err(ModuleDecodeError::Corrupt(_))
    ));
    assert!(matches!(
        Module::decode(b"{ not json"),
        Err(ModuleDecodeError::Json(_))
    ));
}

/// The binary header, then the start of a module body up to and including
/// `Module::name`'s length prefix: `format_version` (a one-byte varint),
/// then the length as bincode's u64 varint marker (`253`) and value.
fn module_prefix_claiming_name_len(len: u64) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&BINARY_MAGIC);
    bytes.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    bytes.push(FORMAT_VERSION as u8);
    bytes.push(253);
    bytes.extend_from_slice(&len.to_le_bytes());
    bytes
}

/// A length claim far past the input is refused before anything is
/// allocated for it: a hostile module must not make the engine reserve
/// gigabytes (or abort) on load.
#[test]
fn huge_length_claims_are_errors_not_allocations() {
    let bytes = module_prefix_claiming_name_len(1 << 40);
    assert!(matches!(
        Module::from_binary(&bytes),
        Err(ModuleDecodeError::Corrupt(_))
    ));
}

/// Types nest (`list<list<..>>`), and decoding one recurses per level: a
/// module claiming a million levels is corrupt, not a stack overflow.
#[test]
fn deeply_nested_types_are_errors_not_stack_overflows() {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&BINARY_MAGIC);
    bytes.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    bytes.push(FORMAT_VERSION as u8); // format_version
    bytes.push(0); // name: ""
    bytes.push(0); // constants: none
    bytes.push(0); // imports: none
    bytes.push(1); // variables: one
    bytes.push(0); // its name: ""
                   // Its type: `list<list<list<..` a million levels deep, never closed
                   // (8 is `Type::List`'s variant index).
    bytes.extend(std::iter::repeat_n(8u8, 1 << 20));
    assert!(matches!(
        Module::from_binary(&bytes),
        Err(ModuleDecodeError::Corrupt(_))
    ));
}

/// The hand-written `Type` decoder reads exactly what the derived encoder
/// writes, for every variant and nesting.
#[test]
fn nested_types_round_trip() {
    let nested = Type::map(
        Type::Str,
        Type::list(Type::Tuple(vec![
            Type::Int,
            Type::Unit,
            Type::Bool,
            Type::Float,
            Type::Entity,
            Type::component("Health"),
            Type::object("Vec3"),
            Type::list(Type::map(Type::Int, Type::Tuple(vec![]))),
        ])),
    );
    let mut module = Module::new("Nested");
    module.variables = vec![Variable {
        name: "table".into(),
        ty: nested,
        default: None,
        id: None,
    }];
    assert_eq!(Module::from_binary(&module.to_binary()).unwrap(), module);
}

#[test]
fn a_tuple_constant_round_trips_and_is_bounded() {
    let mut module = Module::new("Tuples");
    module.constants.push(Constant::Tuple(vec![
        Constant::Int(3),
        Constant::Tuple(vec![Constant::Str("a".into()), Constant::Bool(true)]),
    ]));
    let binary = module.to_binary();
    assert_eq!(Module::from_binary(&binary).unwrap(), module);
    let json = module.to_json().unwrap();
    assert_eq!(Module::decode(json.as_bytes()).unwrap(), module);

    let mut deep = Constant::Int(0);
    for _ in 0..64 {
        deep = Constant::Tuple(vec![deep]);
    }
    let mut module = Module::new("Deep");
    module.constants.push(deep);
    assert!(Module::from_binary(&module.to_binary()).is_err());
}

#[test]
fn list_and_map_constants_round_trip_and_are_checked() {
    let list = Constant::List {
        element: Type::Int,
        items: vec![Constant::Int(1), Constant::Int(2)],
    };
    let mut module = Module::new("Containers");
    module.constants.push(Constant::Map {
        key: Type::Str,
        value: Type::list(Type::Int),
        entries: vec![(Constant::Str("a".into()), list)],
    });
    let binary = module.to_binary();
    assert_eq!(Module::from_binary(&binary).unwrap(), module);
    let json = module.to_json().unwrap();
    assert_eq!(Module::decode(json.as_bytes()).unwrap(), module);

    let mut wrong = Module::new("Wrong");
    wrong.constants.push(Constant::List {
        element: Type::Int,
        items: vec![Constant::Bool(true)],
    });
    assert!(pulsar_script_vm::verify::verify(&wrong).is_err());
}
