//! The package a platform has Cargo build for a game.
//!
//! A project holds a game but no entry point for a platform: an executable
//! here, a library an app loads there. Before a build the target's platform
//! plugin calls [`prepare`], which makes a package in the target directory:
//! a minimal `pmain.rs` of the platform's over the game library the project
//! generator wrote (`.pulsar/build/game`), with the project's patches,
//! profiles and lockfile. The project's own files are not touched.
//!
//! `pmain.rs` is made anew in the build folder by every build, or, when the
//! project's "Entry Files" setting asks for it, kept in the project at
//! `platforms/<platform>/pmain.rs`, where removing its generated marker makes
//! it the user's.

use std::collections::BTreeSet;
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

/// The feature that builds a program whose code the editor can change while it
/// runs (`pulsar_hot_reload::FEATURE`). Only a program has it, and only Build &
/// Run turns it on.
const HOT_RELOAD: &str = "hot-reload";
/// How a program built with [`HOT_RELOAD`] is linked. The editor finds the
/// program's functions by name, so all are there, each has an address of its
/// own, and `main` tells where the system loaded it. `/OPT:NOREF` with debug
/// information turns incremental linking on in MSVC's linker unless it is
/// refused: it puts padding between the parts of a section, which breaks the
/// lists `linkme` makes of one, and jumps in front of the functions.
const BUILD_SCRIPT: &str = r#"fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var_os("CARGO_FEATURE_HOT_RELOAD").is_none() {
        return;
    }
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|env| env == "msvc");
    let arguments: &[&str] = if msvc {
        &["/EXPORT:main", "/OPT:NOREF,NOICF", "/INCREMENTAL:NO", "/DEBUG:FULL"]
    } else {
        &["-Wl,--export-dynamic-symbol=main", "-Wl,--no-gc-sections"]
    };
    for argument in arguments {
        println!("cargo:rustc-link-arg-bins={argument}");
    }
}
"#;
const BUILD_SCRIPT_FILE: &str = "build.rs";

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
/// The project's record of the engine it was generated from, with the engine's
/// lockfile at [`ENGINE_LOCK`] (`pulsar_project::sdk::mirror::MirrorRecord`).
const ENGINE_RECORD: &str = ".pulsar/sdk/sdk.json";
const ENGINE_LOCK: &str = "/index/lock";
const METADATA_TIMEOUT: Duration = Duration::from_secs(120);
/// The generated game library the entry package depends on, and how `pmain.rs`
/// names it.
const GAME_DIR: &str = ".pulsar/build/game";
const GAME: &str = "game";
/// The engine crates `pmain.rs` names, from the project's workspace. The one
/// made here no longer starts its log with `tracing-subscriber`, but a project
/// that keeps its own from before does.
const ENTRY_DEPENDENCIES: [&str; 3] = ["pulsar_game", "tracing", "tracing-subscriber"];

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
    /// A dedicated server: a program made of the game without its default
    /// features, so without what draws it.
    Server,
}

/// The entry point a platform gives a game.
#[derive(Clone, Copy)]
pub struct Entry {
    /// The platform's folder name: `"windows"`.
    pub platform: &'static str,
    pub kind: EntryKind,
    /// The crate's inner attributes, at the top of `pmain.rs`; empty for none.
    pub attributes: &'static str,
    /// The code of `pmain.rs` after its attributes, given the elements of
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
{first}    let log = pulsar_game::log::start();
    pulsar_game::standalone::set_game_version(env!("CARGO_PKG_VERSION"));

    tracing::info!("Starting {{}}", env!("CARGO_PKG_NAME"));

    // The project's content key (`.pulsar/content.key`): opens the packed
    // content next to the executable.
    pulsar_game::standalone::install_content_key(pulsar_game::standalone::ContentKey([
        {key}
    ]));

    // Content discovery, `game::setup`, then the window (or a
    // headless run: `--headless --frames N`, `--content DIR`).
    let code = pulsar_game::standalone::run(game::setup);
    drop(log);
    std::process::exit(code);
}}
"#
    )
}

/// The dedicated server of every platform a server runs on.
const SERVER: Entry = Entry {
    platform: "server",
    kind: EntryKind::Server,
    attributes: "",
    main: server_main,
};

/// The `main` of a game's dedicated server (`pulsar_game::server`).
fn server_main(key: &str) -> String {
    format!(
        r#"fn main() {{
    // The project's content key (`.pulsar/content.key`): opens the packed
    // content next to the executable.
    pulsar_game::standalone::install_content_key(pulsar_game::standalone::ContentKey([
        {key}
    ]));

    // Content discovery, `game::setup`, then the level, for players who join.
    // `--help` lists the options.
    std::process::exit(pulsar_game::server::run(game::setup));
}}
"#
    )
}

/// Make the package of the dedicated server of the project of `context`.
pub fn prepare_server(context: &TargetContext<'_>) -> Result<Preparation, String> {
    prepare(context, &SERVER)
}

/// The executable [`prepare_server`]'s package builds for the game `name`.
pub fn server_program(name: &str) -> String {
    format!("{name}-server")
}

/// Make the package to build for the project of `context`, with `entry`.
pub fn prepare(context: &TargetContext<'_>, entry: &Entry) -> Result<Preparation, String> {
    let root = std::path::absolute(context.project_root)
        .map_err(|error| format!("{}: {error}", context.project_root.display()))?;
    let target = target_directory(&root)?;
    let folder = target.join(FOLDER).join(entry.platform);
    let manifest = prepare_in(&root, &folder, entry, in_project(global_config()))?;
    let packages = add_implementations(&root, &manifest, context.platform)?;
    // After the last `cargo metadata` that does not know the implementations:
    // Cargo drops what nothing depends on from a lockfile it reads.
    lock_like_the_engine(&root, &folder)?;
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
pub fn add_implementations(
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
    // wasm32 loads no libraries: the game links its implementations in.
    let linked = platform
        .triple()
        .is_some_and(|triple| triple.starts_with("wasm32"));
    let (text, packages) = with_implementations(&text, &metadata, linked)?;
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
    linked: bool,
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
        let package = LINKED_PACKAGES
            .iter()
            .find(|(name, _)| linked && *name == implementation)
            .map_or(implementation, |(_, package)| *package);
        let mut dependency = source_beside(found, package)?;
        if package != implementation {
            dependency.insert("package".into(), package.into());
        }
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
        packages.push(package.to_owned());
    }
    if !packages.is_empty() {
        packages.insert(0, own);
    }
    let text = toml::to_string(&made).map_err(|error| error.to_string())?;
    Ok((format!("{MADE}{text}"), packages))
}

/// An implementation that is a `cdylib` alone, which Cargo never links, and the
/// package that builds its sources as an `rlib` for a game that links them in.
const LINKED_PACKAGES: [(&str, &str); 1] = [(IMPLEMENTATION_LIBRARIES[1], "profiling_impl_web")];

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
    let read = |path: PathBuf| {
        virtual_fs::read_to_string(&path).map_err(|error| {
            format!(
                "{}: {error} (turn on the configuration's \"Regenerate core project files\" \
                 step)",
                path.display()
            )
        })
    };
    let workspace = read(root.join(MANIFEST))?;
    let game = read(root.join(GAME_DIR).join(MANIFEST))?;
    create(folder)?;
    let path = if in_project {
        root.join("platforms").join(entry.platform).join(ENTRY_FILE)
    } else {
        folder.join(ENTRY_FILE)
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
        write(&path, &source(entry, &key))?;
    }

    if entry.kind == EntryKind::Program {
        write(&folder.join(BUILD_SCRIPT_FILE), BUILD_SCRIPT)?;
    }
    let manifest = entry_manifest(&workspace, &game, root, &path, entry.kind)?;
    let made = folder.join(MANIFEST);
    write(&made, &manifest)?;
    // The versions the project is locked to.
    if let Ok(lock) = virtual_fs::read_to_string(&root.join(LOCK)) {
        write(&folder.join(LOCK), &lock)?;
    }
    Ok(made)
}

/// Write the lockfile of the package in `folder`: the project's, and the
/// engine's entry for every crate the project's does not have. The
/// implementation libraries and what only they use are such: without an entry
/// Cargo looks them up online in every build and takes the newest release,
/// not the one the engine is built with.
fn lock_like_the_engine(root: &Path, folder: &Path) -> Result<(), String> {
    let Ok(project) = virtual_fs::read_to_string(&root.join(LOCK)) else {
        return Ok(());
    };
    let engine = virtual_fs::read_to_string(&root.join(ENGINE_RECORD))
        .ok()
        .and_then(|record| serde_json::from_str::<serde_json::Value>(&record).ok())
        .and_then(|record| Some(record.pointer(ENGINE_LOCK)?.as_str()?.to_owned()));
    let Some(engine) = engine else {
        tracing::debug!("{ENGINE_RECORD} holds no lockfile: the project's is used alone");
        return write(&folder.join(LOCK), &project);
    };
    write(&folder.join(LOCK), &completed_lock(&project, &engine)?)
}

/// `project` with the packages of `engine` whose names it does not have. By
/// name: another version of a crate the project locks would make the entries
/// that name it without a version ambiguous.
fn completed_lock(project: &str, engine: &str) -> Result<String, String> {
    let parse = |text: &str| -> Result<Table, String> {
        toml::from_str(text).map_err(|error| format!("{LOCK}: {error}"))
    };
    let mut lock = parse(project)?;
    let packages = lock
        .entry("package")
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .ok_or_else(|| format!("{LOCK}: `package` is not a list"))?;
    let name = |package: &Value| {
        package
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let held: BTreeSet<Option<String>> = packages.iter().map(name).collect();
    if let Some(Value::Array(engine)) = parse(engine)?.remove("package") {
        packages.extend(
            engine
                .into_iter()
                .filter(|package| !held.contains(&name(package))),
        );
    }
    toml::to_string(&lock).map_err(|error| error.to_string())
}

/// `pmain.rs`.
fn source(entry: &Entry, key: &ContentKey) -> String {
    let key: Vec<String> = key.0.iter().map(|byte| format!("0x{byte:02x}")).collect();
    let main = (entry.main)(&key.join(", "));
    format!(
        "//! The game's entry point on {platform}.  {MARKER}\n//!\n\
         //! Made by every build for it; remove the marker above to keep your changes.\n\n\
         {attributes}{main}",
        platform = entry.platform,
        attributes = match entry.attributes {
            "" => String::new(),
            attributes => format!("{attributes}\n\n"),
        }
    )
}

/// What the package depends on: the game, and the engine crates its `main`
/// calls, as the project's workspace has them.
fn entry_dependencies(
    workspace: &Table,
    game: &Table,
    name: &str,
    root: &Path,
    kind: EntryKind,
) -> Result<Table, String> {
    let provided = workspace
        .get("workspace")
        .and_then(|workspace| workspace.get("dependencies"));
    let mut dependencies = Table::new();
    let mut library = Table::new();
    library.insert("package".into(), name.into());
    library.insert("path".into(), slashes(&root.join(GAME_DIR)).into());
    if kind == EntryKind::Server {
        library.insert("default-features".into(), false.into());
    }
    dependencies.insert(GAME.into(), library.into());
    for dependency in ENTRY_DEPENDENCIES {
        let mut spec = match provided.and_then(|provided| provided.get(dependency)) {
            Some(Value::Table(spec)) => spec.clone(),
            Some(Value::String(version)) => {
                Table::from_iter([("version".to_owned(), version.clone().into())])
            }
            _ => return Err(format!("the project's workspace has no {dependency}")),
        };
        // The features the game asks of it.
        if let Some(features) = game
            .get("dependencies")
            .and_then(|own| own.get(dependency)?.get("features"))
        {
            spec.insert("features".into(), features.clone());
        }
        if kind == EntryKind::Server && dependency == "pulsar_game" {
            // Where a server may keep its world.
            let features = spec.entry("features").or_insert(Value::Array(Vec::new()));
            if let Value::Array(features) = features {
                features.push("postgres".into());
            }
        }
        absolute_value(root, spec.get_mut("path"));
        dependencies.insert(dependency.into(), spec.into());
    }
    Ok(dependencies)
}

/// The manifest of the package: `entry` over the game library, with what the
/// project's `workspace` manifest says about where crates come from and how
/// they are built. A program is named after the game with a suffix, so that it
/// does not collide with the project's own executable in the same target
/// directory.
fn entry_manifest(
    workspace: &str,
    game: &str,
    root: &Path,
    entry: &Path,
    kind: EntryKind,
) -> Result<String, String> {
    let parse = |text: &str| -> Result<Table, String> {
        toml::from_str(text).map_err(|error| error.to_string())
    };
    let mut workspace = parse(workspace)?;
    let game = parse(game)?;
    let package = |key: &str| {
        game.get("package")
            .and_then(|package| package.get(key))
            .and_then(Value::as_str)
            .ok_or_else(|| format!("the game crate has no package.{key}"))
    };
    let (name, version) = (package("name")?, package("version")?);

    let mut made = Table::new();
    let mut own = Table::new();
    let suffix = match kind {
        EntryKind::Server => "server",
        EntryKind::Program | EntryKind::Library => "entry",
    };
    own.insert("name".into(), format!("{name}_{suffix}").into());
    own.insert("version".into(), version.into());
    own.insert("edition".into(), "2021".into());
    own.insert("publish".into(), false.into());
    if kind == EntryKind::Program {
        own.insert("build".into(), BUILD_SCRIPT_FILE.into());
        let turns_on = Value::Array(vec![format!("pulsar_game/{HOT_RELOAD}").into()]);
        made.insert(
            "features".into(),
            Table::from_iter([(HOT_RELOAD.to_owned(), turns_on)]).into(),
        );
    }
    made.insert("package".into(), own.into());

    let mut target = Table::new();
    target.insert("path".into(), slashes(entry).into());
    match kind {
        EntryKind::Program => {
            target.insert("name".into(), format!("{name}_game").into());
            made.insert("bin".into(), Value::Array(vec![target.into()]));
        }
        EntryKind::Server => {
            target.insert("name".into(), server_program(name).into());
            made.insert("bin".into(), Value::Array(vec![target.into()]));
        }
        EntryKind::Library => {
            target.insert("name".into(), name.into());
            target.insert("crate-type".into(), Value::Array(vec!["cdylib".into()]));
            made.insert("lib".into(), target.into());
        }
    }

    let dependencies = entry_dependencies(&workspace, &game, name, root, kind)?;
    made.insert("dependencies".into(), dependencies.into());

    if let Some(Value::Table(mut patch)) = workspace.remove("patch") {
        for (_, source) in patch.iter_mut() {
            let Value::Table(source) = source else {
                continue;
            };
            for (_, spec) in source.iter_mut() {
                if let Value::Table(spec) = spec {
                    absolute_value(root, spec.get_mut("path"));
                }
            }
        }
        made.insert("patch".into(), patch.into());
    }
    if let Some(profile) = workspace.remove("profile") {
        made.insert("profile".into(), profile);
    }
    // A workspace of its own, wherever the target directory is.
    let mut own = Table::new();
    own.insert("resolver".into(), "2".into());
    made.insert("workspace".into(), own.into());
    let made = toml::to_string(&made).map_err(|error| error.to_string())?;
    Ok(format!("{MADE}{made}"))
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

    const WORKSPACE: &str = r#"
[workspace]
members = [".pulsar/build/game"]

[workspace.dependencies]
pulsar_game = { path = ".pulsar/sdk/pulsar_game" }
tracing = "0.1"
tracing-subscriber = "0.3"

[patch."https://example.invalid/x"]
x = { path = ".pulsar/sdk/x" }

[profile.release]
lto = "thin"
"#;

    const GAME_MANIFEST: &str = r#"
[package]
name = "star_fall"
version = "1.2.0"

[dependencies]
tracing-subscriber = { workspace = true, features = ["fmt"] }
"#;

    fn project(root: &Path) {
        create(&root.join(GAME_DIR)).unwrap();
        write(&root.join(MANIFEST), WORKSPACE).unwrap();
        write(&root.join(GAME_DIR).join(MANIFEST), GAME_MANIFEST).unwrap();
    }

    fn made(kind: EntryKind) -> Table {
        let made = entry_manifest(
            WORKSPACE,
            GAME_MANIFEST,
            Path::new("/p"),
            Path::new("/t/pmain.rs"),
            kind,
        )
        .unwrap();
        toml::from_str(&made).unwrap()
    }

    #[test]
    fn the_package_is_the_game_library_with_an_entry_of_its_own() {
        let made = made(EntryKind::Library);
        assert_eq!(made["lib"]["path"].as_str(), Some("/t/pmain.rs"));
        assert_eq!(made["lib"]["crate-type"][0].as_str(), Some("cdylib"));
        let root = Path::new("/p");
        let under = |rel: &str| slashes(&root.join(rel));
        let dependencies = &made["dependencies"];
        assert_eq!(dependencies["game"]["package"].as_str(), Some("star_fall"));
        assert_eq!(
            dependencies["game"]["path"].as_str(),
            Some(under(GAME_DIR).as_str())
        );
        assert_eq!(
            dependencies["pulsar_game"]["path"].as_str(),
            Some(under(".pulsar/sdk/pulsar_game").as_str())
        );
        // For a `pmain.rs` a project kept from before `pulsar_game::log`.
        assert_eq!(
            dependencies["tracing-subscriber"]["features"][0].as_str(),
            Some("fmt")
        );
        assert_eq!(
            made["patch"]["https://example.invalid/x"]["x"]["path"].as_str(),
            Some(under(".pulsar/sdk/x").as_str())
        );
        assert_eq!(made["profile"]["release"]["lto"].as_str(), Some("thin"));
        assert!(made.get("workspace").is_some());
    }

    #[test]
    fn only_a_program_can_be_built_for_hot_reload() {
        let program = made(EntryKind::Program);
        assert_eq!(
            program["features"][HOT_RELOAD][0].as_str(),
            Some("pulsar_game/hot-reload")
        );
        assert_eq!(program["package"]["build"].as_str(), Some("build.rs"));
        assert!(made(EntryKind::Library).get("features").is_none());
    }

    #[test]
    fn a_server_is_a_program_of_the_game_without_its_client() {
        let server = made(EntryKind::Server);
        assert_eq!(server["package"]["name"].as_str(), Some("star_fall_server"));
        assert_eq!(server["bin"][0]["name"].as_str(), Some("star_fall-server"));
        let of_the_game = |made: &Table| {
            made["dependencies"]["game"]
                .get("default-features")
                .and_then(Value::as_bool)
        };
        assert_eq!(of_the_game(&server), Some(false));
        assert_eq!(of_the_game(&made(EntryKind::Program)), None);
        let has_postgres = |made: &Table| {
            let features = made["dependencies"]["pulsar_game"].get("features");
            let features = features.and_then(Value::as_array);
            features.is_some_and(|all| all.contains(&"postgres".into()))
        };
        assert!(has_postgres(&server));
        assert!(!has_postgres(&made(EntryKind::Program)));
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
            WORKSPACE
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
        assert!(virtual_fs::read_to_string(&entry).unwrap().contains(MARKER));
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
            with_implementations("[package]\nname = \"game\"\n", &metadata, false).unwrap();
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
        assert!(profiling.get("package").is_none());

        // A game that links them in takes the profiler's rlib under the same name.
        let (text, packages) =
            with_implementations("[package]\nname = \"game\"\n", &metadata, true).unwrap();
        assert_eq!(packages, ["game", "scenedb_impl", "profiling_impl_web"]);
        let made: Table = toml::from_str(&text).unwrap();
        let profiling = &made["dependencies"]["profiling_impl"];
        assert_eq!(profiling["package"].as_str(), Some("profiling_impl_web"));
        assert_eq!(profiling["rev"].as_str(), Some("abc"));
    }

    #[test]
    fn what_the_project_does_not_lock_is_locked_as_the_engine_has_it() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().join("game");
        project(&root);
        let made = folder.path().join("made");
        let locked = |name: &str, version: &str| {
            format!("[[package]]\nname = \"{name}\"\nversion = \"{version}\"\n")
        };
        let own = format!("version = 4\n\n{}", locked("serde", "1.0.1"));
        write(&root.join(LOCK), &own).unwrap();
        prepare_in(&root, &made, &APP, false).unwrap();

        // Without the engine's lockfile the project's stays as it is.
        lock_like_the_engine(&root, &made).unwrap();
        let held = || virtual_fs::read_to_string(&made.join(LOCK)).unwrap();
        assert_eq!(held(), own);

        let engine = format!(
            "version = 4\n\n{}{}{}",
            locked("channel", "0.5.16"),
            locked("scenedb_impl", "0.1.0"),
            locked("serde", "1.0.2"),
        );
        create(&root.join(".pulsar/sdk")).unwrap();
        let record = serde_json::json!({"index": {"lock": engine}}).to_string();
        write(&root.join(ENGINE_RECORD), &record).unwrap();
        lock_like_the_engine(&root, &made).unwrap();
        let lock: Table = toml::from_str(&held()).unwrap();
        assert_eq!(lock["version"].as_integer(), Some(4));
        let packages: Vec<(&str, &str)> = lock["package"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| (p["name"].as_str().unwrap(), p["version"].as_str().unwrap()))
            .collect();
        assert_eq!(
            packages,
            [
                ("serde", "1.0.1"),
                ("channel", "0.5.16"),
                ("scenedb_impl", "0.1.0")
            ]
        );
        assert_eq!(
            virtual_fs::read_to_string(&root.join(LOCK)).unwrap(),
            own,
            "the project's own lockfile is not touched"
        );
    }

    #[test]
    fn a_program_is_a_binary_beside_the_projects_own() {
        let made = made(EntryKind::Program);
        assert_eq!(made["bin"][0]["name"].as_str(), Some("star_fall_game"));
        assert!(made.get("lib").is_none());
    }
}
