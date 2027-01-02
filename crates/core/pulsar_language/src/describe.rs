//! A language server described in a TOML file built into a plugin with
//! `include_str!`.

use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use engine_fs::FsProvider as _;
use serde::Deserialize;
use serde_json::Value;

use crate::managed::{Download, ReleaseSource, Store};
use crate::spec::{
    LanguageServerSpec, LocateContext, LocateError, ReadinessRule, RootStrategy, ServerCommand,
    ServerContext, ServerHooks,
};
use crate::Language;

#[derive(Debug, Deserialize)]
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
    #[serde(default)]
    languages: BTreeMap<String, LanguageFile>,
    /// Where Pulsar downloads the server from.
    #[serde(default)]
    download: Option<Download>,
    #[serde(skip)]
    source: OnceLock<ReleaseSource>,
    /// What this version does not know, such as a newer plugin's keys.
    #[serde(flatten)]
    unknown: BTreeMap<String, toml::Value>,
}

#[derive(Debug, Deserialize)]
struct LanguageFile {
    label: String,
    #[serde(deserialize_with = "extensions")]
    extensions: Vec<String>,
    highlight: Option<String>,
    /// The TextMate grammar, a path in the plugin's folder
    /// ([`Grammar`](crate::Grammar)).
    grammar: Option<String>,
    /// VS Code's `language-configuration.json`, a path in the plugin's folder.
    configuration: Option<String>,
    #[serde(flatten)]
    unknown: BTreeMap<String, toml::Value>,
}

fn extensions<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let extensions = Vec::<String>::deserialize(deserializer)?;
    if extensions.is_empty()
        || extensions
            .iter()
            .any(|extension| extension.is_empty() || extension.starts_with('.'))
    {
        return Err(serde::de::Error::custom(
            "extensions must be non-empty names without a dot",
        ));
    }
    Ok(extensions)
}

/// The files a plugin builds in for its grammars: each with the path it was
/// included by.
pub type BuiltInFiles = &'static [(&'static str, &'static str)];

/// The text of the file a TOML file names `path`, relative to the plugin's
/// folder.
fn built_in(files: BuiltInFiles, path: &str) -> Option<&'static str> {
    files.iter().find_map(|(included, text)| {
        let folder = included.strip_suffix(path)?;
        (folder.is_empty() || folder.ends_with('/')).then_some(*text)
    })
}

/// One [`Grammar`](crate::Grammar) per language that names one.
fn register_grammars(
    languages: &'static BTreeMap<String, LanguageFile>,
    builder: &mut pulsar_plugins::PluginBuilder,
    files: BuiltInFiles,
) {
    for (id, language) in languages {
        let find = |path: &Option<String>| {
            let path = path.as_deref()?;
            let text = built_in(files, path);
            if text.is_none() {
                tracing::error!(language = %id, path, "the plugin did not build in this file");
            }
            text
        };
        let Some(source) = find(&language.grammar) else {
            continue;
        };
        builder.add(crate::Grammar {
            origin: builder.origin(),
            language: id,
            source,
            configuration: find(&language.configuration),
        });
    }
}

/// One [`Language`] per table, all with `server`.
fn register_languages(
    languages: &'static BTreeMap<String, LanguageFile>,
    builder: &mut pulsar_plugins::PluginBuilder,
    server: Option<&'static LanguageServerSpec>,
) {
    for (id, language) in languages {
        builder.add(Language {
            origin: builder.origin(),
            id: id.as_str(),
            display_name: &language.label,
            file_extensions: Box::leak(
                language
                    .extensions
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .into_boxed_slice(),
            ),
            language_ids: &[],
            highlight_id: language.highlight.as_deref().unwrap_or(id.as_str()),
            class_markers: &[],
            config_files: &[],
            compiler: None,
            server,
        });
    }
}

/// A TOML file of `[languages]` tables for languages that have colours and no
/// server. Use [`language_file!`](crate::language_file).
#[derive(Debug, Deserialize)]
pub struct LanguagesFile {
    #[serde(default)]
    languages: BTreeMap<String, LanguageFile>,
}

impl LanguagesFile {
    pub fn parse(source: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(source)
    }

    pub fn register(
        &'static self,
        builder: &mut pulsar_plugins::PluginBuilder,
        files: BuiltInFiles,
    ) {
        register_languages(&self.languages, builder, None);
        register_grammars(&self.languages, builder, files);
    }
}

/// Register the languages and grammars of the TOML file at `$path`, which has
/// no server. `$file` lists every grammar and configuration file it names,
/// relative to the calling source file.
#[macro_export]
macro_rules! language_file {
    ($builder:expr, $path:literal, [$($file:literal),* $(,)?]) => {{
        static FILE: std::sync::LazyLock<$crate::LanguagesFile> = std::sync::LazyLock::new(|| {
            $crate::LanguagesFile::parse(include_str!($path)).expect($path)
        });
        FILE.register($builder, &[$(($file, include_str!($file))),*])
    }};
}

/// Register the grammars that the server file at `$path` names, which
/// [`language_server_file!`](crate::language_server_file) leaves to this
/// macro. `$file` lists the files, relative to the calling source file.
#[macro_export]
macro_rules! grammar_files {
    ($builder:expr, $path:literal, [$($file:literal),* $(,)?]) => {{
        static FILE: std::sync::LazyLock<$crate::ServerFile> = std::sync::LazyLock::new(|| {
            $crate::ServerFile::parse(include_str!($path)).expect($path)
        });
        FILE.register_grammars($builder, &[$(($file, include_str!($file))),*])
    }};
}

pub struct DescribedServer {
    pub name: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub spec: LanguageServerSpec,
    file: &'static ServerFile,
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
            || FILE.release_source(),
        )
    }};
}

/// Register one `Language` per `[languages]` table in a TOML file at `$path`,
/// relative to the calling source file, all sharing its server. With
/// `settings: $schema`, also register the server's JSON Schema from `$schema`.
#[macro_export]
macro_rules! language_server_file {
    ($builder:expr, $path:literal) => {
        $crate::server_file!($path).register($builder)
    };
    ($builder:expr, $path:literal, settings: $schema:literal) => {
        $crate::server_file!($path).register_with_schema($builder, include_str!($schema))
    };
}

impl ServerFile {
    /// Unknown keys are only a warning, so that a typo or a newer plugin does
    /// not keep the editor from starting.
    pub fn parse(source: &str) -> Result<Self, toml::de::Error> {
        use serde::de::Error as _;
        let file: Self = toml::from_str(source)?;
        if let Some(download) = &file.download {
            file.source_of(download)
                .check()
                .map_err(toml::de::Error::custom)?;
        }
        let unknown = file.unknown_keys();
        if !unknown.is_empty() {
            tracing::warn!(server = %file.name, keys = %unknown.join(", "),
                "ignored unknown keys in the language server's file");
        }
        Ok(file)
    }

    fn unknown_keys(&self) -> Vec<String> {
        let languages = self.languages.iter().flat_map(|(id, language)| {
            let keys = language.unknown.keys();
            keys.map(move |key| format!("languages.{id}.{key}"))
        });
        let download = self.download.iter().flat_map(|download| {
            let keys = download.unknown.keys();
            keys.map(|key| format!("download.{key}"))
        });
        self.unknown
            .keys()
            .cloned()
            .chain(languages)
            .chain(download)
            .collect()
    }

    pub fn register_grammars(
        &'static self,
        builder: &mut pulsar_plugins::PluginBuilder,
        files: BuiltInFiles,
    ) {
        register_grammars(&self.languages, builder, files);
    }

    fn source_of(&self, download: &Download) -> ReleaseSource {
        ReleaseSource {
            name: self.name.clone(),
            program: self.program.clone(),
            env: self.env.clone(),
            download: download.clone(),
        }
    }

    /// Where the server is released. Only called for a file with
    /// `[download]` ([`ServerFile::describe`] offers it only then).
    pub fn release_source(&'static self) -> &'static ReleaseSource {
        self.source
            .get_or_init(|| self.source_of(&self.download.clone().unwrap_or_default()))
    }

    pub fn describe(
        &'static self,
        find: fn(&LocateContext) -> Option<ServerCommand>,
        locate: fn(&LocateContext) -> Result<ServerCommand, LocateError>,
        initialization_options: fn(&ServerContext) -> Value,
        releases: fn() -> &'static ReleaseSource,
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
            file: self,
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
                releases: self.download.is_some().then_some(releases),
            },
        }
    }

    pub fn find(&self, ctx: &LocateContext) -> Option<ServerCommand> {
        let path = if let Some(path) = &ctx.configured_path {
            usable(path).then(|| path.clone())?
        } else {
            let name = format!("{}{}", self.program, env::consts::EXE_SUFFIX);
            let downloaded = || {
                let source = self.source_of(self.download.as_ref()?);
                Some(Store::user().installed(&source)?.program)
            };
            program_in_order(&name, search_dirs(), downloaded, crate::managed::deps_dir())?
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
        let how = if self.download.is_some() {
            "Download it from the language server menu"
        } else {
            "Install it"
        };
        Err(LocateError::missing(format!(
            "{} was not found. {how}, put it on PATH, or set its path in Settings.",
            self.name
        )))
    }

    pub fn initialization_options(&self) -> Value {
        self.initialization_options.clone()
    }
}

impl DescribedServer {
    pub fn register(self, builder: &mut pulsar_plugins::PluginBuilder) {
        let spec: &'static LanguageServerSpec = Box::leak(Box::new(self.spec));
        register_languages(&self.file.languages, builder, Some(spec));
    }

    pub fn initialization_options(&self) -> Value {
        self.file.initialization_options()
    }

    pub fn register_with_schema(
        self,
        builder: &mut pulsar_plugins::PluginBuilder,
        schema: &'static str,
    ) {
        let server = self.name;
        let starting = self.initialization_options();
        self.register(builder);
        builder.add(crate::config_schema::ServerConfigSchema {
            origin: builder.origin(),
            server,
            schema,
            section: "",
            starting,
            alternative: None,
        });
    }
}

fn usable(path: &Path) -> bool {
    engine_fs::LocalFsProvider::new()
        .access(path)
        .is_ok_and(|access| access.executable)
}

/// `name` in the first of `dirs`, else the downloaded one, else the copy in
/// `deps`, which is last so that an old one there never beats a download.
fn program_in_order(
    name: &str,
    dirs: Vec<PathBuf>,
    downloaded: impl FnOnce() -> Option<PathBuf>,
    deps: Option<PathBuf>,
) -> Option<PathBuf> {
    let in_dir = |dir: PathBuf| Some(dir.join(name)).filter(|candidate| usable(candidate));
    dirs.into_iter()
        .find_map(in_dir)
        .or_else(|| downloaded().filter(|program| usable(program)))
        .or_else(|| deps.filter(|dir| dir.is_absolute()).and_then(in_dir))
}

fn search_dirs() -> Vec<PathBuf> {
    let cargo = env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(env::home_dir()?.join(".cargo")));
    env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .chain(cargo.map(|dir| dir.join("bin")))
        // A relative folder would be the project's when the server starts.
        .filter(|dir| dir.is_absolute())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    static SETTINGS_TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn settings_cfg() -> &'static pulsar_config::ConfigManager {
        if let Some(cfg) = pulsar_settings::plugin::bound() {
            return cfg;
        }
        let cfg = Box::leak(Box::new(pulsar_config::ConfigManager::new()));
        pulsar_settings::register_all_settings(cfg);
        cfg
    }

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
    fn a_copy_in_deps_comes_after_the_download() {
        let exe = std::env::current_exe().unwrap();
        let name = exe.file_name().unwrap().to_str().unwrap();
        let dir = exe.parent().unwrap().to_path_buf();
        let downloaded = PathBuf::from(&exe);
        let none = || None;
        assert_eq!(
            program_in_order(name, vec![], none, Some(dir.clone())),
            Some(exe.clone())
        );
        assert_eq!(
            program_in_order("no-such-file", vec![dir], || Some(downloaded.clone()), None),
            Some(downloaded)
        );
        assert_eq!(program_in_order(name, vec![], none, None), None);
    }

    #[test]
    fn only_a_file_with_download_says_where_it_is_released() {
        let plain = crate::server_file!("../tests/fixtures/full.toml");
        assert!(plain.spec.releases.is_none());
        let server = crate::server_file!("../tests/fixtures/download.toml");
        let source = (server.spec.releases.expect("a release source"))();
        assert_eq!(source.name, "demo-server");
        assert_eq!(source.download.github, "owner/repo");
        assert_eq!(source.download.asset_for["windows"], "demo-{target}.zip");
        let bad = "name = \"x\"\nprogram = \"x\"\n[download]\ngithub = \"x\"\nasset = \"x\"\n";
        let error = ServerFile::parse(bad).unwrap_err().to_string();
        assert!(error.contains("download.github"), "{error}");
    }

    #[test]
    fn a_mistake_names_the_field() {
        for (source, field) in [
            ("name = \"x\"\nprogram = 3\n", "program"),
            ("name = \"x\"\n", "program"),
            ("program = \"x\"\nmystery = true\n", "name"),
            (
                "name = \"x\"\nprogram = \"x\"\n[languages.json]\nlabel = \"JSON\"\nextensions = [\".json\"]\n",
                "extensions",
            ),
            (
                "name = \"x\"\nprogram = \"x\"\n[languages.json]\nlabel = \"JSON\"\nmystery = true\n",
                "extensions",
            ),
        ] {
            let error = ServerFile::parse(source).unwrap_err().to_string();
            assert!(error.contains(field), "{source:?} -> {error}");
        }
    }

    #[test]
    fn unknown_keys_are_ignored_and_named() {
        let file = ServerFile::parse(
            "name = \"x\"\nprogram = \"x\"\nasset = { windows = \"x.zip\" }\n\
             [download]\ngithub = \"o/r\"\nasset = \"x.zip\"\nmirror = \"y\"\n\
             [languages.json]\nlabel = \"JSON\"\nextensions = [\"json\"]\nmystery = true\n",
        )
        .unwrap();
        assert_eq!(
            file.unknown_keys(),
            ["asset", "languages.json.mystery", "download.mirror"]
        );
        assert_eq!(file.languages["json"].extensions, ["json"]);
    }

    #[test]
    fn a_file_with_languages_gives_them_one_shared_server() {
        let mut build = pulsar_plugins::PluginBuilder::new("describe_languages_test");
        crate::language_server_file!(&mut build, "../tests/fixtures/languages.toml");
        pulsar_plugins::import_library(build);
        let registry = crate::LanguageRegistry::current();
        let json = registry.by_id("json").expect("the json language");
        let jsonc = registry.by_id("jsonc").expect("the jsonc language");
        assert_eq!(json.display_name, "JSON");
        assert_eq!(json.file_extensions, ["json"]);
        assert_eq!(json.highlight_id, "json");
        assert_eq!(jsonc.display_name, "JSON with Comments");
        assert_eq!(jsonc.file_extensions, ["jsonc"]);
        assert_eq!(jsonc.highlight_id, "jsonc");
        let spec = json.server.expect("json's server");
        assert_eq!(spec.id, "jjp");
        assert!(std::ptr::eq(spec, jsonc.server.expect("jsonc's server")));
        assert_eq!(
            registry
                .with_servers()
                .filter(|(_, spec)| spec.id == "jjp")
                .count(),
            1
        );
    }

    #[test]
    fn a_file_without_a_server_brings_languages_and_their_grammars() {
        let mut build = pulsar_plugins::PluginBuilder::new("engine:describe_grammar_test");
        crate::language_file!(
            &mut build,
            "../tests/fixtures/grammars.toml",
            [
                "../tests/fixtures/grammars/demo.tmLanguage.json",
                "../tests/fixtures/grammars/demo-configuration.json",
            ]
        );
        pulsar_plugins::import_library(build);
        let registry = crate::LanguageRegistry::current();
        assert!(registry
            .by_id("demo")
            .expect("the language")
            .server
            .is_none());
        let grammar = registry.grammar("demo").expect("its grammar");
        assert!(grammar.source.contains("source.demo"));
        assert!(grammar.configuration.unwrap().contains("lineComment"));
        // A grammar the plugin did not build in colours nothing.
        assert!(registry.by_id("missing").is_some());
        assert!(registry.grammar("missing").is_none());
    }

    #[test]
    fn a_built_in_file_is_found_by_its_path_in_the_plugin() {
        let files: BuiltInFiles = &[("../grammars/JSON.json", "x")];
        assert_eq!(built_in(files, "grammars/JSON.json"), Some("x"));
        assert_eq!(built_in(files, "SON.json"), None);
        assert_eq!(built_in(files, "other/JSON.json"), None);
    }

    #[test]
    fn a_schema_file_puts_its_settings_on_the_server_and_sends_changes() {
        let _guard = SETTINGS_TEST.lock().unwrap();
        let origin = "engine:describe_settings_test";
        let mut build = pulsar_plugins::PluginBuilder::new(origin);
        let p = &mut build;
        crate::language_server_file!(
            p,
            "../tests/fixtures/languages.toml",
            settings: "../tests/fixtures/jjp-settings.schema.json"
        );
        crate::language_server_file!(
            p,
            "../tests/fixtures/languages.toml",
            settings: "../tests/fixtures/jjp-settings.schema.json"
        );
        pulsar_plugins::import_library(build);

        let cfg = settings_cfg();
        pulsar_settings::plugin::sync(cfg);
        pulsar_settings::plugin::sync_editor(cfg);
        let owner = pulsar_settings::plugin::owner_of(origin, "jjp");
        let project = cfg
            .owner_handle("plugin", &owner)
            .expect("the project's settings group");
        let handle = cfg
            .owner_handle("editor", &owner)
            .expect("the person's settings group");
        assert!(
            project.get("options.format.mode").is_err(),
            "no project sets what the server is told"
        );

        assert_eq!(
            crate::ServerSettings::read(origin, "jjp").initialization_options,
            None
        );
        handle
            .set("options.format.preferredWidth", 120_i64)
            .unwrap();
        handle.set("options.format.mode", "uglify").unwrap();
        assert_eq!(
            crate::ServerSettings::read(origin, "jjp").initialization_options,
            Some(json!({ "format": { "preferredWidth": 120, "mode": "uglify" } }))
        );
        handle
            .set("initialization_options", r#"{"format":{"mode":"pretty"}}"#)
            .unwrap();
        assert_eq!(
            crate::ServerSettings::read(origin, "jjp").initialization_options,
            Some(json!({ "format": { "preferredWidth": 120, "mode": "pretty" } }))
        );
    }

    #[test]
    fn an_alternative_reads_its_own_schema_options() {
        let _guard = SETTINGS_TEST.lock().unwrap();
        let origin = "engine:describe_alternative_schema_test";
        let mut build = pulsar_plugins::PluginBuilder::new(origin);
        let p = &mut build;
        crate::language_server_file!(p, "../tests/fixtures/languages.toml");
        let server = crate::server_file!("../tests/fixtures/languages.toml");
        p.add(crate::ServerAlternative {
            origin,
            name: "other",
            label: "Other",
            description: "",
            spec: Box::leak(Box::new(server.spec)),
        });
        let schema = include_str!("../tests/fixtures/jjp-settings.schema.json");
        for alternative in [None, Some("other")] {
            p.add(crate::config_schema::ServerConfigSchema {
                origin,
                server: "jjp",
                schema,
                section: "",
                starting: json!({}),
                alternative,
            });
        }
        pulsar_plugins::import_library(build);

        let cfg = settings_cfg();
        pulsar_settings::plugin::sync(cfg);
        pulsar_settings::plugin::sync_editor(cfg);
        let owner = pulsar_settings::plugin::owner_of(origin, "jjp");
        let project = cfg
            .owner_handle("plugin", &owner)
            .expect("the project's settings group");
        let handle = cfg
            .owner_handle("editor", &owner)
            .expect("the person's settings group");
        assert!(
            project.get("options.format.mode").is_err(),
            "no project sets what the server is told"
        );
        handle
            .set("options.format.preferredWidth", 120_i64)
            .unwrap();
        handle
            .set("other_options.format.preferredWidth", 90_i64)
            .unwrap();
        project.set("server", "other").unwrap();
        let settings = crate::ServerSettings::read(origin, "jjp");
        assert_eq!(settings.alternative, Some("other"));
        assert_eq!(
            settings.initialization_options,
            Some(json!({ "format": { "preferredWidth": 90 } }))
        );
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
