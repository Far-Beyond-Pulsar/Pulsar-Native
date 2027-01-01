//! A project's dedicated server, generated from this engine checkout with every
//! plugin a project has: nothing it is built from draws, opens a window or plays
//! sound, and it compiles. That it also runs is `plugins/installed`'s to test
//! (`tests/integration/server_build.rs`). The same generated game, built as the
//! client a release ships, is built from nothing of the editor's.
//!
//! ```text
//! cargo test -p pulsar_project --test integration server_build:: -- --include-ignored
//! ```

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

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

/// Crates under `crates/editor` that a game may be built from: they hold plain
/// data types and draw nothing.
const SHARED_WITH_GAMES: &[&str] = &["ui_types_common"];

fn engine_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

/// The package a manifest in `folder` names, if there is one.
fn package_in(folder: &Path) -> Option<String> {
    let manifest = std::fs::read_to_string(folder.join("Cargo.toml")).ok()?;
    let manifest: toml::Table = toml::from_str(&manifest).unwrap();
    Some(manifest.get("package")?.get("name")?.as_str()?.to_owned())
}

/// The editor's crates in this checkout: everything under `crates/editor`, each
/// plugin's `editor` crate, and the root of each plugin that is only a tool.
fn editor_crates() -> BTreeSet<String> {
    let mut crates = BTreeSet::new();
    for entry in std::fs::read_dir(engine_root().join("crates/editor")).unwrap() {
        crates.extend(package_in(&entry.unwrap().path()));
    }
    for entry in std::fs::read_dir(engine_root().join("plugins/vendor")).unwrap() {
        let plugin = entry.unwrap().path();
        crates.extend(package_in(&plugin.join("editor")));
        let descriptor = std::fs::read_to_string(plugin.join("pulsar-plugin.toml"));
        let editor_only = descriptor.is_ok_and(|source| {
            toml::from_str::<toml::Table>(&source)
                .unwrap()
                .get("editor_only")
                .and_then(toml::Value::as_bool)
                == Some(true)
        });
        if editor_only {
            crates.extend(package_in(&plugin));
        }
    }
    for shared in SHARED_WITH_GAMES {
        crates.remove(*shared);
    }
    crates
}

/// The game package generated in `project` from this checkout.
fn generate(project: &Path) -> String {
    write(&project.join("Pulsar.toml"), "");
    let sdk = EngineSdk::at(&engine_root()).expect("this checkout is an SDK");
    let report = sync_with(project, &sdk, SyncOptions::default()).expect("the project syncs");
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    report.package
}

/// The names of the crates the game `package` is built from, with `features`
/// (or other arguments of `cargo tree`).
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

#[test]
fn a_projects_release_client_has_nothing_of_the_editor() {
    let project = tempfile::tempdir().unwrap();
    let package = generate(project.path());

    // What `cargo build --release` of the game links, on every platform it ships to: its default
    // features, and neither dev nor build dependencies.
    let client = graph(project.path(), &package, &["--target", "all"]);
    assert!(client.contains("pulsar_game") && client.contains("wgpu"));
    let editor = editor_crates();
    assert!(editor.contains("ui_level_editor"), "{editor:?}");
    let found: Vec<&str> = client
        .iter()
        .map(String::as_str)
        .filter(|name| {
            name.starts_with("gpui") || name.starts_with("wgpui") || editor.contains(*name)
        })
        .collect();
    assert!(
        found.is_empty(),
        "the game is built from {found:?}: `cargo tree --target all -e normal -p <game> -i <crate>` \
         in a generated project shows what brings each in"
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
