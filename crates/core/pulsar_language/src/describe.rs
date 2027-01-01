//! A language server described in a TOML file built into a plugin with
//! `include_str!`.

use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use engine_fs::FsProvider as _;
use serde::Deserialize;
use serde_json::Value;

use crate::spec::{
    LanguageServerSpec, LocateContext, LocateError, ReadinessRule, RootStrategy, ServerCommand,
    ServerContext, ServerHooks,
};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerFile {
    name: String,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    description: String,
    program: String,
    #[serde(default)]
    args: Vec<String>,
    /// Environment variables the server is started with, on top of the
    /// editor's.
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    root_markers: Vec<String>,
    #[serde(default)]
    initialization_options: Value,
}

pub struct DescribedServer {
    pub name: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub spec: LanguageServerSpec,
}

/// Build a described server from a TOML file at `$path`, relative to the
/// calling source file. Use its `spec` with struct update syntax to replace
/// hooks.
#[macro_export]
macro_rules! server_file {
    ($path:literal) => {{
        static FILE: std::sync::LazyLock<$crate::ServerFile> = std::sync::LazyLock::new(|| {
            $crate::ServerFile::parse(include_str!($path)).expect($path)
        });
        FILE.describe(
            |ctx| FILE.find(ctx),
            |ctx| FILE.locate(ctx),
            |_| FILE.initialization_options(),
        )
    }};
}

impl ServerFile {
    pub fn parse(source: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(source)
    }

    pub fn describe(
        &'static self,
        find: fn(&LocateContext) -> Option<ServerCommand>,
        locate: fn(&LocateContext) -> Result<ServerCommand, LocateError>,
        initialization_options: fn(&ServerContext) -> Value,
    ) -> DescribedServer {
        let label = self.label.as_deref().unwrap_or(&self.name);
        let description = &self.description;
        let markers: &'static [&'static str] = self
            .root_markers
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .leak();
        let roots = if markers.is_empty() {
            RootStrategy::ProjectRoot
        } else {
            RootStrategy::OutermostMarker(markers)
        };
        DescribedServer {
            name: &self.name,
            label,
            description,
            spec: LanguageServerSpec {
                id: &self.name,
                display_name: &self.name,
                find,
                locate,
                roots,
                initialization_options,
                configuration: |_, _| Value::Null,
                client_capabilities: || Value::Null,
                hooks: ServerHooks::DEFAULT,
                readiness: ReadinessRule::Immediate,
                max_indexing: Duration::from_secs(20 * 60),
                eager: false,
                commands: &[],
                prepare_workspace: None,
                installer: None,
            },
        }
    }

    pub fn find(&self, ctx: &LocateContext) -> Option<ServerCommand> {
        let path = if let Some(path) = &ctx.configured_path {
            usable(path).then(|| path.clone())?
        } else {
            let name = format!("{}{}", self.program, env::consts::EXE_SUFFIX);
            search_dirs()
                .into_iter()
                .map(|dir| dir.join(&name))
                .find(|candidate| usable(candidate))?
        };
        let mut command = ServerCommand::new(path);
        command.args = self.args.iter().map(OsString::from).collect();
        command.env = self
            .env
            .iter()
            .map(|(name, value)| (name.into(), value.into()))
            .collect();
        Some(command)
    }

    pub fn locate(&self, ctx: &LocateContext) -> Result<ServerCommand, LocateError> {
        ctx.report(&format!("Looking for {}...", self.name));
        if let Some(command) = self.find(ctx) {
            return Ok(command);
        }
        if let Some(path) = &ctx.configured_path {
            return Err(LocateError::missing(format!(
                "the configured path for {} was not found or is not executable: {}",
                self.name,
                path.display()
            )));
        }
        Err(LocateError::missing(format!(
            "{} was not found. Install it, put it on PATH, or set its path in Settings.",
            self.name
        )))
    }

    pub fn initialization_options(&self) -> Value {
        self.initialization_options.clone()
    }
}

fn usable(path: &Path) -> bool {
    engine_fs::LocalFsProvider::new()
        .access(path)
        .is_ok_and(|access| access.executable)
}

fn search_dirs() -> Vec<PathBuf> {
    let cargo = env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(env::home_dir()?.join(".cargo")));
    let exe = env::current_exe().ok();
    env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .chain(cargo.map(|dir| dir.join("bin")))
        .chain(
            exe.as_deref()
                .and_then(Path::parent)
                .map(|dir| dir.join("deps")),
        )
        // A relative folder would be the project's when the server starts.
        .filter(|dir| dir.is_absolute())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_full_file_becomes_the_right_spec() {
        let server = crate::server_file!("../tests/fixtures/full.toml");
        assert_eq!(server.name, "demo-server");
        assert_eq!(server.label, "Demo server (experimental)");
        assert_eq!(server.description, "A demo language server.");
        let spec = &server.spec;
        assert_eq!(spec.id, "demo-server");
        assert_eq!(spec.display_name, "demo-server");
        match spec.roots {
            RootStrategy::OutermostMarker(markers) => assert_eq!(markers, ["Cargo.toml"]),
            _ => panic!("expected outermost markers"),
        }
        let context = ServerContext {
            root: PathBuf::from("/p"),
            project_root: PathBuf::from("/p"),
            settings: Default::default(),
        };
        assert_eq!(
            spec.effective_initialization_options(&context),
            json!({
                "diagnostics": { "onStartup": true, "onSave": true, "command": "clippy" },
                "check": { "allFeatures": true }
            })
        );
        let exe = std::env::current_exe().unwrap();
        let progress = |_: &str| {};
        let ctx = LocateContext::new(Path::new("/p"), Some(exe.clone()), &progress);
        let command = (spec.find)(&ctx).unwrap();
        assert_eq!(command.program, exe);
        assert_eq!(command.args, ["lsp", "--stdio"]);
    }

    #[test]
    fn a_mistake_or_an_unknown_field_names_the_field() {
        for (source, field) in [
            ("name = \"x\"\nprogram = 3\n", "program"),
            ("name = \"x\"\n", "program"),
            ("name = \"x\"\nprogram = \"x\"\nmystery = true\n", "mystery"),
        ] {
            let error = ServerFile::parse(source).unwrap_err().to_string();
            assert!(error.contains(field), "{source:?} -> {error}");
        }
    }

    #[test]
    fn a_user_path_is_used_or_reported_missing_never_replaced() {
        let file = ServerFile::parse("name = \"user\"\nprogram = \"cargo\"\n").unwrap();
        let root = Path::new("/p");
        let progress = |_: &str| {};
        let cargo = file
            .find(&LocateContext::new(root, None, &progress))
            .expect("cargo is on PATH")
            .program;
        let missing = PathBuf::from("/missing/user/server");
        let ctx = LocateContext::new(root, Some(missing.clone()), &progress);
        assert!(file.find(&ctx).is_none());
        let error = file.locate(&ctx).unwrap_err();
        assert!(error.missing);
        assert!(
            error.message.contains(&missing.display().to_string()),
            "{}",
            error.message
        );
        let ctx = LocateContext::new(root, Some(cargo.clone()), &progress);
        assert_eq!(file.find(&ctx).unwrap().program, cargo);
    }
}
