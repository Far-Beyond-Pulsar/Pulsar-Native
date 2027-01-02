//! The repository's checks that need only the Rust toolchain (`cargo repo-check <command>`):
//!
//! - `fmt [--fix] [--plugins]`: rustfmt over Pulsar-Native's own crates ([`fmt`]);
//! - `layers [--update]`: the layer gate over `architecture/layers.toml` ([`layers`]);
//! - `fs`: the file access gate over `architecture/std-fs-allowed.txt` ([`fs_gate`]);
//! - `plugins`: how plugins use each other ([`plugins`]);
//! - `sdk`: a game's crates embed no file the SDK leaves out ([`sdk`]);
//! - `manifests`: crates take versions and lints from the workspace ([`manifests`]);
//! - `docs`: the pages in the `docs` submodule link to what exists ([`docs`]);
//! - `design [--update]`: the editor's panels follow the design system ([`design`]);
//! - `shaders [--update]`: a shader's buffer structs have their Rust layouts ([`shaders`]);
//! - `style [--update [--allow-increase]] [--report]`: the style ratchet ([`style`]);
//! - `arch [--update]`: `layers`, `fs`, `plugins`, `sdk`, `manifests`, `design` and `shaders`.
//!
//! `--root DIR` names the repository to check; the current directory otherwise. `layers` and `fs`
//! follow Helio's `scripts/architecture/check_layers.py` and `check_fs.py`, which Helio's own
//! repository runs: a rule changed there is changed here too.

mod code;
mod design;
mod disk;
mod docs;
mod fmt;
mod fs_gate;
mod layers;
mod manifests;
mod metadata;
mod plugins;
mod sdk;
mod shaders;
mod style;

use std::error::Error;
use std::path::PathBuf;
use std::process::ExitCode;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const USAGE: &str = "usage: repo_check <fmt [--fix] [--plugins] | layers [--update] | fs | plugins | sdk | manifests | docs | design [--update] | shaders [--update] | style [--update [--allow-increase]] [--report] | arch [--update]> [--root DIR]";

struct Args {
    command: String,
    root: PathBuf,
    flags: Vec<String>,
}

impl Args {
    fn parse(args: impl IntoIterator<Item = String>) -> Result<Self> {
        let mut args = args.into_iter();
        let command = args.next().ok_or(USAGE)?;
        let allowed: &[&str] = match command.as_str() {
            "fmt" => &["--fix", "--plugins"],
            "layers" | "design" | "shaders" | "arch" => &["--update"],
            "style" => &["--update", "--allow-increase", "--report"],
            "fs" | "plugins" | "sdk" | "manifests" | "docs" => &[],
            _ => return Err(format!("unknown command: {command}\n{USAGE}").into()),
        };
        let (mut root, mut flags) = (PathBuf::from("."), Vec::new());
        while let Some(arg) = args.next() {
            if arg == "--root" {
                root = args.next().ok_or(USAGE)?.into();
            } else if allowed.contains(&arg.as_str()) {
                flags.push(arg);
            } else {
                return Err(format!("unknown argument: {arg}\n{USAGE}").into());
            }
        }
        Ok(Self {
            command,
            root: std::path::absolute(root)?,
            flags,
        })
    }

    fn has(&self, flag: &str) -> bool {
        self.flags.iter().any(|f| f == flag)
    }

    /// Whether the check passed.
    fn run(&self) -> Result<bool> {
        match self.command.as_str() {
            "fmt" => fmt::run(&self.root, self.has("--fix"), self.has("--plugins")),
            "layers" => layers::run(&self.root, self.has("--update")),
            "fs" => fs_gate::run(&self.root),
            "plugins" => plugins::run(&self.root),
            "sdk" => sdk::run(&self.root),
            "manifests" => manifests::run(&self.root),
            "docs" => docs::run(&self.root),
            "design" => design::run(&self.root, self.has("--update")),
            "shaders" => shaders::run(&self.root, self.has("--update")),
            "style" => style::run(
                &self.root,
                self.has("--update"),
                self.has("--allow-increase"),
                self.has("--report"),
            ),
            _ => {
                // Every gate reports, whatever the others find.
                let layers = layers::run(&self.root, self.has("--update"))?;
                let fs = fs_gate::run(&self.root)?;
                let plugins = plugins::run(&self.root)?;
                let sdk = sdk::run(&self.root)?;
                let manifests = manifests::run(&self.root)?;
                let design = design::run(&self.root, self.has("--update"))?;
                let shaders = shaders::run(&self.root, self.has("--update"))?;
                Ok(layers && fs && plugins && sdk && manifests && design && shaders)
            }
        }
    }
}

fn main() -> ExitCode {
    match Args::parse(std::env::args().skip(1)).and_then(|args| args.run()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("repo_check: {error}");
            ExitCode::from(2)
        }
    }
}
