//! The project's own plugins: plugins that live in the project's
//! `extensions/` folder, so a project can add to the engine without changing
//! it.
//!
//! ```text
//! <project>/extensions/<folder>/pulsar-plugin.toml   the descriptor
//! <project>/extensions/<folder>/Cargo.toml           its root crate
//! ```
//!
//! They are native code: building one runs its build script, and the game
//! runs it with the user's rights. So a game is built with them only after the
//! user allowed this project's plugins once on this machine ([`TrustStore`],
//! kept in the user's app data: a project cannot allow itself).
//!
//! Reading them ([`discover`]) reads TOML and runs nothing. One that cannot be
//! built into the game is [`BrokenPlugin`], left out with its reason, so it
//! never takes the rest of the project with it.
//!
//! The game built from the project (Play, Build & Run, packaging) links the
//! enabled ones like the engine's plugins, and an editor built from a source
//! checkout also loads those set up as libraries
//! ([`editor`]). The folder is not `plugins/`, which in every project is
//! the read-only folder of the files plugins provide.

pub mod editor;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use engine_fs::providers::{FsProvider, LocalFsProvider};
use engine_fs::virtual_fs;
use pulsar_plugins::{PluginDescriptor, ProjectPlugins, DESCRIPTOR_FILE};
use serde::{Deserialize, Serialize};

use crate::external::{ExternalStore, HOST};
use crate::{package_plugins, paths};

/// A plugin of the project that can be built.
#[derive(Clone, Debug, PartialEq)]
pub struct LocalPlugin {
    /// Its folder, project-relative (`extensions/<folder>`).
    pub dir: String,
    pub descriptor: PluginDescriptor,
    /// Its root crate and the crates it depends on by path.
    pub crates: Vec<LocalCrate>,
}

/// A crate of a project plugin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalCrate {
    pub name: String,
    /// Dependencies it takes from the engine (`{ workspace = true }`).
    pub engine_dependencies: Vec<String>,
    /// Whether it has default features, which a dedicated server leaves out.
    pub default_features: bool,
}

/// A folder under `extensions/` that looks like a plugin and cannot be built.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrokenPlugin {
    /// Its folder, project-relative.
    pub dir: String,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LocalPlugins {
    /// Sorted by folder.
    pub plugins: Vec<LocalPlugin>,
    pub broken: Vec<BrokenPlugin>,
}

impl LocalPlugins {
    pub fn is_empty(&self) -> bool {
        self.plugins.is_empty() && self.broken.is_empty()
    }
}

/// The plugins that the project's game is built with on this machine, its own
/// and its packages': on, allowed, and with what they need from their vendors
/// here.
pub fn in_game(
    project_root: &Path,
    listed: &ProjectPlugins,
    trust: &TrustStore,
) -> Vec<LocalPlugin> {
    let external = trust.external();
    let mut plugins = Vec::new();
    if trust.allows(project_root) {
        plugins = discover(project_root).plugins;
    }
    for found in package_plugins::allowed(project_root, trust) {
        let id = &found.plugin.descriptor.id;
        if trust.runs_on_this_engine(&found.sha256, found.engine.as_ref())
            && !plugins.iter().any(|own| own.descriptor.id == *id)
        {
            plugins.push(found.plugin);
        }
    }
    plugins.retain(|plugin| {
        package_plugins::is_on(listed, plugin)
            && external.lacking(&plugin.descriptor, HOST).is_none()
    });
    plugins
}

/// The plugins in the project's `extensions/` folder. A folder with neither a
/// descriptor nor a `Cargo.toml` is not a plugin.
pub fn discover(project_root: &Path) -> LocalPlugins {
    let mut found = LocalPlugins::default();
    let root = paths::join(project_root, paths::LOCAL_PLUGINS_DIR);
    if !virtual_fs::is_dir(&root) {
        return found;
    }
    let mut entries = virtual_fs::list_dir(&root).unwrap_or_default();
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    let mut ids = BTreeSet::new();
    let mut names = BTreeSet::new();
    for entry in entries.into_iter().filter(|entry| entry.is_dir) {
        let path = root.join(&entry.name);
        let dir = format!("{}/{}", paths::LOCAL_PLUGINS_DIR, entry.name);
        if !virtual_fs::is_file(&path.join(DESCRIPTOR_FILE))
            && !virtual_fs::is_file(&path.join("Cargo.toml"))
        {
            continue;
        }
        let checked = read_plugin(&path, &dir).and_then(|plugin| {
            if ids.contains(&plugin.descriptor.id) {
                return Err(format!(
                    "another plugin of this project already has the id `{}`",
                    plugin.descriptor.id
                ));
            }
            if let Some(taken) = plugin.crates.iter().find(|c| names.contains(&c.name)) {
                return Err(format!(
                    "another plugin of this project already has a crate named `{}`",
                    taken.name
                ));
            }
            Ok(plugin)
        });
        match checked {
            Ok(plugin) => {
                ids.insert(plugin.descriptor.id.clone());
                names.extend(plugin.crates.iter().map(|c| c.name.clone()));
                found.plugins.push(plugin);
            }
            Err(message) => found.broken.push(BrokenPlugin { dir, message }),
        }
    }
    found
}

/// The plugin in `path`, or why the game could not be built with it. What is
/// checked here is what would stop Cargo from loading the game's whole
/// workspace; a compile error is the build's to report.
pub(crate) fn read_plugin(path: &Path, dir: &str) -> Result<LocalPlugin, String> {
    let descriptor = virtual_fs::read_to_string(&path.join(DESCRIPTOR_FILE))
        .map_err(|_| format!("it has no {DESCRIPTOR_FILE}"))?;
    let descriptor = PluginDescriptor::parse(&descriptor)
        .map_err(|error| format!("{DESCRIPTOR_FILE}: {error}"))?;
    if descriptor.editor_only {
        return Err(
            "it is an editor tool (`editor_only`), and a project's editor tools are not loaded"
                .to_owned(),
        );
    }

    let mut crates = Vec::new();
    let mut pending = vec![path.to_path_buf()];
    let mut seen = BTreeSet::new();
    while let Some(crate_dir) = pending.pop() {
        let (krate, local) = read_crate(&crate_dir)?;
        if !seen.insert(krate.name.clone()) {
            continue;
        }
        pending.extend(local.iter().map(|relative| crate_dir.join(relative)));
        crates.push(krate);
    }
    // The first read is the root crate's.
    if crates[0].name != descriptor.root {
        return Err(format!(
            "{DESCRIPTOR_FILE} names the root crate `{}`, but the package in this folder is `{}`",
            descriptor.root, crates[0].name
        ));
    }
    Ok(LocalPlugin {
        dir: dir.to_owned(),
        descriptor,
        crates,
    })
}

/// The crate in `dir` and the paths of its local dependencies.
fn read_crate(dir: &Path) -> Result<(LocalCrate, Vec<String>), String> {
    let manifest_path = dir.join("Cargo.toml");
    let shown = manifest_path.display();
    let text = virtual_fs::read_to_string(&manifest_path).map_err(|_| format!("no {shown}"))?;
    let manifest: toml::Table =
        toml::from_str(&text).map_err(|error| format!("{shown}: {error}"))?;
    if manifest.contains_key("workspace") {
        return Err(format!(
            "{shown} declares its own [workspace]; a project plugin is part of the game's"
        ));
    }
    let package = manifest
        .get("package")
        .and_then(toml::Value::as_table)
        .ok_or_else(|| format!("{shown} has no [package]"))?;
    if package.contains_key("workspace") {
        return Err(format!("{shown}: remove `package.workspace`"));
    }
    let name = package
        .get("name")
        .and_then(toml::Value::as_str)
        .filter(|name| is_package_name(name))
        .ok_or_else(|| format!("{shown} has no valid `package.name`"))?
        .to_owned();
    let inherits = |value: &toml::Value| value.get("workspace").is_some();
    if let Some((field, _)) = package.iter().find(|(_, value)| inherits(value)) {
        return Err(format!(
            "{shown}: the game's workspace has no `package.{field}` to inherit; write the value"
        ));
    }
    if manifest.get("lints").is_some_and(inherits) {
        return Err(format!(
            "{shown}: the game's workspace has no lints to inherit"
        ));
    }

    let mut tables: Vec<&toml::Table> = ["dependencies", "build-dependencies", "dev-dependencies"]
        .iter()
        .filter_map(|key| manifest.get(*key).and_then(toml::Value::as_table))
        .collect();
    if let Some(targets) = manifest.get("target").and_then(toml::Value::as_table) {
        for target in targets.values().filter_map(toml::Value::as_table) {
            tables.extend(
                ["dependencies", "build-dependencies"]
                    .iter()
                    .filter_map(|key| target.get(*key).and_then(toml::Value::as_table)),
            );
        }
    }
    let mut engine_dependencies = Vec::new();
    let mut local = Vec::new();
    for (dependency, spec) in tables.into_iter().flatten() {
        if spec.get("workspace").and_then(toml::Value::as_bool) == Some(true) {
            engine_dependencies.push(dependency.clone());
        }
        if let Some(path) = spec.get("path").and_then(toml::Value::as_str) {
            local.push(path.to_owned());
        }
    }
    Ok((
        LocalCrate {
            name,
            engine_dependencies,
            default_features: manifest.get("features").is_some_and(|features| {
                features.get(crate::sdk::index::DEFAULT_FEATURES).is_some()
            }),
        },
        local,
    ))
}

fn is_package_name(name: &str) -> bool {
    name.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// How many of the project's plugins wait for the user to allow them: what a
/// build would leave out for that reason alone.
pub fn awaiting_consent(project_root: &Path, trust: &TrustStore) -> usize {
    let count = discover(project_root).plugins.len();
    if count == 0 || trust.allows(project_root) {
        0
    } else {
        count
    }
}

/// The trust file, in the user's app data.
pub const TRUST_FILE: &str = "project_plugin_trust.json";

/// Projects remembered; the oldest is forgotten past it.
const TRUST_LIMIT: usize = 512;

#[derive(Default, Serialize, Deserialize)]
struct TrustList {
    /// Project folders, canonical, oldest first.
    #[serde(default)]
    allowed: Vec<String>,
}

/// Which projects' plugins the user allowed on this machine. Kept outside
/// every project, so opening or cloning one never allows anything.
#[derive(Clone, Debug)]
pub struct TrustStore {
    pub(crate) file: PathBuf,
}

impl TrustStore {
    /// The user's.
    pub fn user() -> Self {
        Self::at(pulsar_install_layout::appdata_dir().join(TRUST_FILE))
    }

    /// One kept in `file`.
    pub fn at(file: PathBuf) -> Self {
        Self { file }
    }

    /// What the user accepted and downloaded for plugins, kept beside it.
    pub fn external(&self) -> ExternalStore {
        ExternalStore::at(self.file.with_file_name("external"))
    }

    /// The descriptors of the plugins of every allowed project that is here,
    /// enabled or not. Unlike the rest of this store, which reads a damaged
    /// file as empty, any read that fails is an error: whoever removes what no
    /// plugin asks for must not mistake it for "asks for nothing".
    pub(crate) fn project_descriptors(&self) -> Result<Vec<PluginDescriptor>, String> {
        let fs = LocalFsProvider::new();
        let list: TrustList = match found(fs.read_file(&self.file), &self.file)? {
            Some(bytes) => serde_json::from_slice(&bytes)
                .map_err(|error| format!("{}: {error}", self.file.display()))?,
            None => TrustList::default(),
        };
        let mut descriptors = Vec::new();
        for project in list.allowed {
            let root = paths::join(Path::new(&project), paths::LOCAL_PLUGINS_DIR);
            let Some(entries) = found(fs.list_dir(&root), &root)? else {
                continue;
            };
            for entry in entries {
                if !entry.is_dir {
                    continue;
                }
                let path = root.join(&entry.name).join(DESCRIPTOR_FILE);
                let Some(bytes) = found(fs.read_file(&path), &path)? else {
                    continue;
                };
                let descriptor = String::from_utf8(bytes)
                    .map_err(|error| error.to_string())
                    .and_then(|text| PluginDescriptor::parse(&text))
                    .map_err(|error| format!("{}: {error}", path.display()))?;
                descriptors.push(descriptor);
            }
        }
        Ok(descriptors)
    }

    /// Whether the user allowed the plugins of the project at `project_root`.
    pub fn allows(&self, project_root: &Path) -> bool {
        key(project_root).is_some_and(|key| self.read().allowed.contains(&key))
    }

    pub fn allow(&self, project_root: &Path) -> Result<(), String> {
        let key = key(project_root)
            .ok_or_else(|| format!("{} is not a local folder", project_root.display()))?;
        let mut list = self.read();
        list.allowed.retain(|allowed| *allowed != key);
        list.allowed.push(key);
        let excess = list.allowed.len().saturating_sub(TRUST_LIMIT);
        list.allowed.drain(..excess);
        self.write(&list)
    }

    pub fn revoke(&self, project_root: &Path) -> Result<(), String> {
        let Some(key) = key(project_root) else {
            return Ok(());
        };
        let mut list = self.read();
        list.allowed.retain(|allowed| *allowed != key);
        self.write(&list)
    }

    /// An unreadable or damaged file allows nothing.
    fn read(&self) -> TrustList {
        LocalFsProvider::new()
            .read_file(&self.file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn write(&self, list: &TrustList) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(list).map_err(|error| error.to_string())?;
        LocalFsProvider::new()
            .write_file_atomically(&self.file, &bytes)
            .map_err(|error| format!("{}: {error:#}", self.file.display()))
    }
}

/// What was read, `None` where there is nothing to read.
fn found<T, E>(read: Result<T, E>, path: &Path) -> Result<Option<T>, String>
where
    E: std::ops::Deref<Target = dyn std::error::Error + Send + Sync + 'static>,
{
    match read {
        Ok(read) => Ok(Some(read)),
        Err(error)
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound) =>
        {
            Ok(None)
        }
        Err(error) => Err(format!("{}: {}", path.display(), &*error)),
    }
}

/// A local project's identity: its canonical folder. `None` for one that is
/// not on this disk.
fn key(project_root: &Path) -> Option<String> {
    if virtual_fs::is_cloud_path(project_root) {
        return None;
    }
    let canonical = LocalFsProvider::new().canonicalize(project_root).ok()?;
    Some(canonical.to_string_lossy().into_owned())
}
