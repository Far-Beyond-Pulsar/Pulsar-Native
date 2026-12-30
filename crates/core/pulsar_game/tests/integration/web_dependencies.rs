//! A web game links nothing a browser lacks (#2272): no sockets or processes,
//! no SQLite, no native codecs, no credential store. Each crate here failed
//! the `wasm32-unknown-unknown` build. Only the dependency graph is read;
//! nothing is compiled for the web.
//!
//! The tools that run a game without its renderer have none in their graph
//! either: a workspace dependency turns default features on, and with them
//! the renderer and the editor's interface.

use std::process::Command;

const WEB: &str = "wasm32-unknown-unknown";

const NOT_IN_A_BROWSER: &[&str] = &[
    "mio",
    "socket2",
    "polling",
    "async-io",
    "async-process",
    "smol",
    "libsqlite3-sys",
    "intel_tex_2",
    "ash",
    "keyring",
    "rust-discord-activity",
    "rustls",
    "reqwest",
    "ureq",
    "tracing-appender",
];

const DRAWS: &[&str] = &["wgpu", "winit", "helio", "helio-core", "gpui-ce", "ui"];

/// Which of `unwanted` the `package` links.
fn linked(package: &str, target: Option<&str>, unwanted: &[&'static str]) -> Vec<&'static str> {
    let mut command = Command::new(env!("CARGO"));
    command
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(["tree", "--locked", "--package", package])
        .args(["--edges", "normal", "--prefix", "none", "--format", "{p}"]);
    if let Some(target) = target {
        command.args(["--target", target]);
    }
    let output = command.output().expect("cargo tree did not start");
    assert!(
        output.status.success(),
        "cargo tree failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let tree = String::from_utf8_lossy(&output.stdout);
    unwanted
        .iter()
        .copied()
        .filter(|name| {
            tree.lines()
                .any(|line| line.split_whitespace().next() == Some(*name))
        })
        .collect()
}

#[test]
fn a_web_game_links_nothing_a_browser_lacks() {
    for package in ["pulsar_game", "page_player"] {
        let linked = linked(package, Some(WEB), NOT_IN_A_BROWSER);
        assert!(linked.is_empty(), "{package} on the web links {linked:?}");
    }
}

#[test]
fn a_game_without_its_renderer_links_none() {
    for (package, target) in [("page_player", Some(WEB)), ("net_bots", None)] {
        let linked = linked(package, target, DRAWS);
        assert!(linked.is_empty(), "{package} links {linked:?}");
    }
}
