//! The plugins of the project's packages from GitHub (`package_manager`), and
//! what the user allowed of them on this machine.
//!
//! They are native code somebody else wrote, so the project folder's one yes
//! ([`TrustStore::allows`]) is not enough: a permission is for exactly the
//! files of a package (their `sha256`) and the crates from outside the engine
//! that they bring in. A game is generated with them only while both still
//! hold, so changed files or a changed set of crates ask again.
//!
//! Finding out which crates those are takes `cargo metadata`, which resolves
//! and downloads and runs no build script. It resolves the whole workspace a
//! sync would generate, the project's own crates included, since Cargo unifies
//! features across it. That workspace is a copy in the app data: resolving in
//! the project would read its `.cargo/config.toml` and toolchain file, which
//! can name a program for Cargo to run.
//!
//! Native code is also held to the engine it was written for. It is built on
//! the engine minor version the package's `engine` names, or on one the person
//! allowed it on knowing that it names another ("Try anyway").

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, MutexGuard, PoisonError};

use engine_fs::providers::{FsProvider, LocalFsProvider};
use engine_fs::virtual_fs;
use package_manager::Version;
use pulsar_plugins::ProjectPlugins;
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use crate::descriptor::ProjectDescriptor;
use crate::local_plugins::{self, BrokenPlugin, LocalPlugin, TrustStore};
use crate::model::ProjectModel;
use crate::paths;
use crate::render::{self, FileSet};
use crate::sdk::mirror::MirrorRecord;
use crate::sdk::EngineSdk;
use crate::{sync_trusting, SyncOptions};

/// The permissions, beside [`local_plugins::TRUST_FILE`] in the app data.
pub const PERMISSIONS_FILE: &str = "package_code_trust.json";

/// Permissions remembered; the oldest is forgotten past it.
const PERMISSIONS_LIMIT: usize = 512;

/// Where crates are resolved, beside the trust file in the app data: one
/// folder per process, removed when the resolution is done.
const REVIEW_DIR: &str = "package_review";

/// The tables of a manifest that list dependencies.
const DEPENDENCY_TABLES: &[&str] = &[
    "dependencies",
    "dev-dependencies",
    "dev_dependencies",
    "build-dependencies",
    "build_dependencies",
];

/// A plugin of a downloaded package that could be built.
#[derive(Clone, Debug, PartialEq)]
pub struct PackagePlugin {
    pub package: String,
    pub version: String,
    /// Of the package's files.
    pub sha256: String,
    /// The package's folder, project-relative.
    pub folder: String,
    /// The oldest engine the package says it works with.
    pub engine: Option<Version>,
    /// The package's folders that hold no code.
    pub data: Vec<String>,
    /// Its `dir` is project-relative.
    pub plugin: LocalPlugin,
}

/// The engine minor version of `version`, as `0.3`.
fn minor(version: &Version) -> String {
    format!("{}.{}", version.major, version.minor)
}

/// Why a package that names `declared` is not built by this engine until the
/// person tries anyway.
pub(crate) fn other_engine(package: &str, declared: Option<&Version>) -> String {
    let here = package_manager::engine_version();
    let wrote = match declared {
        Some(version) => format!("was written for engine {}", minor(version)),
        None => "names no engine and was allowed on another one".to_owned(),
    };
    format!(
        "`{package}` is not built: it {wrote}, and this is {here}. Update it, or try anyway \
         (Review native code in the Extensions window, or `pulsar allow {package} --yes \
         --try-anyway`)"
    )
}

/// What allowing a package would allow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Review {
    pub package: String,
    pub version: String,
    pub sha256: String,
    /// Id and name of each plugin.
    pub plugins: Vec<(String, String)>,
    /// The crates from outside the engine that building them compiles, as
    /// `name version source checksum`.
    pub crates: BTreeSet<String>,
    /// Their `Cargo.lock` entries, so that a build takes the versions that
    /// were allowed and not whatever is newest by then.
    pub pins: String,
    /// The oldest engine the package says it works with.
    pub engine: Option<Version>,
    /// This engine is not one it is built by, so allowing it is trying anyway.
    pub other_engine: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct Permissions {
    /// Oldest first.
    #[serde(default)]
    allowed: Vec<Permission>,
}

#[derive(Serialize, Deserialize)]
struct Permission {
    sha256: String,
    #[serde(default)]
    crates: BTreeSet<String>,
    #[serde(default)]
    pins: String,
    /// The engine minor versions the person allowed these files on.
    #[serde(default)]
    engines: BTreeSet<String>,
}

/// Package files allowed until this process ends, whatever their crates.
static THIS_RUN: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

fn this_run() -> MutexGuard<'static, BTreeSet<String>> {
    THIS_RUN.lock().unwrap_or_else(PoisonError::into_inner)
}

impl TrustStore {
    /// The download cache of the packages, beside the trust file as the app
    /// data holds both ([`package_manager::user_cache_dir`]).
    fn package_cache(&self) -> PathBuf {
        self.file.with_file_name("packages")
    }

    /// Where the permissions are kept, for a caller that watches it.
    pub fn permissions_file(&self) -> PathBuf {
        self.file.with_file_name(PERMISSIONS_FILE)
    }

    /// An unreadable or damaged file allows nothing.
    fn permissions(&self) -> Permissions {
        LocalFsProvider::new()
            .read_file(&self.permissions_file())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// Whether any permission is for these files. Which crates it covers is
    /// checked against what resolves ([`Self::allows_crates`]).
    pub fn allows_package(&self, sha256: &str) -> bool {
        this_run().contains(sha256)
            || self
                .permissions()
                .allowed
                .iter()
                .any(|p| p.sha256 == sha256)
    }

    /// Whether these files are allowed to bring in every one of `crates`.
    pub fn allows_crates(&self, sha256: &str, crates: &BTreeSet<String>) -> bool {
        this_run().contains(sha256)
            || self
                .permissions()
                .allowed
                .iter()
                .any(|p| p.sha256 == sha256 && crates.is_subset(&p.crates))
    }

    /// [`Review::pins`] of what was allowed for these files.
    pub(crate) fn pins(&self, sha256: &str) -> String {
        self.permissions()
            .allowed
            .into_iter()
            .filter(|p| p.sha256 == sha256)
            .map(|p| p.pins)
            .collect()
    }

    /// The crates these files are allowed to bring in and their lockfile
    /// entries, when they were allowed and remembered.
    pub(crate) fn permitted(&self, sha256: &str) -> Option<(BTreeSet<String>, String)> {
        self.permissions()
            .allowed
            .into_iter()
            .find(|p| p.sha256 == sha256)
            .map(|p| (p.crates, p.pins))
    }

    /// Whether this engine builds these files of a package that names
    /// `declared`: the same minor version, or one they were allowed on. A
    /// package that names none is held to the engines it was allowed on.
    pub fn runs_on_this_engine(&self, sha256: &str, declared: Option<&Version>) -> bool {
        let here = minor(&package_manager::engine_version());
        if declared.is_some_and(|version| minor(version) == here) {
            return true;
        }
        let allowed_on: BTreeSet<String> = self
            .permissions()
            .allowed
            .into_iter()
            .filter(|p| p.sha256 == sha256)
            .flat_map(|p| p.engines)
            .collect();
        allowed_on.contains(&here) || (declared.is_none() && allowed_on.is_empty())
    }

    /// Remember that the user allowed what `review` lists, on this engine
    /// (with [`Review::other_engine`], that they try anyway). Only call for a
    /// person's own answer: nothing in a project, and no tool an agent runs
    /// unasked, may grant it.
    pub fn allow_package(&self, review: &Review) -> Result<(), String> {
        let mut list = self.permissions();
        let mut engines: BTreeSet<String> = list
            .allowed
            .iter()
            .filter(|p| p.sha256 == review.sha256)
            .flat_map(|p| p.engines.iter().cloned())
            .collect();
        engines.insert(minor(&package_manager::engine_version()));
        list.allowed.retain(|p| p.sha256 != review.sha256);
        list.allowed.push(Permission {
            sha256: review.sha256.clone(),
            crates: review.crates.clone(),
            pins: review.pins.clone(),
            engines,
        });
        let excess = list.allowed.len().saturating_sub(PERMISSIONS_LIMIT);
        list.allowed.drain(..excess);
        let file = self.permissions_file();
        let bytes = serde_json::to_vec_pretty(&list).map_err(|error| error.to_string())?;
        LocalFsProvider::new()
            .write_file_atomically(&file, &bytes)
            .map_err(|error| format!("{}: {error:#}", file.display()))
    }
}

/// The plugins of the downloaded packages of the project, allowed or not. A
/// package whose files are not the verified ones is not among them.
pub fn discover(
    project_root: &Path,
    trust: &TrustStore,
) -> (Vec<PackagePlugin>, Vec<BrokenPlugin>) {
    let mut found = Vec::new();
    let mut broken = Vec::new();
    let packages = match package_manager::code_packages(&trust.package_cache(), project_root) {
        Ok(packages) => packages,
        Err(error) => {
            broken.push(BrokenPlugin {
                dir: package_manager::STORE_DIR.to_owned(),
                message: error.to_string(),
            });
            return (found, broken);
        }
    };
    for package in packages {
        for folder in &package.plugins {
            let dir = format!("{}/{folder}", package.relative);
            match local_plugins::read_plugin(&paths::join(project_root, &dir), &dir) {
                Ok(plugin) => found.push(PackagePlugin {
                    package: package.id.clone(),
                    version: package.version.clone(),
                    sha256: package.sha256.clone(),
                    folder: package.relative.clone(),
                    engine: package.engine.clone(),
                    data: package.data.clone(),
                    plugin,
                }),
                Err(message) => broken.push(BrokenPlugin { dir, message }),
            }
        }
    }
    (found, broken)
}

/// Whether the plugin is on in the project.
pub(crate) fn is_on(listed: &ProjectPlugins, plugin: &LocalPlugin) -> bool {
    let on = listed.listed.get(&plugin.descriptor.id);
    on.copied().unwrap_or(plugin.descriptor.enabled_by_default)
}

/// The packages with a plugin that is on and whose files are not allowed here,
/// or not on this engine: a game built now would leave it out.
pub fn awaiting(project_root: &Path, trust: &TrustStore) -> Vec<String> {
    let listed = ProjectDescriptor::read(project_root)
        .map(|descriptor| descriptor.plugins)
        .unwrap_or_default();
    let waiting: BTreeSet<String> = discover(project_root, trust)
        .0
        .into_iter()
        .filter(|p| {
            is_on(&listed, &p.plugin)
                && !(trust.allows_package(&p.sha256)
                    && trust.runs_on_this_engine(&p.sha256, p.engine.as_ref()))
        })
        .map(|p| p.package)
        .collect();
    waiting.into_iter().collect()
}

/// Allow, until this process ends, the code of exactly the package files
/// `Pulsar.lock` names that are here now (`pulsar package --allow-packages`,
/// for build machines). Nothing is remembered.
pub fn allow_for_this_run(project_root: &Path, trust: &TrustStore) {
    let found = discover(project_root, trust).0;
    this_run().extend(found.into_iter().map(|p| p.sha256));
}

/// A package whose plugins a game is being generated with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageUse {
    /// Of the package's files.
    pub sha256: String,
    /// Its folder, project-relative.
    pub folder: String,
}

/// What building the plugins of package `id` would compile, resolved as part of
/// the game it would be in. The project is synced first, for the engine sources and
/// the locked versions the resolution starts from. Nothing is built or run.
/// Blocks, and may use the network.
pub fn review(
    project_root: &Path,
    sdk: &EngineSdk,
    trust: &TrustStore,
    id: &str,
) -> Result<Review, String> {
    sync_trusting(project_root, sdk, SyncOptions::default(), trust).map_err(|e| e.to_string())?;
    let plugins: Vec<PackagePlugin> = discover(project_root, trust)
        .0
        .into_iter()
        .filter(|p| p.package == id)
        .collect();
    let Some(first) = plugins.first() else {
        return Err(format!(
            "the project has no downloaded package `{id}` with plugins that can be built \
             (`pulsar restore` downloads)"
        ));
    };
    let sha256 = first.sha256.clone();
    let engine = first.engine.clone();
    let other_engine = !trust.runs_on_this_engine(&sha256, engine.as_ref());
    let mirror = paths::join(project_root, paths::SDK_DIR);
    let cached = MirrorRecord::read(&mirror);
    let (index, _) = sdk.index(cached.as_ref()).map_err(|e| e.to_string())?;
    let descriptor = ProjectDescriptor::read(project_root).map_err(|e| e.to_string())?;
    let model = ProjectModel::resolve_reviewing(project_root, &descriptor, &index, trust, id)
        .map_err(|e| e.to_string())?;
    let Some(package) = model.packages_used.get(id) else {
        return Err(format!(
            "the plugins of `{id}` cannot be built into this project:\n{}",
            model.problems.join("\n")
        ));
    };
    let files = render::render(&model, &index).map_err(|e| e.to_string())?;
    let lock = paths::join(project_root, paths::LOCKFILE);
    let lock =
        virtual_fs::read_to_string(&lock).map_err(|e| format!("{}: {e:#}", lock.display()))?;
    let (metadata, lock) =
        resolve_generated(project_root, trust, &files, &model.packages_used, &lock)?;
    let crates = crates_of(&metadata, &lock, &index.lock, &package.folder)?
        .ok_or_else(|| format!("cargo resolved no crate of `{}`", package.folder))?;
    let pins = pins_of(&lock, &crates)?;
    Ok(Review {
        package: id.to_owned(),
        version: first.version.clone(),
        sha256,
        plugins: plugins
            .iter()
            .map(|p| {
                let descriptor = &p.plugin.descriptor;
                (descriptor.id.clone(), descriptor.name.clone())
            })
            .collect(),
        crates,
        pins,
        engine,
        other_engine,
    })
}

/// The packages of `used` that must not be generated into the game, with why:
/// those that would compile a crate their permission does not cover. `metadata`
/// and `lock` are what [`resolve_generated`] made of that game.
pub(crate) fn not_as_allowed(
    trust: &TrustStore,
    used: &BTreeMap<String, PackageUse>,
    metadata: &Json,
    lock: &str,
    engine_lock: &str,
) -> BTreeMap<String, String> {
    let mut refused = BTreeMap::new();
    for (id, package) in used {
        let why = match crates_of(metadata, lock, engine_lock, &package.folder) {
            Ok(Some(crates)) if trust.allows_crates(&package.sha256, &crates) => continue,
            Ok(Some(crates)) => format!(
                "`{id}` is left out: it would build crates that were not allowed ({}). Allow it \
                 again with `pulsar allow {id}`",
                crates.into_iter().collect::<Vec<_>>().join(", ")
            ),
            Ok(None) => format!("`{id}` is left out: cargo resolved no crate of it"),
            Err(error) => format!(
                "`{id}` is left out, since what it would build could not be checked: {error}"
            ),
        };
        refused.insert(id.clone(), why);
    }
    refused
}

/// Check the workspace of `manifest`, which is about to be built: what a
/// platform adds to the game's workspace is resolved apart from it. A package
/// that is not part of it is not looked at.
pub fn check_build(project_root: &Path, manifest: &Path, trust: &TrustStore) -> Result<(), String> {
    let allowed: BTreeMap<String, (String, String)> = discover(project_root, trust)
        .0
        .into_iter()
        .filter(|p| trust.allows_package(&p.sha256))
        .map(|p| (p.package, (p.sha256, p.folder)))
        .collect();
    if allowed.is_empty() {
        return Ok(());
    }
    let mirror = paths::join(project_root, paths::SDK_DIR);
    let engine_lock = MirrorRecord::read(&mirror)
        .ok_or("the engine sources of the project are not there: sync it first")?
        .index
        .lock;
    let (metadata, lock) = resolved(manifest)?;
    for (id, (sha256, folder)) in &allowed {
        let Some(crates) = crates_of(&metadata, &lock, &engine_lock, folder)? else {
            continue;
        };
        if !trust.allows_crates(sha256, &crates) {
            return Err(format!(
                "`{id}` would build crates that were not allowed ({}). Allow it again with \
                 `pulsar allow {id}`",
                crates.into_iter().collect::<Vec<_>>().join(", ")
            ));
        }
    }
    Ok(())
}

/// `cargo metadata` of the game a sync would write (`files`, with the crates of
/// the project and of `packages`), copied into the app data so that nothing of
/// the project configures Cargo. Returns the metadata and the lockfile Cargo
/// leaves, starting from `lock`.
pub(crate) fn resolve_generated(
    project_root: &Path,
    trust: &TrustStore,
    files: &FileSet,
    packages: &BTreeMap<String, PackageUse>,
    lock: &str,
) -> Result<(Json, String), String> {
    // Two resolutions of one process would share the folder.
    static SCRATCH: Mutex<()> = Mutex::new(());
    let _one = SCRATCH.lock().unwrap_or_else(PoisonError::into_inner);
    let scratch = trust
        .file
        .with_file_name(REVIEW_DIR)
        .join(std::process::id().to_string());
    remove(&scratch)?;
    let result = write_scratch(&scratch, project_root, files, packages, lock)
        .and_then(|()| resolved(&scratch.join(paths::ROOT_MANIFEST)));
    remove(&scratch)?;
    result
}

/// `cargo metadata` of the workspace of `manifest`, and the lockfile it leaves.
fn resolved(manifest: &Path) -> Result<(Json, String), String> {
    let folder = manifest
        .parent()
        .ok_or_else(|| format!("{} has no folder", manifest.display()))?;
    let output = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .args(["metadata", "--format-version", "1", "--manifest-path"])
        .arg(manifest)
        .current_dir(folder)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| format!("cannot run cargo: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo could not resolve the packages' crates:\n{}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let metadata = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("cargo metadata: {error}"))?;
    let lock = folder.join(paths::LOCKFILE);
    let lock = virtual_fs::read_to_string(&lock)
        .map_err(|error| format!("{}: {error:#}", lock.display()))?;
    Ok((metadata, lock))
}

/// The locked packages of a `Cargo.lock`: `(name, version, source)` and the
/// checksum. Crates on disk have no source and are not listed.
fn locked(lock: &str) -> Result<BTreeMap<(String, String, String), String>, String> {
    let lock: toml::Table = toml::from_str(lock).map_err(|e| format!("Cargo.lock: {e}"))?;
    let text = |package: &toml::Value, key: &str| {
        package
            .get(key)
            .and_then(toml::Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    Ok(lock
        .get("package")
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
        .filter(|p| p.get("source").is_some())
        .map(|p| {
            let key = (text(p, "name"), text(p, "version"), text(p, "source"));
            (key, text(p, "checksum"))
        })
        .collect())
}

/// The crates that the crates below `folder` reach and the engine's own
/// lockfile does not have, as [`Review::crates`]. `None` when the workspace
/// holds no crate of `folder`.
pub(crate) fn crates_of(
    metadata: &Json,
    lock: &str,
    engine_lock: &str,
    folder: &str,
) -> Result<Option<BTreeSet<String>>, String> {
    let lock = locked(lock)?;
    let engine = locked(engine_lock)?;
    let inside = format!("/{folder}/");
    let text = |value: &Json, key: &str| value[key].as_str().unwrap_or_default().to_owned();
    let packages: BTreeMap<String, &Json> = metadata["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| (text(p, "id"), p))
        .collect();
    let needs: BTreeMap<String, Vec<String>> = metadata["resolve"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|node| {
            let dependencies = node["dependencies"].as_array().into_iter().flatten();
            let dependencies = dependencies.filter_map(Json::as_str).map(str::to_owned);
            (text(node, "id"), dependencies.collect())
        })
        .collect();
    let mut pending: Vec<&String> = packages
        .iter()
        .filter(|(_, p)| {
            p["source"].is_null()
                && text(p, "manifest_path")
                    .replace('\\', "/")
                    .contains(&inside)
        })
        .map(|(id, _)| id)
        .collect();
    if pending.is_empty() {
        return Ok(None);
    }
    let mut seen = BTreeSet::new();
    let mut found = BTreeSet::new();
    while let Some(id) = pending.pop() {
        if !seen.insert(id) {
            continue;
        }
        pending.extend(needs.get(id).into_iter().flatten());
        let Some(package) = packages.get(id).filter(|p| !p["source"].is_null()) else {
            continue;
        };
        let key = (
            text(package, "name"),
            text(package, "version"),
            text(package, "source"),
        );
        // The same files as the engine's, not only the same name and version.
        if engine
            .get(&key)
            .is_some_and(|sum| lock.get(&key) == Some(sum))
        {
            continue;
        }
        let checksum = lock.get(&key).map(String::as_str).unwrap_or_default();
        found.insert(
            format!("{} {} {} {checksum}", key.0, key.1, key.2)
                .trim_end()
                .to_owned(),
        );
    }
    Ok(Some(found))
}

/// One `(name, version, source)` of a lockfile entry.
fn entry_key(entry: &toml::Value) -> (String, String, String) {
    let text = |key: &str| {
        entry
            .get(key)
            .and_then(toml::Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    (text("name"), text("version"), text("source"))
}

fn entries(lock: &str) -> Result<Vec<toml::Value>, String> {
    let lock: toml::Table = toml::from_str(lock).map_err(|e| format!("Cargo.lock: {e}"))?;
    Ok(lock
        .get("package")
        .and_then(toml::Value::as_array)
        .cloned()
        .unwrap_or_default())
}

fn as_entries(entries: Vec<toml::Value>) -> Result<String, String> {
    let mut lock = toml::Table::new();
    if !entries.is_empty() {
        lock.insert("package".into(), entries.into());
    }
    toml::to_string(&lock).map_err(|e| e.to_string())
}

/// The entries of `lock` that are among `crates`.
fn pins_of(lock: &str, crates: &BTreeSet<String>) -> Result<String, String> {
    let listed = |entry: &toml::Value| {
        let (name, version, source) = entry_key(entry);
        let start = format!("{name} {version} {source}");
        crates
            .iter()
            .any(|c| *c == start || c.starts_with(&format!("{start} ")))
    };
    as_entries(entries(lock)?.into_iter().filter(listed).collect())
}

/// `lock` with the entries of `pins` it does not have, or `None` when it has
/// them all.
pub(crate) fn with_pins(lock: &str, pins: &str) -> Result<Option<String>, String> {
    let mut document: toml::Table = toml::from_str(lock).map_err(|e| format!("Cargo.lock: {e}"))?;
    let mut all = entries(lock)?;
    let mut have: BTreeSet<_> = all.iter().map(entry_key).collect();
    let before = all.len();
    for pin in entries(pins)? {
        if have.insert(entry_key(&pin)) {
            all.push(pin);
        }
    }
    if all.len() == before {
        return Ok(None);
    }
    document.insert("package".into(), all.into());
    toml::to_string(&document)
        .map(Some)
        .map_err(|e| e.to_string())
}

/// Write the workspace [`resolve_generated`] resolves: the generated files, the
/// crates under `scripts/` and `extensions/`, the folders of `packages`, and
/// the lockfile. A path that leaves these points back into the project.
fn write_scratch(
    scratch: &Path,
    project_root: &Path,
    files: &FileSet,
    packages: &BTreeMap<String, PackageUse>,
    lock: &str,
) -> Result<(), String> {
    // The command line may be given a relative folder.
    let absolute = std::path::absolute(project_root)
        .map_err(|e| format!("{}: {e}", project_root.display()))?;
    let project = absolute.to_string_lossy();
    // Cargo cannot read a verbatim path in a manifest.
    let project = project
        .strip_prefix(r"\\?\")
        .unwrap_or(&project)
        .replace('\\', "/");
    let mut copied = vec![
        paths::BUILD_DIR.to_owned(),
        paths::SCRIPTS_DIR.to_owned(),
        paths::LOCAL_PLUGINS_DIR.to_owned(),
    ];
    copied.extend(packages.values().map(|package| package.folder.clone()));

    for (relative, data) in files {
        let data = match manifest_folder(relative) {
            Some(at) => {
                let text = String::from_utf8_lossy(data);
                rebased(&text, at, &project, &copied)?.into_bytes()
            }
            None => data.clone(),
        };
        write(&paths::join(scratch, relative), &data)?;
    }

    // Of the project's own crates Cargo only needs manifests and sources to
    // be there; a package's folder is small and copied whole.
    let mut folders: Vec<(String, bool)> = [paths::SCRIPTS_DIR, paths::LOCAL_PLUGINS_DIR]
        .into_iter()
        .filter(|folder| virtual_fs::is_dir(&paths::join(project_root, folder)))
        .map(|folder| (folder.to_owned(), false))
        .collect();
    folders.extend(
        packages
            .values()
            .map(|package| (package.folder.clone(), true)),
    );
    while let Some((relative, whole)) = folders.pop() {
        let from = paths::join(project_root, &relative);
        let entries =
            virtual_fs::list_dir(&from).map_err(|e| format!("{}: {e:#}", from.display()))?;
        for entry in entries {
            let child = format!("{relative}/{}", entry.name);
            let source = paths::join(project_root, &child);
            if entry.is_dir && !whole && entry.name == "target" {
                continue;
            }
            // A link could lead anywhere, or in a circle.
            if virtual_fs::is_symlink(&source).unwrap_or(true) {
                return Err(format!("{} is a link", source.display()));
            }
            if entry.is_dir {
                folders.push((child, whole));
                continue;
            }
            let manifest = manifest_folder(&child);
            if !whole && manifest.is_none() && !entry.name.ends_with(".rs") {
                continue;
            }
            let mut data = virtual_fs::read_file(&source)
                .map_err(|e| format!("{}: {e:#}", source.display()))?;
            if let Some(at) = manifest {
                // One that does not parse is Cargo's to report, if it is
                // part of the workspace at all.
                let text = String::from_utf8_lossy(&data);
                if let Ok(text) = rebased(&text, at, &project, &copied) {
                    data = text.into_bytes();
                }
            }
            write(&paths::join(scratch, &child), &data)?;
        }
    }
    write(&scratch.join(paths::LOCKFILE), lock.as_bytes())
}

fn write(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        virtual_fs::create_dir_all(parent).map_err(|e| format!("{}: {e:#}", parent.display()))?;
    }
    virtual_fs::create_file(path, data).map_err(|e| format!("{}: {e:#}", path.display()))
}

/// The folder of the `Cargo.toml` at `relative`, when it is one.
fn manifest_folder(relative: &str) -> Option<&str> {
    if relative == paths::ROOT_MANIFEST {
        return Some("");
    }
    relative.strip_suffix("/Cargo.toml")
}

/// `manifest`, of the folder `at`, with every relative dependency `path` that
/// leaves the folders `copied` made absolute into `project`.
fn rebased(manifest: &str, at: &str, project: &str, copied: &[String]) -> Result<String, String> {
    let mut manifest: toml::Table =
        toml::from_str(manifest).map_err(|e| format!("{at}/Cargo.toml: {e}"))?;
    let rebase = |dependencies: &mut toml::Value| {
        let Some(dependencies) = dependencies.as_table_mut() else {
            return;
        };
        for (_, spec) in dependencies.iter_mut() {
            let Some(spec) = spec.as_table_mut() else {
                continue;
            };
            let Some(path) = spec.get("path").and_then(toml::Value::as_str) else {
                continue;
            };
            if Path::new(path).is_absolute() {
                continue;
            }
            let joined = format!("{at}/{path}");
            let absolute = match paths::normalize_rel(&joined) {
                Some(inside)
                    if copied.iter().any(|folder| {
                        inside
                            .strip_prefix(folder.as_str())
                            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
                    }) =>
                {
                    continue;
                }
                Some(inside) => format!("{project}/{inside}"),
                // It climbs out of the project.
                None => format!("{project}/{}", joined.trim_start_matches('/')),
            };
            spec.insert("path".into(), absolute.into());
        }
    };
    for (key, value) in manifest.iter_mut() {
        if DEPENDENCY_TABLES.contains(&key.as_str()) || key.as_str() == "replace" {
            rebase(value);
            continue;
        }
        let Some(table) = value.as_table_mut() else {
            continue;
        };
        match key.as_str() {
            "workspace" => {
                if let Some(dependencies) = table.get_mut("dependencies") {
                    rebase(dependencies);
                }
            }
            "patch" => {
                for (_, source) in table.iter_mut() {
                    rebase(source);
                }
            }
            "target" => {
                for (_, platform) in table.iter_mut() {
                    let Some(platform) = platform.as_table_mut() else {
                        continue;
                    };
                    for (key, dependencies) in platform.iter_mut() {
                        if DEPENDENCY_TABLES.contains(&key.as_str()) {
                            rebase(dependencies);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    toml::to_string(&manifest).map_err(|e| e.to_string())
}

fn remove(dir: &Path) -> Result<(), String> {
    if virtual_fs::is_dir(dir) {
        virtual_fs::delete_path(dir).map_err(|e| format!("{}: {e:#}", dir.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const REGISTRY: &str = "registry+https://github.com/rust-lang/crates.io-index";

    fn lock(packages: &[(&str, &str, &str)]) -> String {
        packages
            .iter()
            .map(|(name, version, checksum)| {
                format!(
                    "[[package]]\nname = \"{name}\"\nversion = \"{version}\"\n\
                     source = \"{REGISTRY}\"\nchecksum = \"{checksum}\"\n"
                )
            })
            .collect()
    }

    fn package(id: &str, source: Option<&str>, manifest: &str) -> Json {
        serde_json::json!({
            "id": id, "name": id, "version": "1.0.0",
            "source": source, "manifest_path": manifest,
        })
    }

    fn node(id: &str, dependencies: &[&str]) -> Json {
        serde_json::json!({ "id": id, "dependencies": dependencies })
    }

    /// `talk` (in the package) needs `serde` (the engine's) and `extra`, which
    /// needs `deeper`; `other` belongs to the game.
    fn metadata() -> Json {
        let inside = r"C:\game\.pulsar\packages\acme.talk-0123456789ab\plugin\Cargo.toml";
        serde_json::json!({
            "packages": [
                package("talk", None, inside),
                package("serde", Some(REGISTRY), "/c/serde/Cargo.toml"),
                package("extra", Some(REGISTRY), "/c/extra/Cargo.toml"),
                package("deeper", Some(REGISTRY), "/c/deeper/Cargo.toml"),
                package("other", Some(REGISTRY), "/c/other/Cargo.toml"),
            ],
            "resolve": { "nodes": [
                node("talk", &["serde", "extra"]),
                node("extra", &["deeper"]),
                node("serde", &[]),
                node("deeper", &[]),
                node("other", &[]),
            ]},
        })
    }

    const FOLDER: &str = ".pulsar/packages/acme.talk-0123456789ab";

    #[test]
    fn the_crates_of_a_package_are_those_the_engine_does_not_have() {
        let all = lock(&[
            ("serde", "1.0.0", "s"),
            ("extra", "1.0.0", "e"),
            ("deeper", "1.0.0", "d"),
            ("other", "1.0.0", "o"),
        ]);
        let engine = lock(&[("serde", "1.0.0", "s")]);
        let found = crates_of(&metadata(), &all, &engine, FOLDER)
            .unwrap()
            .unwrap();
        assert_eq!(
            found.into_iter().collect::<Vec<_>>(),
            [
                format!("deeper 1.0.0 {REGISTRY} d"),
                format!("extra 1.0.0 {REGISTRY} e"),
            ]
        );
        let none = crates_of(&metadata(), &all, &engine, ".pulsar/packages/none").unwrap();
        assert_eq!(none, None);
    }

    #[test]
    fn a_permission_is_for_the_files_and_no_more_crates() {
        let dir = tempfile::tempdir().unwrap();
        let trust = TrustStore::at(dir.path().join("trust.json"));
        let crates = |names: &[&str]| -> BTreeSet<String> {
            names.iter().map(|n| (*n).to_owned()).collect()
        };
        assert!(!trust.allows_package("files"));
        trust
            .allow_package(&Review {
                package: "acme.talk".into(),
                version: "1.0.0".into(),
                sha256: "files".into(),
                plugins: Vec::new(),
                crates: crates(&["a", "b"]),
                pins: String::new(),
                engine: None,
                other_engine: false,
            })
            .unwrap();
        assert!(trust.allows_package("files"));
        assert!(trust.allows_crates("files", &crates(&["a"])));
        assert!(!trust.allows_crates("files", &crates(&["a", "c"])));
        assert!(!trust.allows_crates("changed files", &crates(&[])));
    }

    #[test]
    fn native_code_is_held_to_the_engine_minor_version() {
        let dir = tempfile::tempdir().unwrap();
        let trust = TrustStore::at(dir.path().join("trust.json"));
        let here = package_manager::engine_version();
        let same = Version::new(here.major, here.minor, here.patch + 7);
        let other = if here.minor == 0 { 1 } else { here.minor - 1 };
        let older = Version::new(here.major, other, 0);

        assert!(trust.runs_on_this_engine("files", Some(&same)));
        assert!(trust.runs_on_this_engine("files", None));
        assert!(!trust.runs_on_this_engine("files", Some(&older)));
        // Allowing on this engine is what "Try anyway" remembers.
        trust
            .allow_package(&Review {
                package: "acme.talk".into(),
                version: "1.0.0".into(),
                sha256: "files".into(),
                plugins: Vec::new(),
                crates: BTreeSet::new(),
                pins: String::new(),
                engine: Some(older.clone()),
                other_engine: true,
            })
            .unwrap();
        assert!(trust.runs_on_this_engine("files", Some(&older)));
        assert!(!trust.runs_on_this_engine("changed files", Some(&older)));

        // As an engine update leaves it: allowed, but on another minor only.
        let file = trust.permissions_file();
        let text = virtual_fs::read_to_string(&file).unwrap();
        let text = text.replace(&format!("\"{}\"", minor(&here)), "\"0.0\"");
        virtual_fs::write_file_atomically(&file, text.as_bytes()).unwrap();
        assert!(!trust.runs_on_this_engine("files", Some(&older)));
        assert!(!trust.runs_on_this_engine("files", None));
        assert!(trust.runs_on_this_engine("files", Some(&same)));
    }

    #[test]
    fn allowed_versions_are_put_into_a_lockfile_that_lacks_them() {
        let resolved = lock(&[("extra", "1.0.0", "e"), ("other", "1.0.0", "o")]);
        let crates = BTreeSet::from([format!("extra 1.0.0 {REGISTRY} e")]);
        let pins = pins_of(&resolved, &crates).unwrap();
        assert_eq!(locked(&pins).unwrap().len(), 1);
        let project = lock(&[("serde", "1.0.0", "s")]);
        let pinned = with_pins(&project, &pins).unwrap().unwrap();
        assert_eq!(locked(&pinned).unwrap().len(), 2);
        assert_eq!(with_pins(&pinned, &pins).unwrap(), None);
    }

    #[test]
    fn paths_that_leave_the_scratch_workspace_point_back_into_the_project() {
        let manifest = "[dependencies]\nhelper = { path = \"../../../scripts/helper\" }\n\
            lib = { path = \"../../../libs/a\" }\nserde = \"1\"\n\
            [target.'cfg(unix)'.build-dependencies]\nout = { path = \"../../../../x\" }\n";
        let copied = [".pulsar/build".to_owned(), "scripts".to_owned()];
        let made = rebased(manifest, ".pulsar/build/game", "/home/me/game", &copied).unwrap();
        let made: toml::Table = toml::from_str(&made).unwrap();
        let dependencies = &made["dependencies"];
        assert_eq!(
            dependencies["helper"]["path"].as_str(),
            Some("../../../scripts/helper")
        );
        assert_eq!(
            dependencies["lib"]["path"].as_str(),
            Some("/home/me/game/libs/a")
        );
        assert_eq!(dependencies["serde"].as_str(), Some("1"));
        let out = &made["target"]["cfg(unix)"]["build-dependencies"]["out"];
        assert_eq!(
            out["path"].as_str(),
            Some("/home/me/game/.pulsar/build/game/../../../../x")
        );

        let root = "[workspace]\nmembers = [\".pulsar/build/game\"]\n\
            [workspace.dependencies]\ng = { path = \".pulsar/sdk/g\" }\n\
            [patch.crates-io]\nx = { path = \".pulsar/sdk/x\" }\n";
        let made = rebased(root, "", "/home/me/game", &copied).unwrap();
        let made: toml::Table = toml::from_str(&made).unwrap();
        assert_eq!(
            made["workspace"]["dependencies"]["g"]["path"].as_str(),
            Some("/home/me/game/.pulsar/sdk/g")
        );
        assert_eq!(
            made["patch"]["crates-io"]["x"]["path"].as_str(),
            Some("/home/me/game/.pulsar/sdk/x")
        );
    }
}
