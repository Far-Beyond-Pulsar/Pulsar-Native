//! A project's dedicated server, generated from this engine checkout with every
//! plugin a project has: nothing it is built from draws, opens a window or plays
//! sound, and it compiles. That it also runs is `plugins/installed`'s to test
//! (`tests/integration/server_build.rs`).
//!
//! ```text
//! cargo test -p pulsar_project --test integration server_build:: -- --include-ignored
//! ```

use std::collections::BTreeSet;
use std::path::Path;

use crate::common::{cargo, write};
use pulsar_project::{sync_with, EngineSdk, SyncOptions};

/// What a server must not be built from. Crates of the renderer that only hold
/// data a component keeps (`helio-mats`, a pass's row defaults) are not here:
/// they need no GPU.
const CLIENT_CRATES: &[&str] = &[
    "ash",
    "cpal",
    "gpui-ce",
    "helio",
    "helio-core",
    "helio-feature-api",
    "naga",
    "openxr",
    "rodio",
    "wgpu",
    "wgpu-core",
    "wgpu-hal",
    "winit",
];

/// The game package generated in `project` from this checkout.
fn generate(project: &Path) -> String {
    write(&project.join("Pulsar.toml"), "");
    let engine = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let sdk = EngineSdk::at(&engine).expect("this checkout is an SDK");
    let report = sync_with(project, &sdk, SyncOptions::default()).expect("the project syncs");
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    report.package
}

/// The names of the crates the game `package` is built from, with `features`.
fn graph(project: &Path, package: &str, features: &[&str]) -> BTreeSet<String> {
    let output = cargo()
        .current_dir(project)
        .args(["tree", "-p", package, "-e", "normal", "--prefix", "none"])
        .args(["--format", "{p}"])
        .args(features)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "cargo tree -p {package}:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .filter_map(|line| line.split(' ').next())
        .map(str::to_owned)
        .collect()
}

#[test]
fn a_projects_server_has_nothing_that_draws() {
    let project = tempfile::tempdir().unwrap();
    let package = generate(project.path());

    let game = graph(project.path(), &package, &[]);
    let server = graph(project.path(), &package, &["--no-default-features"]);
    assert!(server.contains("pulsar_game"));
    assert!(server.iter().any(|name| name.ends_with("_plugin")));
    assert!(game.contains("wgpu") && game.contains("winit"));
    let client: Vec<&str> = CLIENT_CRATES
        .iter()
        .copied()
        .filter(|name| server.contains(*name))
        .collect();
    assert!(
        client.is_empty(),
        "the server is built from {client:?}: `cargo tree --no-default-features -p <game> -i \
         <crate>` in a generated project shows what brings each in"
    );
}

/// A plugin's own build has what draws, so only a server's shows a line that
/// uses it and does not say so.
#[test]
#[ignore = "heavy: cargo-checks a generated project's server against the real engine"]
fn a_projects_server_compiles() {
    let project = tempfile::tempdir().unwrap();
    let package = generate(project.path());
    // The same folder in every run, so that only the first one is cold.
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or_else(
        || Path::new(env!("CARGO_TARGET_TMPDIR")).join("server"),
        Into::into,
    );
    let checked = cargo()
        .current_dir(project.path())
        .args([
            "check",
            "-p",
            &package,
            "--no-default-features",
            "--keep-going",
        ])
        .env("CARGO_TARGET_DIR", target)
        .status()
        .unwrap();
    assert!(checked.success(), "the server does not compile");
}
