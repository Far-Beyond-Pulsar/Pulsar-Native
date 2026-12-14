//! The package a platform has Cargo build, in place of the project's own.
//!
//! A project holds a game but no program: what its entry point is depends on
//! what produces the binary, an executable here, a library an app loads there.
//! Before a build the target's platform plugin calls [`prepare`], which makes a
//! package of the game in the target directory: the project's dependencies,
//! patches, profiles and lockfile, and a minimal `pmain.rs` of the platform's,
//! which compiles in the modules the engine generates (`engine_main`,
//! `plugins`, `classes`). The project's manifest and sources are not touched,
//! and its own `lib.rs` is not part of the game.
//!
//! `pmain.rs` is made anew in the build folder by every build, or, when the
//! project's "Entry Files" setting asks for it, kept in the project at
//! `platforms/<platform>/pmain.rs`, where removing its generated marker makes
//! it the user's.

use std::path::{Path, PathBuf};
use std::time::Duration;

use engine_fs::virtual_fs;
use engine_state::settings::{
    ConfigManager, DropdownOption, FieldType, NamespaceSchema, SchemaEntry, Validator,
    global_config,
};
use pulsar_content::ContentKey;
use toml::{Table, Value};

use crate::{Preparation, TargetContext, TargetPlatform, tool};

/// The entry file's name.
pub const ENTRY_FILE: &str = "pmain.rs";
/// An entry file holding this is made anew by every build.
pub const MARKER: &str = "@generated-by-pulsar-platform";

/// Where, in the target directory, the packages are made.
const FOLDER: &str = "pulsar/entry";
const MANIFEST: &str = "Cargo.toml";
/// The first lines of a made manifest.
const MADE: &str = "# Made by every platform build from the project's manifest: do not edit.\n\n";
/// Resolving a game's dependencies may fetch them.
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const LOCK: &str = "Cargo.lock";
const METADATA_TIMEOUT: Duration = Duration::from_secs(120);
/// The engine's generated modules the entry file compiles in.
const MODULES: [(&str, &str); 3] = [
    ("classes", "classes/mod.rs"),
    ("engine_main", "engine_main.rs"),
    ("plugins", "plugins.rs"),
];

const NAMESPACE: &str = "project";
const OWNER: &str = "platforms";
const ENTRY_FILES: &str = "entry_files";
const HIDDEN: &str = "hidden";
const IN_PROJECT: &str = "project";

/// The libraries a game's shared APIs load while it runs (SceneDB's and the
/// profiler's implementations). Nothing links them, so a build names them, and
/// a package has to carry them.
pub const IMPLEMENTATION_LIBRARIES: [&str; 2] = ["scenedb_impl", "profiling_impl"];

/// Each implementation, its API, and the API's features it has to be built with.
const IMPLEMENTATIONS: [(&str, &str, &[&str]); 2] = [
    (
        IMPLEMENTATION_LIBRARIES[0],
        "scenedb_api",
        &["reflection", "gpu", "telemetry"],
    ),
    (IMPLEMENTATION_LIBRARIES[1], "profiling_api", &[]),
];

/// What Cargo builds a platform's entry package as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    /// A program.
    Program,
    /// A shared library something else loads.
    Library,
}

/// The entry point a platform gives a game.
#[derive(Clone, Copy)]
pub struct Entry {
    /// The platform's folder name: `"windows"`.
    pub platform: &'static str,
    pub kind: EntryKind,
    /// The crate's inner attributes, at the top of `pmain.rs`; empty for none.
    pub attributes: &'static str,
    /// The code of `pmain.rs` after the engine's modules, given the elements of
    /// the content key's array literal.
    pub main: fn(key: &str) -> String,
}

/// The `main` of a game that is a program of its own
/// (`pulsar_game::standalone`).
pub fn standalone_main(key: &str) -> String {
    standalone_main_after(key, "")
}

/// [`standalone_main`], running `first` (statements) before anything else: what
/// a platform has to set up for its own packaging.
pub fn standalone_main_after(key: &str, first: &str) -> String {
    format!(
        r#"fn main() {{
{first}    tracing_subscriber::fmt()
        .with_env_filter(std::env::var("RUST_LOG").unwrap_or_else(|_| "info,psgc=warn".into()))
        .init();

    tracing::info!("Starting {{}}", env!("CARGO_PKG_NAME"));

    // The project's content key (`.pulsar/content.key`): opens the packed
    // content next to the executable.
    pulsar_game::standalone::install_content_key(pulsar_game::standalone::ContentKey([
        {key}
    ]));

    // Content discovery, `engine_main::setup`, then the window (or a
    // headless run: `--headless --frames N`, `--content DIR`).
    std::process::exit(pulsar_game::standalone::run(engine_main::setup));
}}
"#
    )
}

/// Make the package to build for the project of `context`, with `entry`.
pub fn prepare(context: &TargetContext<'_>, entry: &Entry) -> Result<Preparation, String> {
    let root = std::path::absolute(context.project_root)
        .map_err(|error| format!("{}: {error}", context.project_root.display()))?;
    let target = target_directory(&root)?;
    let folder = target.join(FOLDER).join(entry.platform);
    let manifest = prepare_in(&root, &folder, entry, in_project(global_config()))?;
    let packages = add_implementations(&root, &manifest, context.platform)?;
    Ok(Preparation {
        manifest,
        target_dir: target,
        packages,
    })
}

/// Cargo's target directory for the project.
pub fn target_directory(project_root: &Path) -> Result<PathBuf, String> {
    let args = ["metadata", "--format-version", "1", "--no-deps"];
    let said = smol::block_on(tool::run_in(project_root, "cargo", &args, METADATA_TIMEOUT))
        .map_err(|error| format!("cargo metadata: {error:?}"))?;
    if !said.success {
        return Err(format!("cargo metadata: {}", said.stderr.trim()));
    }
    serde_json::from_str::<serde_json::Value>(&said.stdout)
        .ok()
        .and_then(|metadata| metadata["target_directory"].as_str().map(PathBuf::from))
        .ok_or_else(|| "cargo metadata names no target directory".to_owned())
}

/// Make the made package at `manifest` depend on the implementation of every
/// shared API it uses, from where that API comes and with its features, and
/// give the packages a build has to name: the made one and those. None when
/// it uses no such API.
fn add_implementations(
    root: &Path,
    manifest: &Path,
    platform: TargetPlatform,
) -> Result<Vec<String>, String> {
    let path = manifest.to_string_lossy().into_owned();
    let mut args = vec![
        "metadata",
        "--format-version",
        "1",
        "--manifest-path",
        &path,
    ];
    if let Some(triple) = platform.triple() {
        args.extend(["--filter-platform", triple]);
    }
    let said = smol::block_on(tool::run_in(root, "cargo", &args, RESOLVE_TIMEOUT))
        .map_err(|error| format!("cargo metadata: {error:?}"))?;
    if !said.success {
        return Err(format!("cargo metadata: {}", said.stderr.trim()));
    }
    let metadata: serde_json::Value =
        serde_json::from_str(&said.stdout).map_err(|error| format!("cargo metadata: {error}"))?;
    let text = virtual_fs::read_to_string(manifest)
        .map_err(|error| format!("{}: {error}", manifest.display()))?;
    let (text, packages) = with_implementations(&text, &metadata)?;
    if !packages.is_empty() {
        write(manifest, &text)?;
    }
    Ok(packages)
}

/// [`add_implementations`] on the text of a manifest and what `cargo metadata`
/// says of it.
fn with_implementations(
    manifest: &str,
    metadata: &serde_json::Value,
) -> Result<(String, Vec<String>), String> {
    let mut made: Table = toml::from_str(manifest).map_err(|error| error.to_string())?;
    let own = made
        .get("package")
        .and_then(|package| package.get("name"))
        .and_then(Value::as_str)
        .ok_or("the made package has no name")?
        .to_owned();
    let mut packages = Vec::new();
    for (implementation, api, features) in IMPLEMENTATIONS {
        let Some(found) = metadata["packages"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|package| package["name"] == api)
        else {
            continue;
        };
        let resolved: Vec<&str> = metadata["resolve"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|node| node["id"] == found["id"])
            .and_then(|node| node["features"].as_array())
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .filter(|feature| features.contains(feature))
            .collect();
        let mut dependency = source_beside(found, implementation)?;
        if !features.is_empty() {
            dependency.insert("default-features".into(), false.into());
            let resolved: Vec<Value> = resolved.into_iter().map(Into::into).collect();
            dependency.insert("features".into(), resolved.into());
        }
        made.entry("dependencies")
            .or_insert_with(|| Value::Table(Table::new()))
            .as_table_mut()
            .ok_or("its [dependencies] is not a table")?
            .insert(implementation.into(), dependency.into());
        packages.push(implementation.to_owned());
    }
    if !packages.is_empty() {
        packages.insert(0, own);
    }
    let text = toml::to_string(&made).map_err(|error| error.to_string())?;
    Ok((format!("{MADE}{text}"), packages))
}

/// Where the package `name` kept beside the package `api` comes from: the same
/// repository, or the folder next to its own.
fn source_beside(api: &serde_json::Value, name: &str) -> Result<Table, String> {
    let mut dependency = Table::new();
    if let Some(git) = api["source"]
        .as_str()
        .and_then(|source| source.strip_prefix("git+"))
    {
        let git = git.split('#').next().unwrap_or(git);
        let (url, query) = git.split_once('?').unwrap_or((git, ""));
        dependency.insert("git".into(), url.into());
        for (key, value) in query.split('&').filter_map(|pair| pair.split_once('=')) {
            dependency.insert(key.into(), value.into());
        }
        return Ok(dependency);
    }
    let folder = api["manifest_path"]
        .as_str()
        .map(Path::new)
        .and_then(Path::parent)
        .and_then(Path::parent)
        .ok_or_else(|| format!("cargo metadata does not say where {name}'s API is"))?;
    dependency.insert("path".into(), slashes(&folder.join(name)).into());
    Ok(dependency)
}

fn in_project(config: &ConfigManager) -> bool {
    config
        .get(NAMESPACE, OWNER, ENTRY_FILES)
        .ok()
        .is_some_and(|value| value.as_str().is_ok_and(|value| value == IN_PROJECT))
}

fn register(config: &'static ConfigManager) {
    let schema = NamespaceSchema::new("Platforms", "How the game is built for each platform")
        .setting(
            ENTRY_FILES,
            SchemaEntry::new(
                "Where each platform writes the game's entry point, pmain.rs. Hidden: in the \
                 build folder, made anew by every build. In the project: \
                 platforms/<platform>/pmain.rs, yours to change once you remove its generated \
                 marker",
                HIDDEN,
            )
            .label("Entry Files")
            .page("Build")
            .field_type(FieldType::Dropdown {
                options: vec![
                    DropdownOption::new("Hidden", HIDDEN),
                    DropdownOption::new("In the project", IN_PROJECT),
                ],
            })
            .validator(Validator::StringOneOf(vec![
                HIDDEN.into(),
                IN_PROJECT.into(),
            ])),
        );
    let _ = config.register(NAMESPACE, OWNER, schema);
}

pulsar_plugins::inventory::submit! {
    pulsar_settings::project::ProjectSettingsRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "platforms.settings",
        register,
    }
}

fn prepare_in(
    root: &Path,
    folder: &Path,
    entry: &Entry,
    in_project: bool,
) -> Result<PathBuf, String> {
    let sources = root.join("src");
    if let Some((_, file)) = MODULES
        .iter()
        .find(|(_, file)| !virtual_fs::is_file(&sources.join(file)))
    {
        return Err(format!(
            "The project has no src/{file}: turn on the configuration's \"Regenerate core \
             project files\" step"
        ));
    }
    create(folder)?;
    let (path, from_entry) = if in_project {
        // Relative, so that the file means the same in every checkout.
        let path = root.join("platforms").join(entry.platform).join(ENTRY_FILE);
        (path, "../../src".to_owned())
    } else {
        (folder.join(ENTRY_FILE), slashes(&sources))
    };
    let key = ContentKey::load_or_create(root).map_err(|error| error.to_string())?;
    let ours = match virtual_fs::read_to_string(&path) {
        Ok(text) => text.contains(MARKER),
        Err(_) => true,
    };
    if ours {
        if let Some(parent) = path.parent() {
            create(parent)?;
        }
        write(&path, &source(entry, &from_entry, &key))?;
    }

    let project = root.join(MANIFEST);
    let text = virtual_fs::read_to_string(&project)
        .map_err(|error| format!("{}: {error}", project.display()))?;
    let has_build_script = virtual_fs::is_file(&root.join("build.rs"));
    let manifest = entry_manifest(&text, root, &path, entry.kind, has_build_script)
        .map_err(|error| format!("{}: {error}", project.display()))?;
    let made = folder.join(MANIFEST);
    write(&made, &manifest)?;
    // The versions the project is locked to.
    if let Ok(lock) = virtual_fs::read_to_string(&root.join(LOCK)) {
        write(&folder.join(LOCK), &lock)?;
    }
    Ok(made)
}

/// `pmain.rs`, with the engine's modules under `sources`.
fn source(entry: &Entry, sources: &str, key: &ContentKey) -> String {
    let modules: String = MODULES
        .iter()
        .map(|(name, file)| format!("#[path = \"{sources}/{file}\"]\nmod {name};\n"))
        .collect();
    let key: Vec<String> = key.0.iter().map(|byte| format!("0x{byte:02x}")).collect();
    let main = (entry.main)(&key.join(", "));
    format!(
        "//! The game's entry point on {platform}.  {MARKER}\n//!\n\
         //! Made by every build for it; remove the marker above to keep your changes.\n\n\
         {attributes}{modules}\n{main}",
        platform = entry.platform,
        attributes = match entry.attributes {
            "" => String::new(),
            attributes => format!("{attributes}\n\n"),
        }
    )
}

/// The manifest of the package: `project`'s, with `entry` as a library in place
/// of its targets and every path made to mean the same from elsewhere. A
/// program is named after the package, so that it does not collide with the
/// project's library in the same target directory.
fn entry_manifest(
    project: &str,
    root: &Path,
    entry: &Path,
    kind: EntryKind,
    has_build_script: bool,
) -> Result<String, String> {
    let mut project: Table = toml::from_str(project).map_err(|error| error.to_string())?;
    let mut package = match project.remove("package") {
        Some(Value::Table(package)) => package,
        _ => return Err("it has no [package]".to_owned()),
    };
    if let Some((key, _)) = package
        .iter()
        .find(|(_, value)| value.get("workspace").is_some())
    {
        return Err(format!(
            "package.{key} is inherited from a workspace, which a platform's package cannot follow"
        ));
    }
    for gone in ["workspace", "readme", "license-file", "default-run"] {
        package.remove(gone);
    }
    for targets in ["autobins", "autoexamples", "autotests", "autobenches"] {
        package.insert(targets.into(), false.into());
    }
    match package.get("build") {
        Some(Value::String(script)) => {
            let script = absolute(root, script);
            package.insert("build".into(), script.into());
        }
        None if has_build_script => {
            package.insert("build".into(), absolute(root, "build.rs").into());
        }
        _ => {}
    }
    if let Some(Value::Table(metadata)) = package.get_mut("metadata")
        && let Some(Value::Table(android)) = metadata.get_mut("android")
    {
        for key in ["assets", "resources", "runtime_libs"] {
            absolute_value(root, android.get_mut(key));
        }
        if let Some(Value::Table(signing)) = android.get_mut("signing") {
            for (_, profile) in signing.iter_mut() {
                absolute_value(root, profile.get_mut("path"));
            }
        }
    }

    let name = package
        .get("name")
        .and_then(Value::as_str)
        .ok_or("its package has no name")?
        .to_owned();
    let mut made = Table::new();
    made.insert("package".into(), package.into());
    let mut target = Table::new();
    target.insert("path".into(), slashes(entry).into());
    match kind {
        EntryKind::Program => {
            target.insert("name".into(), format!("{name}_game").into());
            made.insert("bin".into(), Value::Array(vec![target.into()]));
        }
        EntryKind::Library => {
            target.insert("crate-type".into(), Value::Array(vec!["cdylib".into()]));
            made.insert("lib".into(), target.into());
        }
    }
    for name in [
        "dependencies",
        "build-dependencies",
        "target",
        "features",
        "patch",
        "replace",
        "profile",
        "lints",
    ] {
        if let Some(mut value) = project.remove(name) {
            match (name, &mut value) {
                ("dependencies" | "build-dependencies" | "replace", Value::Table(table)) => {
                    dependencies(root, table)?;
                }
                ("patch", Value::Table(sources)) => {
                    for (_, source) in sources.iter_mut() {
                        if let Value::Table(table) = source {
                            dependencies(root, table)?;
                        }
                    }
                }
                ("target", Value::Table(targets)) => {
                    for (_, target) in targets.iter_mut() {
                        let Value::Table(target) = target else {
                            continue;
                        };
                        target.remove("dev-dependencies");
                        for kind in ["dependencies", "build-dependencies"] {
                            if let Some(Value::Table(table)) = target.get_mut(kind) {
                                dependencies(root, table)?;
                            }
                        }
                    }
                }
                _ => {}
            }
            made.insert(name.into(), value);
        }
    }
    // A workspace of its own, wherever the target directory is.
    let mut workspace = Table::new();
    if let Some(resolver) = project
        .get("workspace")
        .and_then(|workspace| workspace.get("resolver"))
    {
        workspace.insert("resolver".into(), resolver.clone());
    }
    made.insert("workspace".into(), workspace.into());
    let made = toml::to_string(&made).map_err(|error| error.to_string())?;
    Ok(format!("{MADE}{made}"))
}

/// Make the `path`s of a table of dependencies absolute.
fn dependencies(root: &Path, table: &mut Table) -> Result<(), String> {
    for (name, dependency) in table.iter_mut() {
        if dependency.get("workspace").is_some() {
            return Err(format!(
                "{name} is inherited from a workspace, which a platform's package cannot follow"
            ));
        }
        if let Value::Table(dependency) = dependency {
            absolute_value(root, dependency.get_mut("path"));
        }
    }
    Ok(())
}

fn absolute_value(root: &Path, value: Option<&mut Value>) {
    if let Some(Value::String(path)) = value {
        *path = absolute(root, path);
    }
}

fn absolute(root: &Path, path: &str) -> String {
    slashes(&root.join(path))
}

fn slashes(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn create(folder: &Path) -> Result<(), String> {
    virtual_fs::create_dir_all(folder).map_err(|error| format!("{}: {error}", folder.display()))
}

/// Write `text`, leaving a file that already holds it as it is: Cargo tells a
/// changed source by its time.
fn write(path: &Path, text: &str) -> Result<(), String> {
    if virtual_fs::read_to_string(path).is_ok_and(|held| held == text) {
        return Ok(());
    }
    virtual_fs::write_file(path, text.as_bytes())
        .map_err(|error| format!("{}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: Entry = Entry {
        platform: "somewhere",
        kind: EntryKind::Library,
        attributes: "",
        main: |_| "fn app() {}\n".to_owned(),
    };

    const PROJECT: &str = r#"
[package]
name = "game"
version = "0.1.0"
edition = "2021"

[lib]
path = "src/lib.rs"

[dependencies]
scripts = { path = "scripts/game_scripts" }
tracing = "0.1"

[dev-dependencies]
image = "0.25"

[patch."https://example.invalid/x"]
x = { path = "vendor/x" }
"#;

    fn project(root: &Path) {
        for (_, file) in MODULES {
            let path = root.join("src").join(file);
            create(path.parent().unwrap()).unwrap();
            write(&path, "").unwrap();
        }
        write(&root.join(MANIFEST), PROJECT).unwrap();
    }

    #[test]
    fn the_package_is_the_projects_with_an_entry_of_its_own() {
        let root = Path::new("/p");
        let made = entry_manifest(
            PROJECT,
            root,
            Path::new("/t/pmain.rs"),
            EntryKind::Library,
            false,
        )
        .unwrap();
        let made: Table = toml::from_str(&made).unwrap();
        assert_eq!(made["lib"]["path"].as_str(), Some("/t/pmain.rs"));
        assert_eq!(made["lib"]["crate-type"][0].as_str(), Some("cdylib"));
        assert_eq!(
            made["dependencies"]["scripts"]["path"].as_str(),
            Some(slashes(&root.join("scripts/game_scripts")).as_str())
        );
        assert_eq!(
            made["patch"]["https://example.invalid/x"]["x"]["path"].as_str(),
            Some(slashes(&root.join("vendor/x")).as_str())
        );
        assert!(made.get("dev-dependencies").is_none());
        assert!(made.get("workspace").is_some());
    }

    #[test]
    fn a_hidden_entry_leaves_the_project_as_it_was() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().join("game");
        project(&root);
        let made = folder.path().join("made");
        prepare_in(&root, &made, &APP, false).unwrap();
        assert!(virtual_fs::is_file(&made.join(ENTRY_FILE)));
        assert!(!virtual_fs::is_dir(&root.join("platforms")));
        assert_eq!(
            virtual_fs::read_to_string(&root.join(MANIFEST)).unwrap(),
            PROJECT
        );
    }

    #[test]
    fn an_entry_kept_in_the_project_is_the_users_once_unmarked() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().join("game");
        project(&root);
        let made = folder.path().join("made");
        prepare_in(&root, &made, &APP, true).unwrap();
        let entry = root.join("platforms/somewhere").join(ENTRY_FILE);
        let written = virtual_fs::read_to_string(&entry).unwrap();
        assert!(
            written.contains("\"../../src/engine_main.rs\""),
            "{written}"
        );
        write(&entry, "// mine").unwrap();
        prepare_in(&root, &made, &APP, true).unwrap();
        assert_eq!(virtual_fs::read_to_string(&entry).unwrap(), "// mine");
    }

    #[test]
    fn a_game_builds_the_implementations_its_apis_load_from_where_they_come() {
        let metadata = serde_json::json!({
            "packages": [
                {"name": "scenedb_api", "id": "s", "source": null,
                 "manifest_path": "/e/scenedb/crates/scenedb_api/Cargo.toml"},
                {"name": "profiling_api", "id": "p",
                 "source": "git+https://example.invalid/prof?rev=abc#abcdef",
                 "manifest_path": "/c/prof/crates/profiling_api/Cargo.toml"},
            ],
            "resolve": {"nodes": [{"id": "s", "features": ["default", "gpu", "reflection"]}]},
        });
        let (text, packages) =
            with_implementations("[package]\nname = \"game\"\n", &metadata).unwrap();
        assert_eq!(packages, ["game", "scenedb_impl", "profiling_impl"]);
        let made: Table = toml::from_str(&text).unwrap();
        let scenedb = &made["dependencies"]["scenedb_impl"];
        assert_eq!(
            scenedb["path"].as_str(),
            Some(slashes(&Path::new("/e/scenedb/crates").join("scenedb_impl")).as_str())
        );
        assert_eq!(scenedb["features"].as_array().unwrap().len(), 2);
        let profiling = &made["dependencies"]["profiling_impl"];
        assert_eq!(
            profiling["git"].as_str(),
            Some("https://example.invalid/prof")
        );
        assert_eq!(profiling["rev"].as_str(), Some("abc"));
    }

    #[test]
    fn a_program_is_a_binary_beside_the_projects_library() {
        let made = entry_manifest(
            PROJECT,
            Path::new("/p"),
            Path::new("/t/pmain.rs"),
            EntryKind::Program,
            false,
        )
        .unwrap();
        let made: Table = toml::from_str(&made).unwrap();
        assert_eq!(made["bin"][0]["name"].as_str(), Some("game_game"));
        assert!(made.get("lib").is_none());
    }
}
