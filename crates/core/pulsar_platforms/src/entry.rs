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
const METADATA_TIMEOUT: Duration = Duration::from_secs(120);
/// The generated game library the entry package depends on, and how `pmain.rs`
/// names it.
const GAME_DIR: &str = ".pulsar/build/game";
const GAME: &str = "game";
/// The engine crates `pmain.rs` names, from the project's workspace.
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
{first}    tracing_subscriber::fmt()
        .with_env_filter(std::env::var("RUST_LOG").unwrap_or_else(|_| "info,psgc=warn".into()))
        .init();

    tracing::info!("Starting {{}}", env!("CARGO_PKG_NAME"));

    // The project's content key (`.pulsar/content.key`): opens the packed
    // content next to the executable.
    pulsar_game::standalone::install_content_key(pulsar_game::standalone::ContentKey([
        {key}
    ]));

    // Content discovery, `game::setup`, then the window (or a
    // headless run: `--headless --frames N`, `--content DIR`).
    std::process::exit(pulsar_game::standalone::run(game::setup));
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

    write(&folder.join(BUILD_SCRIPT_FILE), BUILD_SCRIPT)?;
    let manifest = entry_manifest(&workspace, &game, root, &path, entry.kind)?;
    let made = folder.join(MANIFEST);
    write(&made, &manifest)?;
    // The versions the project is locked to.
    if let Ok(lock) = virtual_fs::read_to_string(&root.join(LOCK)) {
        write(&folder.join(LOCK), &lock)?;
    }
    Ok(made)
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
    own.insert("name".into(), format!("{name}_entry").into());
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
        EntryKind::Library => {
            target.insert("name".into(), name.into());
            target.insert("crate-type".into(), Value::Array(vec!["cdylib".into()]));
            made.insert("lib".into(), target.into());
        }
    }

    let provided = workspace
        .get("workspace")
        .and_then(|workspace| workspace.get("dependencies"));
    let mut dependencies = Table::new();
    let mut library = Table::new();
    library.insert("package".into(), name.into());
    library.insert("path".into(), slashes(&root.join(GAME_DIR)).into());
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
        absolute_value(root, spec.get_mut("path"));
        dependencies.insert(dependency.into(), spec.into());
    }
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
    fn a_program_is_a_binary_beside_the_projects_own() {
        let made = made(EntryKind::Program);
        assert_eq!(made["bin"][0]["name"].as_str(), Some("star_fall_game"));
        assert!(made.get("lib").is_none());
    }
}
