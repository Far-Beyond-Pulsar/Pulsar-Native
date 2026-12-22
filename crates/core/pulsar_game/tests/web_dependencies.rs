//! A web game links nothing a browser lacks (#2272): no sockets or processes,
//! no SQLite, no native codecs, no credential store. Each crate here failed
//! the `wasm32-unknown-unknown` build. Only the dependency graph is read;
//! nothing is compiled for the web.

use std::process::Command;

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
];

#[test]
fn a_web_game_links_nothing_a_browser_lacks() {
    let output = Command::new(env!("CARGO"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "tree",
            "--locked",
            "--package",
            "pulsar_game",
            "--target",
            "wasm32-unknown-unknown",
            "--edges",
            "normal",
            "--prefix",
            "none",
            "--format",
            "{p}",
        ])
        .output()
        .expect("cargo tree did not start");
    assert!(
        output.status.success(),
        "cargo tree failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let tree = String::from_utf8_lossy(&output.stdout);
    let linked: Vec<&str> = NOT_IN_A_BROWSER
        .iter()
        .copied()
        .filter(|name| {
            tree.lines()
                .any(|line| line.split_whitespace().next() == Some(*name))
        })
        .collect();
    assert!(linked.is_empty(), "a web game links {linked:?}");
}
