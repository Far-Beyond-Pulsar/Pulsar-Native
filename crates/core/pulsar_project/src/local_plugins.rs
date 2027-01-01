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
mod reach;

pub use pulsar_project_trust::TRUST_FILE;
pub use reach::EngineDependency;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use engine_fs::providers::{FsProvider, LocalFsProvider};
use engine_fs::virtual_fs;
use pulsar_plugins::{PluginDescriptor, ProjectPlugins, DESCRIPTOR_FILE};
use pulsar_project_trust::{ProjectTrust, TrustList};

use crate::descriptor::ProjectDescriptor;
use crate::external::{ExternalStore, HOST};
use crate::{package_plugins, paths};

/// A plugin of the project that can be built.
#[derive(Clone, Debug, PartialEq)]
pub struct LocalPlugin {
    /// Its folder, project-relative (`extensions/<folder>`).
    pub dir: String,
    pub descriptor: PluginDescriptor,
    /// What its root crate's `Cargo.toml` says about it.
    pub package: pulsar_plugins::Package,
    /// Its README, read from its files.
    pub readme: Option<pulsar_plugins::Document>,
    /// Its changelog, read from its files.
    pub changelog: Option<pulsar_plugins::Document>,
    /// Its root crate and the crates it depends on by path.
    pub crates: Vec<LocalCrate>,
}

/// A crate of a project plugin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalCrate {
    pub name: String,
    /// Whether it compiles when all of the game's workspace does.
    pub built_with_the_workspace: bool,
    /// Dependencies it takes from the engine (`{ workspace = true }`).
    pub engine_dependencies: Vec<EngineDependency>,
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

/// The members of the project's generated workspace that whoever compiles all
/// of it leaves out: the crates of plugins that only an editor feature uses, or
/// whose own default features need the editor. A game has only stand-ins for the
/// editor's crates, which do not compile.
pub fn left_out_of_workspace_builds(project_root: &Path, trust: &TrustStore) -> BTreeSet<String> {
    let Ok(project) = ProjectDescriptor::read(project_root) else {
        return BTreeSet::new();
    };
    // Which plugins the last sync linked: it leaves out more than `in_game`,
    // such as one with a crate named as another of the project's.
    let game = read_manifest(&paths::join(project_root, paths::GAME_DIR)).unwrap_or_default();
    let linked = game.get("dependencies").and_then(toml::Value::as_table);
    in_game(project_root, &project.plugins, trust)
        .into_iter()
        .filter(|plugin| linked.is_some_and(|linked| linked.contains_key(&plugin.descriptor.root)))
        .flat_map(|plugin| plugin.crates)
        .filter(|krate| !krate.built_with_the_workspace)
        .map(|krate| krate.name)
        .collect()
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
            "it is marked `editor_only`, which a project's plugin cannot be: remove that, and put \
             its editor tools behind a feature `editor` of its root crate"
                .to_owned(),
        );
    }

    let mut crates = Vec::new();
    let mut manifests = BTreeMap::new();
    let mut pending = vec![path.to_path_buf()];
    let mut seen = BTreeSet::new();
    while let Some(crate_dir) = pending.pop() {
        let (krate, manifest, local) = read_crate(&crate_dir)?;
        if !seen.insert(krate.name.clone()) {
            continue;
        }
        pending.extend(local);
        manifests.insert(krate.name.clone(), manifest);
        crates.push(krate);
    }
    // The first read is the root crate's.
    if crates[0].name != descriptor.root {
        return Err(format!(
            "{DESCRIPTOR_FILE} names the root crate `{}`, but the package in this folder is `{}`",
            descriptor.root, crates[0].name
        ));
    }
    let mut named = reach::engine_dependencies(&descriptor.root, &manifests);
    let built = reach::built_with_the_workspace(&descriptor.root, &manifests);
    for krate in &mut crates {
        krate.built_with_the_workspace = built.contains(&krate.name);
        krate.engine_dependencies = named.remove(&krate.name).unwrap_or_default();
    }
    let manifest = read_manifest(path)?;
    Ok(LocalPlugin {
        dir: dir.to_owned(),
        readme: read_readme(path, &descriptor, &manifest),
        changelog: descriptor
            .changelog
            .as_deref()
            .and_then(|name| read_document(path, name)),
        package: pulsar_plugins::Package::of_manifest(&manifest),
        descriptor,
        crates,
    })
}

/// The README in `path`: the one the descriptor names, else the one Cargo
/// would find. None when it is outside the folder, over
/// [`pulsar_plugins::DOCUMENT_LIMIT`] or unreadable: the page does without.
fn read_readme(
    path: &Path,
    descriptor: &PluginDescriptor,
    manifest: &toml::Table,
) -> Option<pulsar_plugins::Document> {
    let stated = manifest.get("package").and_then(|p| p.get("readme"));
    let name = match (&descriptor.readme, stated) {
        (Some(name), _) => name.as_str(),
        (None, Some(value)) => value.as_str()?,
        (None, None) => "README.md",
    };
    read_document(path, name)
}

/// The file `name` of the plugin in `path`, under the same limits.
fn read_document(path: &Path, name: &str) -> Option<pulsar_plugins::Document> {
    let inside = Path::new(name).components().all(|part| {
        matches!(
            part,
            std::path::Component::Normal(_) | std::path::Component::CurDir
        )
    });
    let text = inside
        .then(|| virtual_fs::read_to_string(&path.join(name)).ok())
        .flatten()
        .filter(|text| text.len() <= pulsar_plugins::DOCUMENT_LIMIT)?;
    Some(pulsar_plugins::Document {
        path: name.to_owned(),
        text,
    })
}

fn read_manifest(dir: &Path) -> Result<toml::Table, String> {
    let path = dir.join("Cargo.toml");
    let shown = path.display();
    let text = virtual_fs::read_to_string(&path).map_err(|_| format!("no {shown}"))?;
    toml::from_str(&text).map_err(|error| format!("{shown}: {error}"))
}

/// The valid `package.name` of `manifest`.
fn package_name(manifest: &toml::Table) -> Option<&str> {
    manifest
        .get("package")?
        .get("name")?
        .as_str()
        .filter(|name| is_package_name(name))
}

/// The crate in `dir` without its engine dependencies and whether it
/// compiles with the workspace, which take the plugin's other crates to tell ([`reach`]), what its manifest says of them, and the
/// folders of its local dependencies.
fn read_crate(dir: &Path) -> Result<(LocalCrate, reach::Manifest, Vec<PathBuf>), String> {
    let manifest = read_manifest(dir)?;
    let manifest_path = dir.join("Cargo.toml");
    let shown = manifest_path.display();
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
    let name = package_name(&manifest)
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

    let targets = manifest.get("target").and_then(toml::Value::as_table);
    let of_targets = targets
        .into_iter()
        .flat_map(|targets| targets.values().filter_map(toml::Value::as_table));
    let tables = std::iter::once(&manifest)
        .chain(of_targets)
        .flat_map(|table| {
            crate::package_plugins::DEPENDENCY_TABLES
                .iter()
                .filter_map(|key| table.get(*key).and_then(toml::Value::as_table))
        });
    let features: BTreeMap<String, Vec<String>> = manifest
        .get("features")
        .and_then(toml::Value::as_table)
        .into_iter()
        .flatten()
        .map(|(feature, list)| (feature.clone(), strings(Some(list))))
        .collect();
    let mut dependencies = Vec::new();
    let mut local = Vec::new();
    for (key, spec) in tables.flatten() {
        let flag = |field: &str| spec.get(field).and_then(toml::Value::as_bool);
        let source = if flag("workspace") == Some(true) {
            reach::Source::Engine
        } else if let Some(path) = spec.get("path").and_then(toml::Value::as_str) {
            let folder = dir.join(path);
            let package = package_name(&read_manifest(&folder)?)
                .unwrap_or(key)
                .to_owned();
            local.push(folder);
            reach::Source::Local(package)
        } else {
            reach::Source::Elsewhere
        };
        dependencies.push(reach::Dependency {
            key: key.clone(),
            source,
            optional: flag("optional") == Some(true),
            default_features: flag("default-features") != Some(false),
            features: strings(spec.get("features")),
        });
    }
    Ok((
        LocalCrate {
            name,
            built_with_the_workspace: false,
            engine_dependencies: Vec::new(),
            default_features: features.contains_key(crate::sdk::index::DEFAULT_FEATURES),
        },
        reach::Manifest {
            dependencies,
            features,
        },
        local,
    ))
}

/// The strings of a TOML list.
fn strings(list: Option<&toml::Value>) -> Vec<String> {
    list.and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(toml::Value::as_str)
        .map(str::to_owned)
        .collect()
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

/// Which projects' plugins and native libraries the user allowed on this
/// machine ([`ProjectTrust`]).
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

    /// Whether the user allowed the native code of the project at
    /// `project_root`.
    pub fn allows(&self, project_root: &Path) -> bool {
        self.list().allows(project_root)
    }

    pub fn allow(&self, project_root: &Path) -> Result<(), String> {
        self.list().allow(project_root)
    }

    pub fn revoke(&self, project_root: &Path) -> Result<(), String> {
        self.list().revoke(project_root)
    }

    fn list(&self) -> ProjectTrust {
        ProjectTrust::at(self.file.clone())
    }
}

/// Whether the project has crates in `native/`, whose libraries a game loads
/// once the project is allowed.
pub fn has_native_crates(project_root: &Path) -> bool {
    let crates = virtual_fs::list_dir(&project_root.join("native")).unwrap_or_default();
    crates.iter().any(|entry| entry.is_dir)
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
