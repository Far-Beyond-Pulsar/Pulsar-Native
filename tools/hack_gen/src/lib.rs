//! Makes cargo resolve as if it ran on a chosen platform.
//!
//! `cargo tree --target T` filters only the target side of the graph by `T`. Build scripts, proc macros and
//! everything under them are filtered by the *host*, so their features and platform dependencies differed
//! between a Windows and a Linux machine, and so did the generated workspace hack. Cargo learns the host from
//! the compiler alone (`rustc -vV`, and `rustc --print ...` without `--target`), so the `hack_gen` binary
//! stands in for rustc and answers both for the platform being resolved: the host then equals the target, as
//! in a native build of that platform. The target's standard library does not have to be installed.

use std::error::Error;
use std::ffi::OsString;
use std::io::Write;
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};

/// Set on the cargo processes `hack_gen` starts: the platform the stand-in compiler reports as the host.
/// A `hack_gen` process that sees it runs as that compiler.
pub const HOST_VAR: &str = "HACK_GEN_HOST";

/// The compiler the stand-in passes everything on to.
const RUSTC_VAR: &str = "HACK_GEN_RUSTC";

/// Makes the cargo that `command` starts see `host` as the platform it runs on. `shim` is the `hack_gen`
/// executable.
pub fn pretend_host(command: &mut Command, shim: &Path, host: &str) {
    command
        .env(
            RUSTC_VAR,
            std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()),
        )
        .env(HOST_VAR, host)
        .env("RUSTC", shim)
        // A wrapper (sccache) would be handed the stand-in; nothing is compiled here.
        .env("RUSTC_WRAPPER", "")
        .env("RUSTC_WORKSPACE_WRAPPER", "")
        // Cargo would otherwise answer from what it cached for another host.
        .env("CARGO_CACHE_RUSTC_INFO", "0");
}

/// The arguments the real compiler gets: a query about the host becomes a query about `host`.
fn query_args(mut args: Vec<OsString>, host: &str) -> Vec<OsString> {
    let text = |arg: &OsString| arg.to_string_lossy().into_owned();
    let prints = args.iter().any(|arg| text(arg).starts_with("--print"));
    let targeted = args
        .iter()
        .any(|arg| text(arg) == "--target" || text(arg).starts_with("--target="));
    if prints && !targeted {
        args.push("--target".into());
        args.push(host.into());
    }
    args
}

/// `rustc -vV` output with `host` as its host line.
fn with_host(version: &str, host: &str) -> String {
    version
        .lines()
        .map(|line| {
            if line.starts_with("host: ") {
                format!("host: {host}\n")
            } else {
                format!("{line}\n")
            }
        })
        .collect()
}

/// Runs as the stand-in compiler on `host`.
pub fn run_as_rustc(host: &str) -> Result<ExitCode, Box<dyn Error>> {
    let rustc = std::env::var_os(RUSTC_VAR).unwrap_or_else(|| "rustc".into());
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let version = args.iter().any(|arg| arg == "-vV");
    let mut command = Command::new(rustc);
    command.args(query_args(args, host));
    let status = if version {
        let output = command.stderr(Stdio::inherit()).output()?;
        let text = with_host(&String::from_utf8(output.stdout)?, host);
        std::io::stdout().write_all(text.as_bytes())?;
        output.status
    } else {
        command.status()?
    };
    Ok(if status.success() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn only_untargeted_queries_are_retargeted() {
        let host = "x86_64-unknown-linux-gnu";
        assert_eq!(
            query_args(args(&["--print=cfg"]), host),
            args(&["--print=cfg", "--target", host])
        );
        let targeted = args(&["--print", "cfg", "--target", "aarch64-apple-darwin"]);
        assert_eq!(query_args(targeted.clone(), host), targeted);
        assert_eq!(query_args(args(&["-vV"]), host), args(&["-vV"]));
    }

    #[test]
    fn the_version_names_the_pretended_host() {
        assert_eq!(
            with_host(
                "rustc 1.0.0\r\nhost: x86_64-pc-windows-msvc\r\nLLVM version: 1\r\n",
                "h"
            ),
            "rustc 1.0.0\nhost: h\nLLVM version: 1\n"
        );
    }
}
