//! Builds each installed plugin as a library of its own and installs it where
//! the editor loads it.
//!
//! A plugin's root crate (`pulsar-plugin.toml`, `root`) is the library: built
//! with its `dll` feature it is a `cdylib` that exports the plugin's descriptor
//! and registrations and attaches its copy of Helio, the parking lot and the
//! world crates to the host's (`plugin_editor_api::export_library_plugin!`,
//! `export_plugin_build!`). Each plugin's own repository builds and releases its
//! library the same way (`cargo build -p <root> --release --features dll`);
//! this tool builds all of them together with the editor.
//!
//! ```text
//! cargo run -p plugin_builder -- [--release] [--only <id>,..] [--out <dir>] [--no-host] [--check]
//!     [--with <package>]..
//!
//! With `--no-host`, the programs of the `--with` packages are copied beside the
//! shared libraries.
//! cargo run -p plugin_builder -- [--release] --plugin-dir <folder>.. --out <dir>
//!     [--within <folder> [--skip <path>]..] [--lock <Cargo.lock>] [--resolve <dir>]
//! ```
//!
//! 1. Reads every `plugins/vendor/*/pulsar-plugin.toml` (every plugin but
//!    `render_bps`, which the editor links: `plugins/linked`).
//! 2. Builds the editor and every plugin root with `--features <root>/dll` in one
//!    cargo invocation, so the editor and its libraries resolve the engine's
//!    crates with the same features: the plugin loader refuses a library built
//!    against another layout (`--no-host` builds only the libraries).
//! 3. Copies each library to `<install>/plugins/editor/<root>.<ext>` and
//!    registers it in the install's integrity manifest and lock
//!    (`pulsar_install_layout`), and unregisters a library this tool installed
//!    earlier whose plugin is gone. `<install>` is the directory of the editor
//!    executable that was built, unless `PULSAR_INSTALL_DIR` is set (the engine
//!    honors it first) or `--out` is given. Each file is then checked against the
//!    manifest the way the engine checks it.
//!
//! `--check` builds and writes nothing: it fails when a plugin root is not set up
//! to build as a library (no `dll` feature, or no `cdylib` crate type).
//!
//! Every run warns about a plugin root whose manifest does not set `repository`.
//!
//! `--plugin-dir <folder>` (repeatable, with `--out`) builds a project's own
//! plugin instead, which the editor runs for a project whose plugins the user
//! allowed (`pulsar_project::local_plugins::editor`): the folder is copied under
//! `plugins/.project/` and listed in the workspace's members for this build
//! only (both are undone when it ends, `Cargo.lock` too, and after a kill by the
//! next build or editor start; refused while either has uncommitted changes), because a library
//! only loads into an editor when it was built in the same workspace. A plugin
//! that would change the features of a package the editor already builds is
//! refused before anything is built.
//!
//! A plugin of a package from GitHub comes with more flags. `--within` copies
//! the whole package folder that holds the plugins, but for each `--skip`
//! (its content and samples). `--lock` is the `Cargo.lock` the workspace
//! starts from for this build, and the build runs `--locked`, so it compiles
//! exactly what that names. `--resolve <dir>` builds nothing: it runs `cargo
//! metadata`, which runs no build script, and writes `metadata.json` and the
//! resolved `Cargo.lock` there, for the editor to check before it builds.

use std::collections::BTreeSet;
use std::env::consts::DLL_PREFIX;
use std::error::Error;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use engine_fs::edit_journal::{uncommitted_changes, EditJournal, Recovery};
use engine_fs::virtual_fs;
use plugin_builder::{
    cargo, mirrored_features, repo_root, shared_features_changed, splice_members, strip_members,
    EDITOR_PACKAGE, FEATURE_PIN, IMPLEMENTATION_LIBRARIES, SHARED_LIBRARIES, STAGE_DIR,
};
use pulsar_install_layout::{plugin_library_extension, InstallLayout, PluginRecord};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// Plugins the editor links into its binary instead of loading.
const LINKED: &[&str] = &["pulsar.render_graph"];

/// The `repo_url` of a record this tool installs: `local:<plugin id>`.
const RECORD_PREFIX: &str = "local:";

/// One installed plugin, as its descriptor and root crate say.
struct Plugin {
    id: String,
    name: String,
    /// The root crate's package name.
    root: String,
    /// The root's manifest.
    manifest: PathBuf,
    /// Whether the root builds as a library: a `dll` feature and a `cdylib` crate type.
    library_ready: bool,
    /// Whether the root manifest sets `package.repository`.
    has_repository: bool,
}

struct Options {
    release: bool,
    only: Option<BTreeSet<String>>,
    out: Option<PathBuf>,
    with_host: bool,
    check: bool,
    /// Packages built in the same invocation, so that their types are the
    /// libraries' (`load_tester`).
    with: Vec<String>,
    /// Folders of project plugins to build instead of the engine's.
    plugin_dirs: Vec<PathBuf>,
    /// The folder copied for them, when they are part of a package.
    within: Option<PathBuf>,
    /// Folders of [`Self::within`] that are not copied.
    skip: Vec<PathBuf>,
    /// The `Cargo.lock` their build starts from and may not change.
    lock: Option<PathBuf>,
    /// Only resolve, and write what resolved here.
    resolve: Option<PathBuf>,
}

fn parse_options() -> Result<Options> {
    let mut options = Options {
        release: false,
        only: None,
        out: None,
        with_host: true,
        check: false,
        with: Vec::new(),
        plugin_dirs: Vec::new(),
        within: None,
        skip: Vec::new(),
        lock: None,
        resolve: None,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--release" => options.release = true,
            "--no-host" => options.with_host = false,
            "--check" => options.check = true,
            "--with" => options
                .with
                .push(args.next().ok_or("--with needs a package")?),
            "--only" => {
                let list = args.next().ok_or("--only needs a plugin id list")?;
                options.only = Some(list.split(',').map(str::to_owned).collect());
            }
            "--out" => options.out = Some(args.next().ok_or("--out needs a directory")?.into()),
            "--plugin-dir" => options
                .plugin_dirs
                .push(args.next().ok_or("--plugin-dir needs a folder")?.into()),
            "--within" => {
                options.within = Some(args.next().ok_or("--within needs a folder")?.into());
            }
            "--skip" => options
                .skip
                .push(args.next().ok_or("--skip needs a path")?.into()),
            "--lock" => options.lock = Some(args.next().ok_or("--lock needs a file")?.into()),
            "--resolve" => {
                options.resolve = Some(args.next().ok_or("--resolve needs a directory")?.into());
            }
            other => return Err(format!("unknown argument `{other}`").into()),
        }
    }
    Ok(options)
}

/// Every plugin under `plugins/vendor`, by its descriptor, in id order.
fn discover(root: &Path) -> Result<Vec<Plugin>> {
    let vendor = root.join("plugins").join("vendor");
    let mut plugins = Vec::new();
    for entry in virtual_fs::list_dir(&vendor)? {
        let dir = vendor.join(&entry.name);
        if !entry.is_dir || !virtual_fs::is_file(&dir.join("pulsar-plugin.toml")) {
            continue;
        }
        plugins.push(read_plugin(&dir)?);
    }
    plugins.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(plugins)
}

/// The plugin in `dir`, by its descriptor and root manifest.
fn read_plugin(dir: &Path) -> Result<Plugin> {
    let descriptor = dir.join("pulsar-plugin.toml");
    let text = virtual_fs::read_to_string(&descriptor)?;
    let table: toml::Table = text
        .parse()
        .map_err(|e| format!("{}: {e}", descriptor.display()))?;
    let field = |key: &str| -> Result<String> {
        Ok(table
            .get(key)
            .and_then(toml::Value::as_str)
            .ok_or_else(|| format!("{}: no `{key}`", descriptor.display()))?
            .to_owned())
    };
    let (id, name, root_crate) = (field("id")?, field("name")?, field("root")?);

    let manifest = dir.join("Cargo.toml");
    let manifest_text = virtual_fs::read_to_string(&manifest)?;
    let manifest_table: toml::Table = manifest_text
        .parse()
        .map_err(|e| format!("{}: {e}", manifest.display()))?;
    let package = manifest_table
        .get("package")
        .and_then(|package| package.get("name"))
        .and_then(toml::Value::as_str);
    if package != Some(root_crate.as_str()) {
        return Err(format!(
            "{}: root `{root_crate}` is not the package in {} ({package:?})",
            descriptor.display(),
            dir.display()
        )
        .into());
    }
    let has_dll_feature = manifest_table
        .get("features")
        .and_then(toml::Value::as_table)
        .is_some_and(|features| features.contains_key("dll"));
    let has_cdylib = manifest_table
        .get("lib")
        .and_then(|lib| lib.get("crate-type"))
        .and_then(toml::Value::as_array)
        .is_some_and(|types| types.iter().any(|t| t.as_str() == Some("cdylib")));
    Ok(Plugin {
        id,
        name,
        root: root_crate,
        manifest,
        library_ready: has_dll_feature && has_cdylib,
        has_repository: sets_repository(&manifest_table),
    })
}

/// Whether the manifest sets `package.repository`, as an address or inherited from its workspace.
fn sets_repository(manifest: &toml::Table) -> bool {
    match manifest
        .get("package")
        .and_then(|package| package.get("repository"))
    {
        Some(toml::Value::String(address)) => !address.trim().is_empty(),
        Some(toml::Value::Table(inherited)) => {
            inherited.get("workspace").and_then(toml::Value::as_bool) == Some(true)
        }
        _ => false,
    }
}

/// Warns, without failing the build, about each plugin whose root manifest names no
/// repository: nothing else says where its source is or where to report a problem.
fn warn_without_repository<'a>(plugins: impl IntoIterator<Item = &'a Plugin>) {
    for plugin in plugins {
        if !plugin.has_repository {
            eprintln!(
                "[plugin_builder] warning: {} ({}): `repository` is not set under [package]",
                plugin.id,
                plugin.manifest.display()
            );
        }
    }
}

/// A library cargo built, and where.
struct Built {
    /// The root crate's package name.
    root: String,
    file: PathBuf,
}

struct BuildOutput {
    libraries: Vec<Built>,
    /// The shared libraries cargo built (`SHARED_LIBRARIES`).
    shared: Vec<PathBuf>,
    /// The directory of the editor executable, when the editor was built.
    editor_dir: Option<PathBuf>,
    /// The programs of the `--with` packages.
    programs: Vec<PathBuf>,
}

/// The package name in a cargo package id: `path+file:///.../fog#fog_plugin@0.1.0`, or
/// `path+file:///.../input_plugin#0.1.0` when the directory is named like the package
/// (the name is then the last path segment).
fn package_of(id: &str) -> &str {
    let (location, tail) = id.rsplit_once('#').unwrap_or((id, ""));
    match tail.split_once('@') {
        Some((name, _version)) => name,
        None => location.rsplit('/').next().unwrap_or_default(),
    }
}

/// Builds the libraries (and the editor), reading cargo's artifact messages.
fn build(plugins: &[&Plugin], options: &Options) -> Result<BuildOutput> {
    let mut command = cargo();
    command.args(["build", "--message-format=json-render-diagnostics"]);
    // What was checked before is what gets compiled.
    if options.lock.is_some() {
        command.arg("--locked");
    }
    if options.release {
        command.arg("--release");
    }
    let mut selection: Vec<&str> = Vec::new();
    if options.with_host {
        selection.push(EDITOR_PACKAGE);
    }
    selection.extend(SHARED_LIBRARIES);
    selection.extend(IMPLEMENTATION_LIBRARIES);
    // The pinned feature set of the shared libraries: part of every build, with or without the editor.
    selection.push(FEATURE_PIN);
    selection.extend(plugins.iter().map(|plugin| plugin.root.as_str()));
    selection.extend(options.with.iter().map(String::as_str));
    for package in &selection {
        command.args(["-p", package]);
    }
    let mut features: Vec<String> = plugins
        .iter()
        .map(|plugin| format!("{}/dll", plugin.root))
        .collect();
    features.extend(mirrored_features(&selection, &features, false)?);
    if !features.is_empty() {
        command.args(["--features", &features.join(",")]);
    }
    // `cargo run -p plugin_builder` sets the tool's own package variables (`CARGO_MANIFEST_DIR`,
    // `CARGO_PKG_*`, ...) for it, and a child cargo inherits them. Build scripts declare some of them as inputs
    // (`ring`'s does: `rerun-if-env-changed`) and cargo compares those against its own environment, so a build
    // started from here would differ from a plain `cargo build` or `cargo run --release` of the editor: every
    // switch between the two reran `ring` and rebuilt everything above it, the shared libraries included.
    for (name, _) in std::env::vars_os() {
        let Some(name) = name.to_str() else { continue };
        let package_variable = name == "CARGO_MANIFEST_DIR"
            || name == "CARGO_MANIFEST_PATH"
            || name == "CARGO_CRATE_NAME"
            || name == "CARGO_BIN_NAME"
            || name == "CARGO_PRIMARY_PACKAGE"
            || name.starts_with("CARGO_PKG_")
            || name.starts_with("CARGO_BIN_EXE_");
        if package_variable {
            command.env_remove(name);
        }
    }
    command.stdout(Stdio::piped()).stderr(Stdio::inherit());
    let mut child = command.spawn()?;

    let wanted: BTreeSet<&str> = plugins.iter().map(|plugin| plugin.root.as_str()).collect();
    let extension = plugin_library_extension();
    let mut output = BuildOutput {
        libraries: Vec::new(),
        shared: Vec::new(),
        editor_dir: None,
        programs: Vec::new(),
    };
    let stdout = child.stdout.take().ok_or("no cargo output")?;
    for line in BufReader::new(stdout).lines() {
        let Ok(message) = serde_json::from_str::<serde_json::Value>(&line?) else {
            continue;
        };
        if message["reason"] != "compiler-artifact" {
            continue;
        }
        let name = message["target"]["name"].as_str().unwrap_or_default();
        let package = package_of(message["package_id"].as_str().unwrap_or_default());
        let has_kind = |wanted_kind: &str| {
            message["target"]["kind"]
                .as_array()
                .is_some_and(|kinds| kinds.iter().any(|kind| kind == wanted_kind))
        };
        if (has_kind("dylib") && SHARED_LIBRARIES.contains(&package))
            || (has_kind("cdylib") && IMPLEMENTATION_LIBRARIES.contains(&package))
        {
            let file = message["filenames"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|file| file.as_str())
                .find(|file| Path::new(file).extension().is_some_and(|e| e == extension));
            if let Some(file) = file {
                output.shared.push(file.into());
            }
        } else if has_kind("cdylib") && wanted.contains(package) {
            let file = message["filenames"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|file| file.as_str())
                .find(|file| Path::new(file).extension().is_some_and(|e| e == extension));
            if let Some(file) = file {
                output.libraries.push(Built {
                    root: package.to_owned(),
                    file: file.into(),
                });
            }
        } else if let Some(executable) = message["executable"].as_str() {
            if name == EDITOR_PACKAGE {
                output.editor_dir = Path::new(executable).parent().map(Path::to_path_buf);
            } else if options.with.iter().any(|with| with == package) {
                output.programs.push(executable.into());
            }
        }
    }
    if !child.wait()?.success() {
        return Err("cargo build failed".into());
    }
    Ok(output)
}

/// Whether `name` is the toolchain's shared `std` on a platform whose dynamic libraries are named
/// `<prefix>...<extension>`: `std-<hash>.dll`, `libstd-<hash>.so`, `libstd-<hash>.dylib`. The
/// toolchain's directory also holds `libstd-<hash>.rlib` and, on Windows, `std-<hash>.dll.lib`.
fn is_std_library(name: &str, prefix: &str, extension: &str) -> bool {
    name.strip_prefix(prefix)
        .and_then(|rest| rest.strip_prefix("std-"))
        .and_then(|rest| rest.strip_suffix(extension))
        .is_some_and(|hash| hash.ends_with('.'))
}

/// The toolchain's shared `std`: `-C prefer-dynamic` links every binary and library to it.
fn std_library() -> Result<PathBuf> {
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let output = Command::new(rustc)
        .args(["--print", "target-libdir"])
        .output()?;
    let libdir = PathBuf::from(String::from_utf8(output.stdout)?.trim());
    for entry in virtual_fs::list_dir(&libdir)? {
        if is_std_library(&entry.name, DLL_PREFIX, plugin_library_extension()) {
            return Ok(libdir.join(entry.name));
        }
    }
    Err(format!("no shared std in {}", libdir.display()).into())
}

/// Copies the shared UI and renderer libraries and `std` beside the editor executable, where the
/// loader finds what the editor and every plugin library import.
fn install_shared(destination_dir: &Path, shared: &[PathBuf]) -> Result<()> {
    let expected = SHARED_LIBRARIES.len() + IMPLEMENTATION_LIBRARIES.len();
    if shared.len() != expected {
        return Err(format!(
            "cargo built {} of the {expected} shared and implementation libraries",
            shared.len()
        )
        .into());
    }
    let std_dll = std_library()?;
    for file in shared.iter().chain(std::iter::once(&std_dll)) {
        let name = file.file_name().ok_or("a library without a name")?;
        let destination = destination_dir.join(name);
        // Cargo places a dylib beside the executable itself (a hard link of the build output):
        // copying a file onto itself fails, and there is nothing to do.
        let in_place = virtual_fs::is_file(&destination)
            && pulsar_install_layout::hash_file(file)?
                == pulsar_install_layout::hash_file(&destination)?;
        if !in_place {
            virtual_fs::copy(file, &destination)?;
        }
        eprintln!("[plugin_builder] installed {}", name.to_string_lossy());
        install_hashed_twins(file, destination_dir)?;
    }
    Ok(())
}

/// Cargo reports a shared library under its plain name (`release/scenedb_api.dll`), but a plugin library links
/// against the file it was linked with: for a library from a git dependency (SceneDB's) that is
/// `deps/scenedb_api-<build hash>.dll`, a name the loader looks for and the plain copy does not answer to. Every file
/// in `deps` of that name plus a hash and the same content as `file` is installed beside it too.
fn install_hashed_twins(file: &Path, destination_dir: &Path) -> Result<()> {
    let (Some(stem), Some(extension), Some(dir)) = (
        file.file_stem().and_then(|s| s.to_str()),
        file.extension().and_then(|e| e.to_str()),
        file.parent(),
    ) else {
        return Ok(());
    };
    let deps = dir.join("deps");
    let Ok(entries) = virtual_fs::list_dir(&deps) else {
        return Ok(());
    };
    let wanted = pulsar_install_layout::hash_file(file)?;
    for entry in entries {
        let Some(hash) = entry
            .name
            .strip_prefix(&format!("{stem}-"))
            .and_then(|rest| rest.strip_suffix(&format!(".{extension}")))
        else {
            continue;
        };
        let is_build_hash = hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit());
        if !is_build_hash {
            continue;
        }
        let twin = deps.join(&entry.name);
        if pulsar_install_layout::hash_file(&twin)? != wanted {
            continue;
        }
        let destination = destination_dir.join(&entry.name);
        let in_place = virtual_fs::is_file(&destination)
            && pulsar_install_layout::hash_file(&destination)? == wanted;
        if !in_place {
            virtual_fs::copy(&twin, &destination)?;
        }
        eprintln!(
            "[plugin_builder] installed {} (the name plugin libraries import)",
            entry.name
        );
    }
    Ok(())
}

/// Copies each built library into the install's plugin directory and
/// registers it; unregisters libraries this tool installed for plugins that
/// are gone (not in `buildable`: a plugin that is merely not rebuilt this time,
/// `--only`, stays installed).
fn install(
    layout: &InstallLayout,
    plugins: &[&Plugin],
    buildable: Option<&BTreeSet<String>>,
    built: &[Built],
) -> Result<()> {
    virtual_fs::create_dir_all(&layout.plugins_dir())?;
    let installed_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
        .to_string();
    let extension = plugin_library_extension();

    for plugin in plugins {
        let Some(library) = built.iter().find(|library| library.root == plugin.root) else {
            return Err(format!("cargo built no library for {}", plugin.id).into());
        };
        let file = format!("{}.{extension}", plugin.root);
        virtual_fs::copy(&library.file, &layout.plugins_dir().join(&file))?;
        layout.register_plugin(PluginRecord {
            name: plugin.name.clone(),
            repo_url: format!("{RECORD_PREFIX}{}", plugin.id),
            version: "0.1.0".into(),
            file: file.clone(),
            sha256: String::new(),
            registry_url: String::new(),
            installed_at: installed_at.clone(),
            method: "source".into(),
        })?;
        eprintln!("[plugin_builder] installed {} -> {file}", plugin.id);
    }

    // A library this tool installed whose plugin is no longer built (removed,
    // or now linked): take it out of the install.
    let Some(buildable) = buildable else {
        return Ok(());
    };
    let current: BTreeSet<String> = buildable
        .iter()
        .map(|id| format!("{RECORD_PREFIX}{id}"))
        .collect();
    for record in layout.load_plugin_lock().plugins {
        if record.repo_url.starts_with(RECORD_PREFIX) && !current.contains(&record.repo_url) {
            layout.unregister_plugin(&record.repo_url)?;
            eprintln!("[plugin_builder] removed {}", record.file);
        }
    }
    Ok(())
}

/// Checks what the engine checks before it loads a library: every plugin's file is in
/// the install's plugin directory and its hash is the one in the integrity manifest.
fn verify(layout: &InstallLayout, plugins: &[&Plugin]) -> Result<()> {
    let manifest = layout.load_integrity_manifest();
    for plugin in plugins {
        let file = format!("{}.{}", plugin.root, plugin_library_extension());
        let path = layout.plugins_dir().join(&file);
        let hash = pulsar_install_layout::hash_file(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if manifest.0.get(&file) != Some(&hash) {
            return Err(format!("{file} is not in the integrity manifest with its hash").into());
        }
    }
    Ok(())
}

/// The files a project plugin's build edits.
const EDITED: [&str; 2] = ["Cargo.toml", "Cargo.lock"];

/// The project plugins of one build, copied into the workspace and listed in
/// its members. Dropping it takes both out again and puts `Cargo.lock` back;
/// after a kill, the next editor start or build does (`EditJournal`).
struct Staged {
    root: PathBuf,
    journal: EditJournal,
    dir: PathBuf,
    plugins: Vec<PathBuf>,
}

impl Staged {
    /// `sources` are the plugins' folders. With `within`, that folder is
    /// copied for all of them, but for `skip`.
    fn new(
        root: &Path,
        sources: &[PathBuf],
        within: Option<&Path>,
        skip: &[PathBuf],
    ) -> Result<Self> {
        let journal_dir = pulsar_install_layout::project_plugin_journal_dir(root);
        let Some((journal, recovered)) = EditJournal::open(&journal_dir)? else {
            return Err("another build of a project plugin is running in this checkout".into());
        };
        if let Recovery::Changed(files) = recovered {
            eprintln!("[plugin_builder] a killed build's files changed since, left: {files:?}");
        }
        let dirty = uncommitted_changes(root, &EDITED)?;
        if !dirty.is_empty() {
            return Err(format!(
                "{} has uncommitted changes, and a project plugin's build edits it: commit \
                 or set them aside first",
                dirty.join(" and ")
            )
            .into());
        }
        let stage = root.join(STAGE_DIR);
        if virtual_fs::is_dir(&stage) {
            virtual_fs::delete_path(&stage)?;
        }
        let mut staged = Self {
            root: root.to_path_buf(),
            journal,
            dir: stage.clone(),
            plugins: Vec::new(),
        };
        let manifest_path = root.join(EDITED[0]);
        staged.journal.save(
            &EDITED.map(|name| root.join(name)),
            std::slice::from_ref(&stage),
        )?;
        let mut members = Vec::new();
        if let Some(within) = within {
            let folder = format!("0-{}", folder_name(within)?);
            let destination = stage.join(&folder);
            let skip: Vec<PathBuf> = skip.iter().map(|path| within.join(path)).collect();
            copy_sources(within, &destination, &skip)?;
            for source in sources {
                let inside = source
                    .strip_prefix(within)
                    .map_err(|_| format!("{} is not in {}", source.display(), within.display()))?;
                let relative = inside.to_string_lossy().replace('\\', "/");
                members.push(format!("{STAGE_DIR}/{folder}/{relative}"));
                staged.plugins.push(destination.join(inside));
            }
        } else {
            for (index, source) in sources.iter().enumerate() {
                let folder = format!("{index}-{}", folder_name(source)?);
                let destination = stage.join(&folder);
                copy_sources(source, &destination, &[])?;
                members.push(format!("{STAGE_DIR}/{folder}"));
                staged.plugins.push(destination);
            }
        }
        let manifest = strip_members(&virtual_fs::read_to_string(&manifest_path)?);
        let spliced = splice_members(&manifest, &members)
            .ok_or("the workspace manifest has no `members = [` line")?;
        staged.journal.write(&manifest_path, spliced.as_bytes())?;
        Ok(staged)
    }

    /// Someone edited the manifest during the build: take out only the
    /// build's own lines and folders.
    fn remove_own_lines(&self) -> Result<()> {
        let manifest_path = self.root.join(EDITED[0]);
        let text = virtual_fs::read_to_string(&manifest_path)?;
        virtual_fs::write_file_atomically(&manifest_path, strip_members(&text).as_bytes())?;
        virtual_fs::delete_path(&self.dir)?;
        Ok(())
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        let restored = match self.journal.restore() {
            Ok(Recovery::Changed(_)) => self.remove_own_lines().map_err(|e| e.to_string()),
            other => other.map(drop),
        };
        if let Err(error) = restored {
            eprintln!(
                "[plugin_builder] could not restore {}: {error}; remove the lines marked as \
                 project plugins",
                self.root.display()
            );
        }
    }
}

fn folder_name(folder: &Path) -> Result<&str> {
    folder
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("{} has no folder name", folder.display()).into())
}

/// Copy a plugin's folder, without build output, version control, links or the
/// paths of `skip`.
fn copy_sources(from: &Path, to: &Path, skip: &[PathBuf]) -> Result<()> {
    virtual_fs::create_dir_all(to)?;
    for entry in virtual_fs::list_dir(from)? {
        let source = from.join(&entry.name);
        if entry.name == "target"
            || entry.name == ".git"
            || virtual_fs::is_symlink(&source).unwrap_or(false)
            || skip.contains(&source)
        {
            continue;
        }
        if entry.is_dir {
            copy_sources(&source, &to.join(&entry.name), skip)?;
        } else {
            virtual_fs::copy(&source, &to.join(&entry.name))?;
        }
    }
    Ok(())
}

/// Resolve the workspace with the staged plugins in it and write what came of
/// it into `into`. `cargo metadata` downloads and reads manifests; it compiles
/// and runs nothing.
fn resolve(root: &Path, into: &Path) -> Result<()> {
    let output = cargo()
        .args(["metadata", "--format-version", "1"])
        .stderr(Stdio::inherit())
        .output()?;
    if !output.status.success() {
        return Err("cargo could not resolve the plugin's crates".into());
    }
    virtual_fs::create_dir_all(into)?;
    virtual_fs::write_file_atomically(&into.join("metadata.json"), &output.stdout)?;
    virtual_fs::copy(&root.join(EDITED[1]), &into.join(EDITED[1]))?;
    Ok(())
}

/// Build a project's own plugins (`--plugin-dir`) into `--out`.
fn run_project(root: &Path, mut options: Options) -> Result<()> {
    let out = options.out.clone().ok_or("--plugin-dir needs --out")?;
    // The running editor is not rebuilt: its libraries are what the plugin
    // must be built against.
    options.with_host = false;
    let mut staged = Staged::new(
        root,
        &options.plugin_dirs,
        options.within.as_deref(),
        &options.skip,
    )?;
    if let Some(lock) = &options.lock {
        // Journaled with the manifest, so the checkout's lockfile comes back.
        let content = virtual_fs::read_file(lock)?;
        staged.journal.write(&root.join(EDITED[1]), &content)?;
    }
    if let Some(into) = &options.resolve {
        return resolve(root, into);
    }
    let plugins = staged
        .plugins
        .iter()
        .map(|dir| read_plugin(dir))
        .collect::<Result<Vec<_>>>()?;
    warn_without_repository(&plugins);
    if let Some(plugin) = plugins.iter().find(|plugin| !plugin.library_ready) {
        return Err(format!(
            "{}: needs a `dll` feature and a `cdylib` crate type",
            plugin.id
        )
        .into());
    }

    let roots: Vec<&str> = plugins.iter().map(|plugin| plugin.root.as_str()).collect();
    let changed = shared_features_changed(&roots)?;
    if !changed.is_empty() {
        return Err(format!(
            "building the plugin would rebuild the editor's shared libraries with other features, \
             so its library would not load: {}. The plugin asks for features the editor does not \
             have, or tools/workspace_hack is out of date (`cargo run -p hack_gen`)",
            changed.join(", ")
        )
        .into());
    }

    let to_build: Vec<&Plugin> = plugins.iter().collect();
    let output = build(&to_build, &options)?;
    let layout = InstallLayout::new(out);
    install(&layout, &to_build, None, &output.libraries)?;
    verify(&layout, &to_build)?;
    drop(staged);
    Ok(())
}

fn run() -> Result<()> {
    let options = parse_options()?;
    let root = repo_root();
    if !options.plugin_dirs.is_empty() {
        return run_project(&root, options);
    }
    let all = discover(&root)?;
    let selected: Vec<&Plugin> = all
        .iter()
        .filter(|plugin| !LINKED.contains(&plugin.id.as_str()))
        .collect();

    let not_ready: Vec<String> = selected
        .iter()
        .filter(|plugin| !plugin.library_ready)
        .map(|plugin| {
            format!(
                "{} ({}): needs a `dll` feature and a `cdylib` crate type",
                plugin.id,
                plugin.manifest.display()
            )
        })
        .collect();
    if !not_ready.is_empty() {
        return Err(format!(
            "plugins that cannot build as a library:\n  {}",
            not_ready.join("\n  ")
        )
        .into());
    }
    warn_without_repository(selected.iter().copied());
    if options.check {
        return Ok(());
    }

    // Every plugin that can be built here: what an install may keep. `--only` builds a
    // subset, and must not take the rest out of the install (it once did: an editor with
    // four plugins of thirty-four after a one-plugin rebuild).
    let buildable: BTreeSet<String> = selected.iter().map(|plugin| plugin.id.clone()).collect();
    let to_build: Vec<&Plugin> = match &options.only {
        None => selected,
        Some(only) => {
            if let Some(unknown) = only
                .iter()
                .find(|id| !selected.iter().any(|plugin| &plugin.id == *id))
            {
                return Err(format!("no buildable plugin `{unknown}`").into());
            }
            selected
                .into_iter()
                .filter(|plugin| only.contains(&plugin.id))
                .collect()
        }
    };

    let output = build(&to_build, &options)?;
    let editor_dir = output.editor_dir.clone();
    // Where the engine will look: `--out`, else `PULSAR_INSTALL_DIR` (which the engine
    // honors before anything else, `InstallLayout::of_running_engine`), else the folder
    // of the editor executable that was just built.
    let install_root = options
        .out
        .clone()
        .or_else(|| {
            std::env::var_os("PULSAR_INSTALL_DIR")
                .filter(|dir| !dir.is_empty())
                .map(PathBuf::from)
        })
        .or(output.editor_dir)
        .ok_or("no install directory: build the editor, or pass --out <dir>")?;
    let layout = InstallLayout::new(install_root);
    install(&layout, &to_build, Some(&buildable), &output.libraries)?;
    // The shared libraries go beside the editor executable (the loader looks in the application
    // directory), which is not the install folder when `--out` or `PULSAR_INSTALL_DIR` points
    // elsewhere (a checkout whose libraries live in the repository root).
    install_shared(
        editor_dir.as_deref().unwrap_or(layout.root()),
        &output.shared,
    )?;
    // Without the editor, the programs built with the libraries go beside the
    // shared libraries they load (`pulsar_builder_host`, `load_tester`).
    if editor_dir.is_none() {
        for program in &output.programs {
            let name = program.file_name().ok_or("a program without a name")?;
            let destination = layout.root().join(name);
            if &destination != program {
                virtual_fs::copy(program, &destination)?;
            }
        }
    }
    verify(&layout, &to_build)?;
    eprintln!(
        "[plugin_builder] {} plugin librar{} ready in {}",
        to_build.len(),
        if to_build.len() == 1 { "y" } else { "ies" },
        layout.plugins_dir().display()
    );
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("plugin_builder: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shared_std_is_found_under_each_platforms_name() {
        for (prefix, extension) in [("", "dll"), ("lib", "so"), ("lib", "dylib")] {
            let found = |name: &str| is_std_library(name, prefix, extension);
            assert!(found(&format!("{prefix}std-0123456789abcdef.{extension}")));
            assert!(!found("libstd-0123456789abcdef.rlib"));
            assert!(!found("std-0123456789abcdef.dll.lib"));
            assert!(!found(&format!(
                "{prefix}std_detect-0123456789abcdef.{extension}"
            )));
            assert!(!found(&format!(
                "{prefix}test-0123456789abcdef.{extension}"
            )));
        }
    }

    #[test]
    fn a_repository_is_an_address_or_inherited() {
        let sets =
            |package: &str| sets_repository(&format!("[package]\n{package}").parse().unwrap());
        assert!(sets("repository = \"https://github.com/a/b\""));
        assert!(sets("repository.workspace = true"));
        assert!(!sets("repository = \"\""));
        assert!(!sets("name = \"b\""));
    }

    #[test]
    fn the_hosts_toolchain_has_a_shared_std() {
        let std = std_library().unwrap();
        assert!(virtual_fs::is_file(&std), "{}", std.display());
    }
}
