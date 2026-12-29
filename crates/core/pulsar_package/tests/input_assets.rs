//! A game's own input actions and mapping, packaged and run from the pak alone.
//!
//! #2390: the cook ships the project's `.inputmap` the level names and the
//! `.inputaction` files the mapping and the classes' scripts name, so a pawn
//! class handling them loads and hears them from the pak alone. #2392: the pak
//! ships the project's trait index, so a packaged game checks project classes
//! against `pulsar.PlayerCharacter` as the editor does.
//!
//! The pawn is a placed object (`ProbePawn`), not a role: its hand-assembled
//! module (the format every language compiles to, as in `smoke.rs`) subscribes
//! to `input::IA_ProbeTap.started`. Before the fix the pak held no
//! `.inputaction` files, the action's events were never declared, and the
//! module failed to load ("no event `input::IA_ProbeTap.started` is declared
//! by the module or registered with the engine").
//!
//! `tests/fixtures/role_game` is the base project: its levels' roles and the
//! Gameplay plugin's character are untouched; the test adds the project's own
//! input assets, the pawn and the level naming them.

#![expect(clippy::disallowed_methods)]
#![cfg(feature = "scripting")]

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_events::gamma::{Channel, DynEvent, DynValue};
use pulsar_game::standalone::{self, HeadlessHooks, HeadlessReport, HEADLESS_STEP};
use pulsar_game::tick::TickLoop;
use pulsar_package::{package, PackageOptions};
use pulsar_script_vm::{
    BinOp, Constant, EventRef, Function, Instr, Module, Subscription, SubscriptionScope, Type,
    Variable,
};

/// Standalone sessions and the plugin activation are process-wide: one at a time.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/role_game")
}

// The test input assets' ids, and the pawn class's.
const PROBE_TAP_ACTION: &str = "7a1c9e02-4b6d-4f83-9c21-5d0e7a3b8c41";
const GAME_MAP: &str = "9b2d0f13-5c7e-4a94-ad32-6e1f8b4c9d52";
const PROBE_PAWN: &str = "3e8b5f71-9a2c-4d63-b4e8-0f6a2c9d7e35";

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// The project's own action and mapping, in the formats the editor writes.
fn write_project_input_files(project: &Path) {
    let input = project.join("input");
    std::fs::create_dir_all(&input).unwrap();
    std::fs::write(
        input.join("IA_ProbeTap.inputaction"),
        serde_json::to_string_pretty(&serde_json::json!({
            "id": PROBE_TAP_ACTION,
            "identifier": "IA_ProbeTap",
            "description": "A project action: the pawn counts its taps.",
            "value_type": "bool",
            "consume_input": true,
            "trigger_when_paused": false,
            "actuation_threshold": 0.5,
            "triggers": [{ "type": "pressed" }],
            "modifiers": [],
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        input.join("Game.inputmap"),
        serde_json::to_string_pretty(&serde_json::json!({
            "id": GAME_MAP,
            "description": "The project's mapping: KeyT taps the probe action.",
            "priority": 0,
            "categories": [{
                "id": 1,
                "name": "Probe",
                "entries": [{
                    "id": 1,
                    "key": "Keyboard.KeyT",
                    "action": { "id": PROBE_TAP_ACTION, "hint": "input/IA_ProbeTap.inputaction" },
                    "enabled": true,
                    "triggers": [],
                    "modifiers": [],
                }],
            }],
        }))
        .unwrap(),
    )
    .unwrap();
}

/// The pawn class: it hears `input::IA_ProbeTap.started` and counts the taps.
fn probe_pawn_module() -> Module {
    let mut m = Module::new("ProbePawn");
    m.variables = vec![Variable {
        name: "taps".into(),
        ty: Type::Int,
        default: Some(Constant::Int(0)),
        id: None,
    }];
    m.constants = vec![Constant::Int(1)];
    m.functions.push(Function {
        name: "on_tap".into(),
        exported: false,
        params: vec![],
        ret: Type::Unit,
        registers: vec![Type::Int, Type::Int],
        code: vec![
            Instr::LoadVar { dst: 0, var: 0 },
            Instr::Const { dst: 1, index: 0 },
            Instr::Binary {
                op: BinOp::Add,
                dst: 0,
                a: 0,
                b: 1,
            },
            Instr::StoreVar { var: 0, src: 0 },
            Instr::Return { value: None },
        ],
        debug: None,
    });
    m.subscriptions = vec![Subscription {
        event: EventRef::Name("input::IA_ProbeTap.started".into()),
        handler: 0,
        scope: SubscriptionScope::Global,
    }];
    m
}

/// The pawn class's folder, and its module in the project's store, as a
/// language compiling the class would write it (the smoke test's pattern: no
/// Blueprint graph, the hand-assembled module is the class's script).
fn install_probe_pawn(project: &Path) {
    let dir = project.join("src/classes/ProbePawn");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("class.json"),
        format!("{{ \"class_id\": \"{PROBE_PAWN}\" }}"),
    )
    .unwrap();
    let (entry, store) = pulsar_class::ModuleStore::for_class_dir(&dir).unwrap();
    store
        .write(
            &entry,
            "test",
            String::new(),
            probe_pawn_module().to_json().unwrap().as_bytes(),
        )
        .unwrap();
}

/// The level names the project's mapping and holds the pawn that hears the
/// project's action.
fn level_naming_the_project_input(project: &Path) {
    let level = project.join("scene/default.level");
    let mut json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&level).unwrap()).unwrap();
    json["world_settings"]["player_input_mapping"] = serde_json::json!("input/Game.inputmap");
    json["objects"] = serde_json::json!([
        {
            "id": "pawn",
            "name": "ProbePawn",
            "object_type": "Empty",
            "transform": { "position": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0] },
            "visible": true,
            "parent": null,
            "children": [],
            "scene_path": "ProbePawn",
            "props": {},
            "component_instances": [
                { "index": 0, "class_name": "ClassInstance", "data": { "class": "", "class_name": "ProbePawn" } }
            ],
        }
    ]);
    std::fs::write(&level, serde_json::to_vec_pretty(&json).unwrap()).unwrap();
}

fn run(content: &Path, frames: u64) -> HeadlessReport {
    let content = ContentRoot::open(content).unwrap();
    content.install();
    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    // What the generated `engine_main::setup()` does.
    game.enable_project_scripting().expect("scripting starts");
    let hooks = HeadlessHooks {
        after_load: None,
        after_tick: Some(Box::new(|game: &mut TickLoop, tick: u64| {
            // The pawn's script starts with the level; the action's event
            // fires once, on the global channel the pawn's subscription is on.
            if tick == 6 {
                let id = game
                    .events
                    .descriptor_by_name("input::IA_ProbeTap.started")
                    .expect("the project's action events are declared")
                    .id;
                game.events
                    .publish_dyn(
                        Channel::Global,
                        DynEvent::new(
                            id,
                            vec![
                                DynValue::U64(0),
                                DynValue::F64(1.0),
                                DynValue::F64(0.0),
                                DynValue::F64(0.0),
                                DynValue::F64(0.0),
                                DynValue::F64(0.0),
                                DynValue::F64(0.0),
                            ],
                        ),
                    )
                    .expect("the input event publishes");
            }
        })),
    };
    standalone::run_headless_with(&mut game, &content, frames, hooks)
        .expect("the headless run completes")
}

#[test]
fn the_projects_input_assets_ship_and_the_pawn_hears_them_from_the_pak() {
    let _guard = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
    let project = tempfile::tempdir().unwrap();
    copy_dir(&fixture(), project.path());
    write_project_input_files(project.path());
    install_probe_pawn(project.path());
    level_naming_the_project_input(project.path());

    let out = tempfile::tempdir().unwrap();
    let mut options = PackageOptions::new(project.path(), out.path());
    options.skip_build = true;
    let packaged = package(&options).unwrap_or_else(|e| panic!("packaging failed: {e}"));
    assert!(packaged.warnings.is_empty(), "{:#?}", packaged.warnings);

    // The project's input assets ship...
    assert!(
        packaged.files.contains_key("input/Game.inputmap"),
        "the level's mapping ships: {:?}",
        packaged.files.keys().collect::<Vec<_>>()
    );
    assert!(
        packaged.files.contains_key("input/IA_ProbeTap.inputaction"),
        "the mapping's action ships"
    );
    // ...and so does the project's trait index (#2392): a packaged game
    // checks its classes against it.
    assert!(
        packaged.files.contains_key(".pulsar/trait_index.json"),
        "the trait index ships"
    );

    let key = pulsar_content::ContentKey::load_or_create(project.path()).unwrap();
    let pak = pulsar_content::PakSet::open(&out.path().join("Content"), key).unwrap();
    let registry =
        pulsar_content::AssetRegistry::from_json(&pak.read("Pulsar/asset_registry.json").unwrap())
            .unwrap();
    assert!(
        registry.get("input/Game.inputmap").is_some(),
        "the mapping has an asset record"
    );
    assert!(
        registry.get("input/IA_ProbeTap.inputaction").is_some(),
        "the action has an asset record"
    );
    // The shipped trait index knows the project's own classes.
    let index: serde_json::Value =
        serde_json::from_slice(&pak.read(".pulsar/trait_index.json").unwrap()).unwrap();
    let implementers = index["implementers"].as_array().unwrap();
    assert!(
        implementers.iter().any(|entry| {
            entry["binding"]["kind"].as_str() == Some("script_class")
                && entry["binding"]["dir"]
                    .as_str()
                    .is_some_and(|dir| dir.ends_with("RoleProbeMode.class"))
        }),
        "the project's role classes are in the shipped index: {index}"
    );

    // Run the game from the pak alone, nothing loose beside it.
    pulsar_content::install_content_key(key);
    let report = run(&out.path().join("Content"), 24);
    assert!(
        report.problems.is_empty() && report.scripts.script_errors == 0,
        "the scripts ran clean: {:?}",
        report.problems
    );
    let pawn = report
        .instance_of("ProbePawn")
        .expect("the pawn's script loads from the pak alone");
    assert_eq!(
        pawn.variables.get("taps").and_then(|v| v.as_i64()),
        Some(1),
        "the pawn heard the project's action: {pawn:?}"
    );
    // The level's roles are untouched by all of this.
    assert!(
        report.instance_of("RoleProbeMode").is_some(),
        "the roles still spawn: {:?}",
        report.instances
    );
}
