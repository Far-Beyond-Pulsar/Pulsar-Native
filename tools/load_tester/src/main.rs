//! Does everything an install ships load?
//!
//! ```text
//! load_tester [<install folder>] [--only <text>] [--timeout <seconds>] [--report <file.json>]
//!             [--lazy-registries]
//! ```
//!
//! The install folder (default: this executable's) holds `plugins/editor/`. No
//! window opens and no project is read.
//!
//! - **The shared libraries** are linked by this executable, as by the editor:
//!   if one cannot load, no test process starts.
//! - **Each plugin library** is loaded in a process of its own through the
//!   editor's loader (`PluginManager`): the OS loader, the integrity manifest,
//!   the compiler and engine check, the attachment of the host's state, the
//!   import of its registrations and its constructor. A crash or hang fails
//!   that library only.
//! - **All together**, in one more process, as the editor
//!   loads them: some failures only exist between libraries.
//! - **Registrations**: in every test process the host's registries are built
//!   before any library loads, and afterwards each must answer for what the
//!   libraries added to its `inventory` list (`registrations`).
//!   `--lazy-registries` skips the early build (a control, not a test).
//!
//! A refusal the editor only logs (a library that "refused the host ...") fails
//! the library here. Finding nothing to test is a failure.

#![expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "a command line tool: what it prints is its interface"
)]

// A test tool over an install on real disk (architecture/std-fs-allowed.txt).
#![allow(clippy::disallowed_methods)]

mod child;
mod parent;
mod registrations;
mod report;

// Linked as the editor links them (crates/core/engine/src/main.rs): the plugins
// in the executable, and the shared libraries.
use helio_dylib as _;
use linked_plugins as _;
use profiling as _;
use reflection_dylib as _;
use scenedb_api as _;
use ui_core as _;
use ui_dylib as _;
use wgpui_dylib as _;

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1).peekable();
    if args.peek().is_some_and(|arg| arg == child::FLAG) {
        args.next();
        let lazy = args.peek().is_some_and(|arg| arg == child::LAZY_FLAG);
        if lazy {
            args.next();
        }
        child::run(args.map(PathBuf::from).collect(), lazy);
    }
    match parse(args) {
        Ok(options) => parent::run(&options),
        Err(message) => {
            eprintln!("{message}");
            ExitCode::from(2)
        }
    }
}

pub struct Options {
    pub install: PathBuf,
    pub only: Option<String>,
    pub timeout: Duration,
    pub report: Option<PathBuf>,
    pub lazy_registries: bool,
}

fn parse(args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut options = Options {
        install: std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(PathBuf::from))
            .ok_or("this executable has no folder")?,
        only: None,
        timeout: Duration::from_secs(120),
        report: None,
        lazy_registries: false,
    };
    let mut args = args;
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--lazy-registries" => options.lazy_registries = true,
            "--only" => options.only = Some(value()?),
            "--report" => options.report = Some(value()?.into()),
            "--timeout" => {
                let seconds = value()?.parse().map_err(|e| format!("--timeout: {e}"))?;
                options.timeout = Duration::from_secs(seconds);
            }
            flag if flag.starts_with('-') => return Err(format!("unknown argument `{flag}`")),
            folder => options.install = folder.into(),
        }
    }
    Ok(options)
}
