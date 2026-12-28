//! Programs that are not to know who starts them.
//!
//! `cargo run`, which `just live` is, tells a program about its own package. Build
//! scripts ask for some of that (`ring`'s does), and Cargo runs them again when it
//! is not what it was: a build from here would compile most of the editor again, and
//! so would the next one from a terminal (`docs/public/docs/engine-dev/building/build-lessons.md`, section 3).

use std::ffi::OsStr;
use std::process::Command;

/// `program`, without what Cargo said to this one about its package.
pub fn outside(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    for (name, _) in std::env::vars_os() {
        if name.to_str().is_some_and(is_about_a_package) {
            command.env_remove(name);
        }
    }
    command
}

fn is_about_a_package(name: &str) -> bool {
    let names = [
        "CARGO_MANIFEST_DIR",
        "CARGO_MANIFEST_PATH",
        "CARGO_CRATE_NAME",
        "CARGO_BIN_NAME",
        "CARGO_PRIMARY_PACKAGE",
    ];
    names.contains(&name) || name.starts_with("CARGO_PKG_") || name.starts_with("CARGO_BIN_EXE_")
}
