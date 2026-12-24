//! Builds the page as the web platform plugin builds a game: through its
//! `rustc_wrapper.rs`, which makes the engine's shared libraries static ones.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::Result;

const TARGET: &str = "wasm32-unknown-unknown";
const WRAPPER: &str = "plugins/vendor/platform_web/src/rustc_wrapper.rs";
/// `CC_wasm32_unknown_unknown` and `AR_…`, and what they are otherwise.
const TOOLS: [(&str, &str); 2] = [("CC", "clang"), ("AR", "llvm-ar")];

fn run(command: &mut Command, what: &str) -> Result<()> {
    let program = command.get_program().to_owned();
    let status = command
        .status()
        .map_err(|error| format!("{what} needs {}: {error}", program.display()))?;
    match status.success() {
        true => Ok(()),
        false => Err(format!("{what} failed ({status})").into()),
    }
}

/// The folder of the page: its module and the JavaScript that loads it.
pub fn page() -> Result<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or(root.join("target"), PathBuf::from);
    let place = target.join("page_player");
    engine_fs::virtual_fs::create_dir_all(&place)?;

    let wrapper = place.join(format!("pulsar-web-rustc{}", std::env::consts::EXE_SUFFIX));
    let mut compile = Command::new("rustc");
    compile
        .current_dir(&root)
        .args(["--edition=2021", "-O", "--crate-name", "pulsar_web_rustc"])
        .args([OsString::from(WRAPPER), "-o".into(), wrapper.clone().into()]);
    run(&mut compile, "The compiler's wrapper")?;

    let mut build = Command::new(std::env::var_os("CARGO").unwrap_or("cargo".into()));
    build
        .current_dir(&root)
        .args(["build", "--release", "--locked", "-p", "page_player"])
        .args(["--target", TARGET])
        .env("RUSTC_WRAPPER", &wrapper);
    for (name, usual) in TOOLS {
        let variable = format!("{name}_wasm32_unknown_unknown");
        let given = std::env::var_os(&variable);
        build.env(&variable, given.unwrap_or(usual.into()));
    }
    run(&mut build, "The page's module")?;

    let module = target.join(TARGET).join("release/page_player.wasm");
    let mut bind = Command::new("wasm-bindgen");
    bind.args(["--target", "web", "--no-typescript", "--out-dir"])
        .args([&place, &module]);
    run(
        &mut bind,
        "The page (at the version of `wasm-bindgen` in Cargo.lock)",
    )?;
    Ok(place)
}
