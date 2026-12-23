//! A Blueprint calling a method of a component in the project's own code: the
//! packager does not link that code, so it compiles against the list the
//! project's game writes of it. A name neither side has still fails.
#![cfg(feature = "scripting")]

use pulsar_content::BuildProfile;
use pulsar_script_vm::{ManifestNative, NativeManifest, Param, Signature, Type};

const COMPONENT: &str = "PackageShipProbe";

fn native(name: &str, params: Vec<Type>, param_names: &[&str], ret: Type) -> ManifestNative {
    ManifestNative {
        name: format!("{COMPONENT}::{name}"),
        sig: Signature::new(params.into_iter().map(Param::new), ret),
        receiver: None,
        param_names: param_names.iter().map(|n| (*n).to_owned()).collect(),
        doc: String::new(),
        side_effect_free: false,
        deterministic: false,
        attrs: Vec::new(),
    }
}

/// What a game with `struct PackageShipProbe` and a `ping` method lists.
fn manifest() -> NativeManifest {
    NativeManifest {
        natives: vec![
            native(
                "of",
                vec![Type::Entity],
                &["entity"],
                Type::component(COMPONENT),
            ),
            native(
                "ping",
                vec![Type::component(COMPONENT)],
                &["self"],
                Type::Unit,
            ),
        ],
        components: vec![COMPONENT.into()],
        values: Vec::new(),
    }
}

/// `begin_play` calling `PackageShipProbe::<method>` on this object.
fn graph(method: &str) -> String {
    serde_json::json!({
        "format_version": 2,
        "main_graph": {
            "nodes": {
                "begin": {
                    "id": "begin",
                    "node_type": "begin_play",
                    "position": { "x": 0, "y": 0 },
                    "properties": {},
                    "inputs": [],
                    "outputs": [{
                        "id": "Body", "name": "Body", "pin_type": "Output",
                        "data_type": "Execution", "connected_to": ["c1"]
                    }]
                },
                "call": {
                    "id": "call",
                    "node_type": format!("comp_call::{COMPONENT}::{method}"),
                    "position": { "x": 200, "y": 0 },
                    "properties": {},
                    "inputs": [{
                        "id": "exec", "name": "exec", "pin_type": "Input",
                        "data_type": "Execution", "connected_to": ["c1"]
                    }],
                    "outputs": [{
                        "id": "exec_out", "name": "exec_out", "pin_type": "Output",
                        "data_type": "Execution", "connected_to": []
                    }]
                }
            },
            "connections": [{
                "id": "c1",
                "source_node": "begin",
                "source_pin": "Body",
                "target_node": "call",
                "target_pin": "exec",
                "connection_type": "Execution"
            }],
            "metadata": {
                "name": "EventGraph", "description": "", "version": "1",
                "created_at": "", "modified_at": ""
            }
        },
        "local_macros": [],
        "variables": []
    })
    .to_string()
}

fn project(method: &str) -> tempfile::TempDir {
    let project = tempfile::tempdir().unwrap();
    std::fs::write(
        project.path().join("Cargo.toml"),
        "[package]\nname = \"natives\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    let class = project.path().join("src/classes/Caller");
    std::fs::create_dir_all(&class).unwrap();
    std::fs::write(class.join("graph_save.json"), graph(method)).unwrap();
    project
}

fn errors(
    result: Result<pulsar_package::compile::CompileOutput, pulsar_package::PackageError>,
) -> String {
    match result {
        Err(pulsar_package::PackageError::Scripts(problems)) => problems
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
        other => panic!("script errors expected, got {other:?}"),
    }
}

#[test]
fn a_call_into_the_projects_code_compiles_against_what_its_game_lists() {
    let caller = project("ping");
    // Unknown to the packager alone (and no code here to build a game from).
    let alone = errors(pulsar_package::build_scripts(
        caller.path(),
        BuildProfile::Dev,
    ));
    assert!(
        alone.contains("ping` is not available to scripts"),
        "{alone}"
    );

    let output =
        pulsar_package::build_scripts_with_natives(caller.path(), BuildProfile::Dev, &manifest())
            .expect("the class compiles");
    // The plugins' classes are part of the project too (the default player
    // character), and sort before the project's own.
    let class = output
        .classes
        .iter()
        .find(|class| class.entry.name == "Caller")
        .expect("the project's class");
    let module = class.module.as_ref().expect("a module");
    assert!(
        module
            .imports
            .iter()
            .any(|import| import.name == format!("{COMPONENT}::ping")),
        "{:?}",
        module.imports
    );

    let misspelled = errors(pulsar_package::build_scripts_with_natives(
        project("pnig").path(),
        BuildProfile::Dev,
        &manifest(),
    ));
    assert!(
        misspelled.contains("pnig` is not available to scripts")
            && misspelled.contains("the project's code"),
        "{misspelled}"
    );
}
