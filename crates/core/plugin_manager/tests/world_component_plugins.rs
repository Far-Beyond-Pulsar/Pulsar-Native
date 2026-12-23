//! Plugin component classes as World components.
//!
//! A plugin library links its own static copy of the engine's world crates,
//! so its classes register into registries the editor never reads and its
//! component ids come from its own table. Attached to the editor's world
//! runtime at load, its copy shares the editor's process-wide world state
//! (component ids, counters, registries), as every copy of gpui shares
//! gpui's runtime, and its classes are live components of the editor's
//! `World`.
//!
//! The host and the plugin are fixtures (`tests/fixtures/world_plugins`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;

fn cargo() -> String {
    std::env::var("CARGO").unwrap_or_else(|_| "cargo".into())
}

/// The implementation libraries the engine's API dylibs load at run time.
/// Nothing depends on them, so every build names them; naming them in each
/// also keeps the package selection, and so the shared libraries, the same.
const IMPLEMENTATION_LIBRARIES: [&str; 2] = ["scenedb_impl", "profiling_impl"];

/// The features the fixtures turn on in SceneDB's API (the workspace dependency
/// asks for `gpu`), which its implementation has to be built with too. The
/// inner build takes no features from the outer test run.
const IMPLEMENTATION_FEATURES: [&str; 1] = ["scenedb_impl/gpu"];

/// `cargo build` the fixture packages into `target`; returns `target/debug`.
fn build(target: &str, packages: &[&str], features: &[&str]) -> PathBuf {
    let target = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(target);
    let mut command = Command::new(cargo());
    command.args(["build", "--quiet"]);
    for package in packages.iter().chain(&IMPLEMENTATION_LIBRARIES) {
        command.args(["-p", package]);
    }
    let features = [&IMPLEMENTATION_FEATURES[..], features].concat();
    command.args(["--features", &features.join(",")]);
    let status = command
        .arg("--target-dir")
        .arg(&target)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .status()
        .expect("running cargo");
    assert!(status.success(), "building {packages:?} failed");
    target.join("debug")
}

/// The host and the plugin, built together in one cargo invocation, as the
/// editor and its vendored plugins are.
fn built_together() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        build(
            "world-plugins",
            &["world_plugin_host", "world_static_plugin"],
            &[],
        )
    })
}

/// The plugin built on its own, in another cargo invocation and target
/// directory.
fn built_separately() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| build("world-plugins-separate", &["world_static_plugin"], &[]))
}

/// The plugin built with engine crate features the host does not have.
fn built_with_other_features() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        build(
            "world-plugins-other-features",
            &["world_static_plugin"],
            &["world_static_plugin/separate-build"],
        )
    })
}

/// Run the host on the plugin library in `plugin_dir` in `mode`.
fn run_host(plugin_dir: &Path, mode: &str) -> Output {
    let host = built_together().join(format!("world_plugin_host{}", std::env::consts::EXE_SUFFIX));
    let library = plugin_dir.join(libloading::library_filename("world_static_plugin"));
    let mut command = Command::new(host);
    // `cargo test` puts this test's own build on the loader's path, which on
    // Linux wins over the libraries beside the host: a test run of other
    // packages has shared libraries of the same names and other contents.
    #[cfg(target_os = "linux")]
    {
        let inherited = std::env::var_os("LD_LIBRARY_PATH").unwrap_or_default();
        let paths = std::iter::once(built_together().to_path_buf())
            .chain(std::env::split_paths(&inherited));
        command.env("LD_LIBRARY_PATH", std::env::join_paths(paths).unwrap());
    }
    command
        .arg(&library)
        .arg(mode)
        .output()
        .expect("running the host")
}

/// [`run_host`]'s `key=value` report.
fn host_report(plugin_dir: &Path, mode: &str) -> HashMap<String, String> {
    let output = run_host(plugin_dir, mode);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "host failed ({mode}):\n{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    stdout
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

/// The issue: a plugin with its own static copy of the world registry
/// registers its class into its own registry; the host never sees it, so
/// the class cannot be a component of the host's World. Reflection is a
/// shared library, so its registrations reach the host as the library loads.
#[test]
fn a_statically_linked_plugin_cannot_register_world_components() {
    let report = host_report(built_together(), "");
    assert_eq!(report["plugin_sees_class"], "true", "{report:?}");
    assert_eq!(report["host_sees_class"], "false", "{report:?}");
    assert_eq!(report["host_reflects_class"], "true", "{report:?}");
    assert_eq!(report["same_component_id"], "false", "{report:?}");
}

/// The fix: attached to the host's world runtime, the plugin's class is in
/// the host's registry with the host's component id, and a live component
/// of the host's World: created, written through reflection, read back and
/// journaled like a built-in class.
#[test]
fn a_plugin_attached_to_the_world_runtime_registers_live_world_components() {
    let report = host_report(built_together(), "attach");
    assert_eq!(report["attached"], "true", "{report:?}");
    assert_eq!(report["plugin_sees_class"], "true", "{report:?}");
    assert_eq!(report["host_sees_class"], "true", "{report:?}");
    assert_eq!(report["host_reflects_class"], "true", "{report:?}");
    assert_eq!(report["same_component_id"], "true", "{report:?}");
    assert_eq!(report["live_charge"], "Some(7.5)", "{report:?}");
    assert_eq!(report["journal_changes"], "1", "{report:?}");
    assert_eq!(report["reloaded_charge"], "Some(3.25)", "{report:?}");
}

/// A plugin built in another cargo invocation, with the same engine
/// features, shares the host's shared libraries and the runtime the same way.
#[test]
fn a_plugin_built_separately_shares_the_world_runtime() {
    let report = host_report(built_separately(), "attach");
    assert_eq!(
        report["same_engine_type_ids"], "true",
        "one engine, one set of shared libraries: {report:?}"
    );
    assert_eq!(report["attached"], "true", "{report:?}");
    assert_eq!(report["host_sees_class"], "true", "{report:?}");
    assert_eq!(report["host_reflects_class"], "true", "{report:?}");
    assert_eq!(report["same_component_id"], "true", "{report:?}");
    assert_eq!(report["live_charge"], "Some(7.5)", "{report:?}");
    assert_eq!(report["journal_changes"], "1", "{report:?}");
    assert_eq!(report["reloaded_charge"], "Some(3.25)", "{report:?}");
}

/// A plugin whose world runtime has another ABI refuses to attach rather
/// than misread it, and registers no world component in the host.
#[test]
fn a_plugin_refuses_a_world_runtime_of_another_abi() {
    let report = host_report(built_together(), "attach-bad-abi");
    assert_eq!(report["attached"], "false", "{report:?}");
    assert_eq!(report["host_sees_class"], "false", "{report:?}");
    // Reflection is a shared library: it has the entry from the load.
    assert_eq!(report["host_reflects_class"], "true", "{report:?}");
}

/// The plugin's root build runs in the
/// library's copy and crosses the boundary as data; the host installs its
/// descriptor and takes its registrations as its own types (their layout
/// fingerprints agree), so the class the build registered is the host's.
#[test]
fn a_library_registers_through_its_root_build() {
    let report = host_report(built_together(), "import");
    assert_eq!(report["attached"], "true", "{report:?}");
    assert_eq!(report["imported"], "test.library_plugin", "{report:?}");
    assert_eq!(report["refused"], "0", "{report:?}");
    assert_eq!(report["installed_library"], "true", "{report:?}");
    assert_eq!(report["host_sees_library_class"], "true", "{report:?}");
    assert_eq!(report["host_sees_library_companion"], "true", "{report:?}");
}

/// Built on its own, the library's registration types have the host's
/// layouts: imported the same way.
#[test]
fn a_library_built_separately_registers_through_its_root_build() {
    let report = host_report(built_separately(), "import");
    assert_eq!(report["refused"], "0", "{report:?}");
    assert_eq!(report["host_sees_library_class"], "true", "{report:?}");
    assert_eq!(report["host_sees_library_companion"], "true", "{report:?}");
}

/// A plugin built with other engine crate features names symbols the host's
/// shared libraries do not have: the operating system refuses to load it, so
/// none of it runs in the host.
#[test]
fn a_plugin_built_with_other_engine_features_does_not_load() {
    let output = run_host(built_with_other_features(), "attach");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("loading "), "{stderr}");
}
