//! End-to-end generated-project drift check.
//!
//! Generates a game project against this engine checkout
//! (`pulsar_project::sync`, with a class compiled to Rust) and `cargo check`s
//! it, and the entry package a desktop platform makes over its game library.
//! This is the full-fidelity guard behind the always-compiled probe in
//! `pulsar_game::export_probe` (built from `build.rs`): it catches anything
//! that probe cannot (the SDK mirror, the generated manifests and glue, the
//! class tree). A user's `src/` is checked by the Rust plugin's own test
//! (`plugins/vendor/rust/tests/game_code.rs`).
//!
//! It is `#[ignore]`d by default because the first run compiles the entire
//! engine dependency tree for the generated project (subsequent runs reuse
//! the same target directory). Run it explicitly:
//!
//! ```text
//! just ci-drift-check
//! ```

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use pulsar_project::{sync_with, EngineSdk, SyncOptions, SyncReport};
use pulsar_script_vm::{BinOp, Constant, Function, Instr, Module, Type, Variable};

/// A class folder holding this file is compiled to Rust.
const MARKER: &str = "drift_probe.marker";

struct ToRust;

impl pulsar_language::ScriptLanguage for ToRust {
    fn compile_target(&self, _class_dir: &Path) -> Result<Option<String>, String> {
        Ok(Some("rust".to_owned()))
    }
}

fn compiler() -> Arc<dyn pulsar_language::ScriptLanguage> {
    Arc::new(ToRust)
}

pulsar_plugins::inventory::submit! {
    pulsar_language::Language {
        origin: pulsar_plugins::engine_origin!(),
        id: "drift_probe",
        display_name: "Drift probe",
        file_extensions: &[],
        language_ids: &[],
        highlight_id: "",
        class_markers: &[MARKER],
        config_files: &[],
        compiler: Some(compiler),
        server: None,
    }
}

/// A class with one variable, `count`, that `tick` increments.
fn counter_class(name: &str) -> Module {
    let mut m = Module::new(name);
    m.variables = vec![Variable {
        name: "count".into(),
        ty: Type::Int,
        default: Some(Constant::Int(0)),
        id: None,
    }];
    m.constants = vec![Constant::Int(1)];
    m.functions.push(Function {
        name: "tick".into(),
        exported: true,
        params: vec![Type::Float],
        ret: Type::Unit,
        registers: vec![Type::Float, Type::Int, Type::Int],
        code: vec![
            Instr::LoadVar { dst: 1, var: 0 },
            Instr::Const { dst: 2, index: 0 },
            Instr::Binary {
                op: BinOp::Add,
                dst: 1,
                a: 1,
                b: 2,
            },
            Instr::StoreVar { var: 0, src: 1 },
            Instr::Return { value: None },
        ],
        debug: None,
    });
    m
}

/// The package a platform building a program makes over `project`'s game.
fn entry_package(project: &Path) -> pulsar_platforms::Preparation {
    use pulsar_platforms::entry::{prepare, standalone_main, Entry, EntryKind};
    prepare(
        &pulsar_platforms::TargetContext {
            platform: engine_state::build_config::TargetPlatform::host().expect("a known host"),
            project_root: project,
        },
        &Entry {
            platform: "drift",
            kind: EntryKind::Program,
            attributes: "",
            main: standalone_main,
        },
    )
    .expect("the entry package")
}

/// Generate `project` with the class `Counter` compiled to Rust.
fn generate_project(project: &Path) -> SyncReport {
    if !project.join("Pulsar.toml").exists() {
        std::fs::write(project.join("Pulsar.toml"), "").unwrap();
    }
    let class = project.join("Counter.class");
    std::fs::create_dir_all(&class).unwrap();
    std::fs::write(class.join(MARKER), "").unwrap();
    let (entry, store) = pulsar_class::ModuleStore::for_class_dir(&class).unwrap();
    let module = counter_class("Counter").to_json().unwrap();
    store
        .write(&entry, "drift_probe", String::new(), module.as_bytes())
        .unwrap();

    let engine = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let sdk = EngineSdk::at(&engine).expect("this checkout is an SDK");
    sync_with(project, &sdk, SyncOptions::default()).expect("the project generates")
}

/// Generate the full project and `cargo check` it against current pins.
#[test]
#[ignore = "heavy: cargo-checks a whole generated game project; run via `just ci-drift-check`"]
fn generated_project_compiles_against_current_pins() {
    let project = tempfile::tempdir().expect("temp project dir");
    let report = generate_project(project.path());
    assert!(report.problems.is_empty(), "{:?}", report.problems);

    let status = cargo_check(project.path(), &[])
        .unwrap_or_else(|e| panic!("failed to spawn cargo check: {e}"));
    assert!(
        status.success(),
        "a freshly generated project does not compile"
    );
    let manifest = entry_package(project.path()).manifest;
    let entry = cargo_check(
        project.path(),
        &["--manifest-path", manifest.to_str().expect("a UTF-8 path")],
    )
    .unwrap_or_else(|e| panic!("failed to spawn cargo check: {e}"));
    assert!(
        entry.success(),
        "the program made of the game does not compile"
    );
}

/// A project that disables plugins builds without them (Phase C step 2): its
/// Pulsar.toml turns off the voxel, lights, materials and meshes plugins,
/// the generated game links none of their crates, and it compiles.
#[test]
#[ignore = "heavy: cargo-checks a whole generated game project; run via `just ci-drift-check`"]
fn a_project_without_some_plugins_compiles_without_them() {
    let project = tempfile::tempdir().expect("temp project dir");
    std::fs::write(
        project.path().join("Pulsar.toml"),
        "[plugins]\n\"pulsar.voxel\" = false\n\"pulsar.lights\" = false\n\
         \"pulsar.materials\" = false\n\"pulsar.meshes\" = false\n",
    )
    .unwrap();
    generate_project(project.path());
    let manifest =
        std::fs::read_to_string(project.path().join(".pulsar/build/game/Cargo.toml")).unwrap();
    for absent in [
        "voxel_plugin",
        "lights_plugin",
        "materials_plugin",
        "meshes_plugin",
    ] {
        assert!(!manifest.contains(absent), "{absent} is linked");
    }
    assert!(
        manifest.contains("decals_plugin"),
        "the other plugins are linked"
    );

    let status = cargo_check(project.path(), &[])
        .unwrap_or_else(|e| panic!("failed to spawn cargo check: {e}"));
    assert!(
        status.success(),
        "a project without the voxel, lights, materials and meshes plugins does not compile"
    );
    // Nothing of theirs is in the game's dependency graph.
    let tree = Command::new(cargo_exe())
        .args(["tree", "-e", "normal", "--prefix", "none"])
        .current_dir(project.path())
        .output()
        .expect("cargo tree");
    let tree = String::from_utf8_lossy(&tree.stdout);
    for absent in [
        "voxel_plugin ",
        "lights_plugin ",
        "materials_plugin ",
        "meshes_plugin ",
        "voxel_component ",
        "lights_component ",
        "materials_component ",
        "meshes_component ",
    ] {
        assert!(
            !tree.contains(absent),
            "{absent}is in the game's dependency tree"
        );
    }
}

/// Run an exported class in a real generated project, in both Cargo
/// profiles. Class variables belong to each actor: two actors of one class
/// keep separate counters, in debug and in release (the old Rust export
/// shared them through thread-local statics).
#[test]
#[ignore = "heavy: builds and runs a generated game project in debug and release"]
fn exported_class_variables_are_per_actor_in_debug_and_release() {
    let project = tempfile::tempdir().expect("temp project dir");
    generate_project(project.path());

    let bin_dir = project.path().join(".pulsar/build/game/src/bin");
    std::fs::create_dir_all(&bin_dir).expect("create generated probe binary dir");
    std::fs::write(
        bin_dir.join("exported_counter.rs"),
        r#"
#[path = "../classes/mod.rs"]
mod classes;
use pulsar_game::lifecycle::{with_scratch_cx, NativeActor};
use pulsar_game::prelude::{Entity, World};
fn count(actor: &classes::counter::Counter) -> String {
    format!("{:?}", actor.variable("count"))
}
fn main() {
    let mut world = World::new();
    let mut first = classes::counter::Counter::default();
    let mut second = classes::counter::Counter::default();
    with_scratch_cx(|cx| {
        first.begin_play(Entity::DANGLING, &mut world, cx);
        second.begin_play(Entity::DANGLING, &mut world, cx);
        first.tick(Entity::DANGLING, &mut world, cx, 0.016);
        println!("after_first={}", count(&first));
        second.tick(Entity::DANGLING, &mut world, cx, 0.016);
        println!("second={}", count(&second));
        first.tick(Entity::DANGLING, &mut world, cx, 0.016);
        println!("after_first_again={}", count(&first));
        println!("second_again={}", count(&second));
    });
}
"#,
    )
    .expect("write generated runner");

    // The probe loads SceneDB and the profiler at run time, as a platform's
    // build does.
    let implementations = pulsar_platforms::entry::add_implementations(
        project.path(),
        &project.path().join(".pulsar/build/game/Cargo.toml"),
        engine_state::build_config::TargetPlatform::host().expect("a known host"),
    )
    .expect("the implementation libraries");

    for profile in ["debug", "release"] {
        let output = cargo_run_generated_probe(project.path(), &implementations, profile)
            .unwrap_or_else(|e| panic!("failed to launch generated {profile} probe: {e}"));
        assert!(
            output.status.success(),
            "generated {profile} probe failed:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        for expected in [
            "after_first=Some(1)",
            "second=Some(1)",
            "after_first_again=Some(2)",
            "second_again=Some(1)",
        ] {
            assert!(
                stdout.contains(expected),
                "missing {expected} in {profile} output:\n{stdout}"
            );
        }
        println!("exported {profile} variable trace:\n{stdout}");
    }
}

/// Where generated projects build: stable, so reruns are incremental, and
/// never the engine's own target directory. A generated project compiles the
/// engine from its mirror, and its shared libraries have the same file names
/// as the engine's: in one directory each overwrites the other's.
fn target_dir() -> PathBuf {
    Path::new(env!("CARGO_TARGET_TMPDIR")).join("generated-project")
}

/// Run `cargo check` inside `project_dir`.
fn cargo_check(project_dir: &Path, args: &[&str]) -> std::io::Result<std::process::ExitStatus> {
    let target_dir = target_dir();

    let mut cmd = Command::new(cargo_exe());
    cmd.arg("check")
        .args(args)
        .current_dir(project_dir)
        .env("CARGO_TARGET_DIR", target_dir)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    // Surface compiler errors on failure instead of swallowing them.
    let output = cmd.output()?;
    if !output.status.success() {
        eprintln!(
            "cargo check stdout:\n{}",
            String::from_utf8_lossy(&output.stdout)
        );
        eprintln!(
            "cargo check stderr:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(output.status)
}

/// Build the probe with the implementation libraries beside it, then run it.
/// (`cargo run` takes one package, and another selection would rebuild them
/// differently.)
fn cargo_run_generated_probe(
    project_dir: &Path,
    packages: &[String],
    profile: &str,
) -> std::io::Result<std::process::Output> {
    let target_dir = target_dir();
    let mut cmd = Command::new(cargo_exe());
    // `--lib` too: a `--bin` filter alone skips the implementation libraries.
    cmd.args(["build", "--lib", "--bin", "exported_counter"]);
    for package in packages {
        cmd.args(["--package", package]);
    }
    if profile == "release" {
        cmd.arg("--release");
    }
    let built = cmd
        .current_dir(project_dir)
        .env("CARGO_TARGET_DIR", &target_dir)
        .output()?;
    if !built.status.success() {
        return Ok(built);
    }
    let built_in = target_dir.join(profile);
    let probe = format!("exported_counter{}", std::env::consts::EXE_SUFFIX);
    Command::new(built_in.join(probe))
        .env(
            library_path_variable(),
            library_path(&built_in.join("deps"))?,
        )
        .current_dir(project_dir)
        .output()
}

fn library_path_variable() -> &'static str {
    if cfg!(windows) {
        "PATH"
    } else if cfg!(target_os = "macos") {
        "DYLD_FALLBACK_LIBRARY_PATH"
    } else {
        "LD_LIBRARY_PATH"
    }
}

/// The library search path `cargo run` would give the probe: its build's
/// libraries and the toolchain's (the standard library is shared).
fn library_path(deps: &Path) -> std::io::Result<std::ffi::OsString> {
    let sysroot = Command::new("rustc")
        .args(["--print", "sysroot"])
        .output()?;
    let sysroot = PathBuf::from(String::from_utf8_lossy(&sysroot.stdout).trim());
    let libraries = if cfg!(windows) { "bin" } else { "lib" };
    let mut folders = vec![deps.to_path_buf(), sysroot.join(libraries)];
    if let Some(current) = std::env::var_os(library_path_variable()) {
        folders.extend(std::env::split_paths(&current));
    }
    std::env::join_paths(folders).map_err(std::io::Error::other)
}

fn cargo_exe() -> std::path::PathBuf {
    std::env::var_os("CARGO")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("cargo"))
}
