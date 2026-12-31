//! The project model: everything the generated files are made from, read
//! from the project's inputs. Rendering ([`crate::render`]) touches no file.
//!
//! Inputs: `Pulsar.toml` (identity, plugins), the project's own plugins
//! under `extensions/`, the scripts crates under
//! `scripts/` (their manifests), the classes whose compile target is Rust
//! (their compiled modules and prefabs), and the SDK index (which plugins
//! exist, which crate names are taken).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use engine_fs::virtual_fs;
use pulsar_language::{Language, LanguageRegistry, NativeLanguage, NativeSources};
use pulsar_plugins::{ContractKind, PluginDescriptor, ProjectPlugins};

use crate::descriptor::ProjectDescriptor;
use crate::error::SyncError;
use crate::external::HOST;
use crate::local_plugins::{self, LocalPlugin, TrustStore};
use crate::package_plugins::{self, PackageUse};
use crate::paths;
use crate::sdk::SdkIndex;

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectModel {
    /// The game crate's package name (a Rust identifier).
    pub package: String,
    /// The executable's name: the package's.
    pub bin: String,
    /// The Play-In-Editor library's name.
    pub lib: String,
    pub version: String,
    /// Root crates of the enabled runtime plugins, sorted.
    pub plugin_roots: Vec<String>,
    /// Their component crates, which game code can name.
    pub component_crates: Vec<String>,
    /// The enabled plugins of the project's own (`extensions/`), sorted by
    /// package; none until the user allowed them.
    pub local_plugins: Vec<LocalDependency>,
    /// The engine crates that only those plugins' editor features use, which
    /// games do not get, and the features named of each. Cargo wants to find
    /// them all the same ([`crate::render`] writes stand-ins).
    pub editor_crates: BTreeMap<String, BTreeSet<String>>,
    /// The packages from GitHub, by id, whose plugins are among
    /// `local_plugins`. What they resolve to is checked against their
    /// permission before anything of them is generated.
    pub packages_used: BTreeMap<String, PackageUse>,
    /// The plugins of both lists a dedicated server leaves out.
    pub client_only: BTreeSet<String>,
    /// The runtime, plugin and component crates that have default features:
    /// what a client has and a dedicated server does not.
    pub client_features: BTreeSet<String>,
    /// Sorted by directory.
    pub scripts: Vec<ScriptCrate>,
    /// The crate of the project's `src/`, if it has code.
    pub code: Option<GameCode>,
    /// Classes compiled to Rust, sorted by module name.
    pub classes: Vec<RustClass>,
    /// Whether the project has a toolchain file of its own, which the
    /// generator then leaves in charge.
    pub own_toolchain: bool,
    /// What is wrong but does not stop the game building (an unresolved
    /// plugin requirement, a class set to Rust that has no compiled module).
    pub problems: Vec<String>,
    /// The problems among those that a game must not be built with: a plugin
    /// it needs is not there or does not fit ([`missing_plugins`]).
    pub missing_plugins: Vec<String>,
}

/// The package name of the crate that compiles `src/`.
pub const CODE_PACKAGE: &str = "game_code";

#[derive(Clone, Debug, PartialEq)]
pub struct GameCode {
    /// Its `lib.rs`, written by the sources' language.
    pub root: String,
    /// The project's own dependencies, paths relative to the crate.
    pub dependencies: toml::Table,
}

impl GameCode {
    /// Whether the crate root declares a top-level module `name`.
    pub(crate) fn declares(&self, name: &str) -> bool {
        let line = format!("pub mod {name}");
        self.root.lines().any(|written| {
            written
                .strip_prefix(&line)
                .is_some_and(|rest| rest.starts_with([';', ' ']))
        })
    }
}

/// A project plugin's root crate, linked into the game.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalDependency {
    pub package: String,
    /// Its folder, project-relative.
    pub dir: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptCrate {
    /// Its package name.
    pub name: String,
    /// Its directory under `scripts/`.
    pub dir: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RustClass {
    /// The module name in the game crate.
    pub module: String,
    /// The generated actor (`pulsar_script_codegen::actor`).
    pub source: String,
}

/// The compile target that generates the class into the game crate.
pub const COMPILE_TARGET_RUST: &str = "rust";

impl ProjectModel {
    /// The package of the Play-In-Editor library.
    pub fn play_package(&self) -> String {
        format!("{}_play", self.package)
    }

    pub fn resolve(
        project_root: &Path,
        descriptor: &ProjectDescriptor,
        index: &SdkIndex,
        trust: &TrustStore,
    ) -> Result<Self, SyncError> {
        Self::resolve_without(project_root, descriptor, index, trust, &BTreeSet::new())
    }

    /// [`Self::resolve`], leaving out the plugins of the packages `without`.
    pub fn resolve_without(
        project_root: &Path,
        descriptor: &ProjectDescriptor,
        index: &SdkIndex,
        trust: &TrustStore,
        without: &BTreeSet<String>,
    ) -> Result<Self, SyncError> {
        Self::build(project_root, descriptor, index, trust, without, None)
    }

    /// [`Self::resolve`] as it would be with the package `id` allowed and all
    /// its plugins on, to find what they would compile. Never written.
    pub(crate) fn resolve_reviewing(
        project_root: &Path,
        descriptor: &ProjectDescriptor,
        index: &SdkIndex,
        trust: &TrustStore,
        id: &str,
    ) -> Result<Self, SyncError> {
        Self::build(
            project_root,
            descriptor,
            index,
            trust,
            &BTreeSet::new(),
            Some(id),
        )
    }

    fn build(
        project_root: &Path,
        descriptor: &ProjectDescriptor,
        index: &SdkIndex,
        trust: &TrustStore,
        without: &BTreeSet<String>,
        reviewing: Option<&str>,
    ) -> Result<Self, SyncError> {
        let mut problems = Vec::new();

        let mut installed = index.plugin_descriptors().map_err(SyncError::Sdk)?;
        let scripts = scripts_crates(project_root, index, &mut problems)?;
        let (mut local, mut left_out, local_unread) = usable_local_plugins(
            project_root,
            index,
            &installed,
            &scripts,
            &descriptor.plugins,
            trust,
            &mut problems,
        );
        let (packages_used, packages_unread) = add_package_plugins(
            project_root,
            index,
            &installed,
            &scripts,
            &descriptor.plugins,
            trust,
            without,
            reviewing,
            &mut local,
            &mut left_out,
            &mut problems,
        );
        let unread = local_unread || packages_unread;
        installed.extend(local.iter().map(|plugin| plugin.descriptor.clone()));
        installed.sort_by(|a, b| a.id.cmp(&b.id));
        let resolution = pulsar_plugins::resolve(&installed, &descriptor.plugins);
        // A project plugin left out is installed, just not built: its own
        // problem above says why.
        problems.extend(
            resolution
                .problems
                .iter()
                .filter(|problem| {
                    !matches!(problem, pulsar_plugins::Problem::NotInstalled { plugin }
                        if left_out.contains_key(plugin))
                })
                .map(|problem| resolution.explain(problem)),
        );
        let missing_plugins = missing_plugins(
            &resolution,
            &installed,
            &descriptor.plugins,
            &left_out,
            unread,
        );
        let mut plugin_roots = Vec::new();
        let mut local_dependencies = Vec::new();
        for root in resolution.runtime_roots(&installed) {
            match local.iter().find(|plugin| plugin.descriptor.root == root) {
                Some(plugin) => local_dependencies.push(LocalDependency {
                    package: root.to_owned(),
                    dir: plugin.dir.clone(),
                }),
                None => plugin_roots.push(root.to_owned()),
            }
        }
        plugin_roots.sort();
        local_dependencies.sort_by(|a, b| a.package.cmp(&b.package));
        let editor_crates = crate::render::editor_crates(
            index,
            local.iter().filter(|plugin| {
                local_dependencies
                    .iter()
                    .any(|linked| linked.package == plugin.descriptor.root)
            }),
        );
        let component_crates = component_crates(index, &installed, &plugin_roots);
        let client_only = installed
            .iter()
            .filter(|plugin| plugin.client_only)
            .map(|plugin| plugin.root.clone())
            .collect();
        let client_features = [crate::render::GAME_CRATE]
            .into_iter()
            .chain(plugin_roots.iter().map(String::as_str))
            .chain(component_crates.iter().map(String::as_str))
            .filter(|name| {
                index
                    .package_by_name(name)
                    .is_some_and(|package| package.default_features)
            })
            .chain(
                local
                    .iter()
                    .flat_map(|plugin| &plugin.crates)
                    .filter(|krate| krate.default_features)
                    .map(|krate| krate.name.as_str()),
            )
            .map(str::to_owned)
            .collect();

        let folder = project_root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let name = descriptor.name.clone().unwrap_or(folder);
        let taken: BTreeSet<&str> = index
            .crates
            .iter()
            .map(String::as_str)
            .chain(scripts.iter().map(|s| s.name.as_str()))
            .chain(
                local
                    .iter()
                    .flat_map(|plugin| plugin.crates.iter().map(|c| c.name.as_str())),
            )
            .chain(editor_crates.keys().map(String::as_str))
            .chain([CODE_PACKAGE])
            .collect();
        let package = package_ident(&name, &taken);
        let lib = format!("{package}_pie");

        let version = descriptor
            .version
            .clone()
            .unwrap_or_else(|| "0.1.0".to_owned());
        if !is_cargo_version(&version) {
            return Err(SyncError::Descriptor(format!(
                "`project.version` \"{version}\" is not a version like 1.2.3"
            )));
        }

        let code = game_code(project_root, descriptor, &mut problems);
        let own_module = crate::render::game::PLUGINS_MODULE;
        if code.as_ref().is_some_and(|code| code.declares(own_module)) {
            problems.push(format!(
                "src/{own_module} takes the name of the module that gathers the plugins' \
                 components, so there is none: rename it to get `crate::{own_module}`"
            ));
        }
        let classes = rust_classes(project_root, &mut problems);

        Ok(Self {
            own_toolchain: crate::toolchain::project_has_own(project_root),
            bin: package.clone(),
            package,
            lib,
            version,
            plugin_roots,
            component_crates,
            local_plugins: local_dependencies,
            editor_crates,
            packages_used,
            client_only,
            client_features,
            scripts,
            code,
            classes,
            problems,
            missing_plugins,
        })
    }
}

/// What a game must not be built without: a plugin the project turns on that
/// is not installed or cannot have what it needs, and any plugin whose
/// requirement is absent or of another version. Each names the whole chain.
///
/// These are no reason to stop:
///
/// - A plugin that is on by default and off because the project turns off what
///   it needs: the project chose that.
/// - An editor tool, which no game has.
/// - What a project or package plugin that is left out (`left_out`, and
///   `unread` when one could not be read at all) would have been: the game
///   builds without those, and they have a problem of their own.
fn missing_plugins(
    resolution: &pulsar_plugins::Resolution,
    installed: &[PluginDescriptor],
    listed: &ProjectPlugins,
    left_out: &BTreeMap<String, PluginDescriptor>,
    unread: bool,
) -> Vec<String> {
    use pulsar_plugins::Problem;
    let stops = |problem: &&Problem| match problem {
        Problem::NotInstalled { plugin } => !unread && !left_out.contains_key(plugin),
        Problem::Conflict { .. } => false,
        Problem::Unprovided { consumer, .. }
        | Problem::ProviderDisabled { consumer, .. }
        | Problem::Incompatible { consumer, .. } => {
            let in_games = installed
                .iter()
                .any(|plugin| &plugin.id == consumer && plugin.runtime());
            in_games
                && match resolution.cause(problem) {
                    Problem::ProviderDisabled { .. } => listed.says(consumer) == Some(true),
                    Problem::Unprovided { contract, .. } => {
                        !unread
                            && !left_out
                                .values()
                                .any(|plugin| plugin.provided(contract).is_some())
                    }
                    _ => true,
                }
        }
    };
    resolution
        .problems
        .iter()
        .filter(stops)
        .map(|problem| resolution.explain(problem))
        .collect()
}

/// The project's own plugins that can go into its game, those left out by id,
/// and whether there was one that could not be read. A plugin that cannot is a
/// problem, never an error: the game still builds without it.
fn usable_local_plugins(
    project_root: &Path,
    index: &SdkIndex,
    engine: &[PluginDescriptor],
    scripts: &[ScriptCrate],
    listed: &ProjectPlugins,
    trust: &TrustStore,
    problems: &mut Vec<String>,
) -> (Vec<LocalPlugin>, BTreeMap<String, PluginDescriptor>, bool) {
    let found = local_plugins::discover(project_root);
    problems.extend(
        found
            .broken
            .iter()
            .map(|broken| format!("{}: {}", broken.dir, broken.message)),
    );
    let mut usable = Vec::new();
    let mut left_out = BTreeMap::new();
    let unread = !found.broken.is_empty();
    if found.plugins.is_empty() {
        return (usable, left_out, unread);
    }
    if !trust.allows(project_root) {
        problems.push(format!(
            "this project's own plugins ({}) are left out: they are native code and have not \
             been allowed on this machine. Allow them in the Extensions window, or package with \
             --allow-project-plugins",
            found
                .plugins
                .iter()
                .map(|plugin| plugin.descriptor.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
        left_out.extend(
            found
                .plugins
                .into_iter()
                .map(|plugin| (plugin.descriptor.id.clone(), plugin.descriptor)),
        );
        return (usable, left_out, unread);
    }
    let external = trust.external();
    for plugin in found.plugins {
        // One turned off is not built: what it lacks is no problem.
        let off = listed.says(&plugin.descriptor.id) == Some(false);
        let why = conflict_with_engine(&plugin, index, engine, scripts).or_else(|| {
            (!off)
                .then(|| external.lacking(&plugin.descriptor, HOST))
                .flatten()
        });
        match why {
            Some(why) => {
                problems.push(format!("{}: {why}", plugin.dir));
                left_out.insert(plugin.descriptor.id.clone(), plugin.descriptor);
            }
            None => usable.push(plugin),
        }
    }
    (usable, left_out, unread)
}

/// Add to `local` the plugins of the project's downloaded packages that are on
/// and allowed, and return which packages those are and whether one could not be
/// read. One that cannot go in is a problem and is listed in `left_out`.
#[expect(clippy::too_many_arguments)]
fn add_package_plugins(
    project_root: &Path,
    index: &SdkIndex,
    engine: &[PluginDescriptor],
    scripts: &[ScriptCrate],
    listed: &ProjectPlugins,
    trust: &TrustStore,
    without: &BTreeSet<String>,
    reviewing: Option<&str>,
    local: &mut Vec<LocalPlugin>,
    left_out: &mut BTreeMap<String, PluginDescriptor>,
    problems: &mut Vec<String>,
) -> (BTreeMap<String, PackageUse>, bool) {
    let (found, broken) = package_plugins::discover(project_root, trust);
    problems.extend(
        broken
            .iter()
            .map(|broken| format!("{}: {}", broken.dir, broken.message)),
    );
    let unread = !broken.is_empty();
    let external = trust.external();
    let mut used = BTreeMap::new();
    for package in found {
        let plugin = package.plugin;
        let id = plugin.descriptor.id.clone();
        let reviewed = reviewing == Some(package.package.as_str());
        if !reviewed && !package_plugins::is_on(listed, &plugin) {
            left_out.insert(id, plugin.descriptor);
            continue;
        }
        let clashes = local.iter().any(|other| {
            other.descriptor.id == id
                || other
                    .crates
                    .iter()
                    .any(|c| plugin.crates.iter().any(|p| p.name == c.name))
        });
        let why = if without.contains(&package.package) {
            // The caller says why.
            left_out.insert(id, plugin.descriptor);
            continue;
        } else if !reviewed && !trust.allows_package(&package.sha256) {
            Some(format!(
                "`{}` is native code that has not been allowed on this machine (`pulsar allow {}`)",
                package.package, package.package
            ))
        } else if !reviewed && !trust.runs_on_this_engine(&package.sha256, package.engine.as_ref())
        {
            Some(package_plugins::other_engine(
                &package.package,
                package.engine.as_ref(),
            ))
        } else if clashes {
            Some("the project already has a plugin with its id or a crate name".to_owned())
        } else {
            // What a review resolves needs none of its vendor's files.
            conflict_with_engine(&plugin, index, engine, scripts).or_else(|| {
                (!reviewed)
                    .then(|| external.lacking(&plugin.descriptor, HOST))
                    .flatten()
            })
        };
        match why {
            Some(why) => {
                problems.push(format!("{}: {why}", plugin.dir));
                left_out.insert(id, plugin.descriptor);
            }
            None => {
                let used_as = PackageUse {
                    sha256: package.sha256,
                    folder: package.folder,
                    locked_crates: package.locked_crates,
                };
                used.insert(package.package, used_as);
                local.push(plugin);
            }
        }
    }
    (used, unread)
}

/// Why `plugin` cannot be part of a game built from this engine.
fn conflict_with_engine(
    plugin: &LocalPlugin,
    index: &SdkIndex,
    engine: &[PluginDescriptor],
    scripts: &[ScriptCrate],
) -> Option<String> {
    let id = &plugin.descriptor.id;
    if engine.iter().any(|installed| &installed.id == id) {
        return Some(format!(
            "the engine already has a plugin with the id `{id}`"
        ));
    }
    for krate in &plugin.crates {
        let name = krate.name.as_str();
        if index.crates.contains(name)
            || index.workspace.dependencies.contains_key(name)
            || name == CODE_PACKAGE
        {
            return Some(format!(
                "its crate name `{name}` is an engine crate's; rename the package"
            ));
        }
        if scripts.iter().any(|script| script.name == name) {
            return Some(format!("its crate name `{name}` is also a scripts crate's"));
        }
        let missing = krate.engine_dependencies.iter().find(|dependency| {
            let of_the_engine = index.workspace.dependencies.contains_key(&dependency.name);
            !crate::render::provides(index, &dependency.name)
                && (dependency.in_game || !of_the_engine)
        });
        if let Some(missing) = missing {
            return Some(format!(
                "`{name}` depends on `{}` from the engine, which the engine SDK does not \
                 provide to games",
                missing.name
            ));
        }
    }
    None
}

/// Every directory under `scripts/` with a `Cargo.toml`. A manifest that
/// does not parse, or whose package name another crate has, is an error: the
/// game cannot build with it.
fn scripts_crates(
    project_root: &Path,
    index: &SdkIndex,
    problems: &mut Vec<String>,
) -> Result<Vec<ScriptCrate>, SyncError> {
    let dir = paths::join(project_root, paths::SCRIPTS_DIR);
    let Ok(entries) = virtual_fs::list_dir(&dir) else {
        return Ok(Vec::new());
    };
    let mut crates: Vec<ScriptCrate> = Vec::new();
    for entry in entries.into_iter().filter(|e| e.is_dir) {
        let manifest_path = dir.join(&entry.name).join("Cargo.toml");
        if !virtual_fs::is_file(&manifest_path) {
            continue;
        }
        let fail = |message: String| SyncError::ScriptCrate {
            dir: entry.name.clone(),
            message,
        };
        let text = virtual_fs::read_to_string(&manifest_path).map_err(|e| fail(e.to_string()))?;
        let manifest: toml::Table = toml::from_str(&text).map_err(|e| fail(e.to_string()))?;
        let name = manifest
            .get("package")
            .and_then(|p| p.get("name"))
            .and_then(toml::Value::as_str)
            .ok_or_else(|| fail("its Cargo.toml has no `package.name`".into()))?
            .to_owned();
        if index.crates.contains(&name) {
            return Err(fail(format!(
                "its package name `{name}` is an engine crate's; rename the package"
            )));
        }
        if let Some(other) = crates.iter().find(|c| c.name == name) {
            return Err(fail(format!(
                "its package name `{name}` is also scripts/{}'s",
                other.dir
            )));
        }
        for path in absolute_dependency_paths(&manifest) {
            problems.push(format!(
                "scripts/{}: dependency path `{path}` is absolute, so the project builds only on \
                 this machine; depend on engine crates with `{{ workspace = true }}`",
                entry.name
            ));
        }
        crates.push(ScriptCrate {
            name,
            dir: entry.name,
        });
    }
    crates.sort_by(|a, b| a.dir.cmp(&b.dir));
    Ok(crates)
}

/// The `path` of every dependency in `manifest` that is absolute.
fn absolute_dependency_paths(manifest: &toml::Table) -> Vec<String> {
    let mut tables: Vec<&toml::Table> = ["dependencies", "build-dependencies", "dev-dependencies"]
        .iter()
        .filter_map(|k| manifest.get(*k).and_then(toml::Value::as_table))
        .collect();
    if let Some(targets) = manifest.get("target").and_then(toml::Value::as_table) {
        for target in targets.values().filter_map(toml::Value::as_table) {
            tables.extend(
                ["dependencies", "build-dependencies", "dev-dependencies"]
                    .iter()
                    .filter_map(|k| target.get(*k).and_then(toml::Value::as_table)),
            );
        }
    }
    tables
        .into_iter()
        .flat_map(|t| t.values())
        .filter_map(|spec| spec.get("path").and_then(toml::Value::as_str))
        .filter(|path| is_absolute_anywhere(path))
        .map(str::to_owned)
        .collect()
}

/// Absolute on any platform (a project made on Windows is read on Linux).
fn is_absolute_anywhere(path: &str) -> bool {
    let bytes = path.as_bytes();
    path.starts_with('/')
        || path.starts_with('\\')
        || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
}

/// The crate with each plugin's components, if the engine's workspace
/// provides it: the package in its root crate's `component/` folder, or the
/// root itself when it has no such folder and provides classes (physics,
/// input).
fn component_crates(
    index: &SdkIndex,
    installed: &[PluginDescriptor],
    plugin_roots: &[String],
) -> Vec<String> {
    let has_classes = |root: &str| {
        installed.iter().any(|plugin| {
            let mut provided = plugin.provides.iter();
            plugin.root == root && provided.any(|it| it.kind == ContractKind::Class)
        })
    };
    plugin_roots
        .iter()
        .filter_map(|root| {
            let package = index.package_by_name(root)?;
            let dir = format!("{}/component", package.dir);
            let own = index.packages.iter().find(|package| package.dir == dir);
            own.or_else(|| has_classes(root).then_some(package))
        })
        .map(|package| package.name.clone())
        .filter(|name| index.workspace.dependencies.contains_key(name))
        .collect()
}

/// Whether the project has code of its own to compile: sources in `src/`,
/// scripts crates, allowed plugins of its own, or classes compiled to Rust. Without any, it plays on the
/// engine as it is.
pub fn has_code(project_root: &Path) -> bool {
    let descriptor = ProjectDescriptor::default();
    let mut problems = Vec::new();
    let scripts = paths::join(project_root, paths::SCRIPTS_DIR);
    game_code(project_root, &descriptor, &mut problems).is_some()
        || virtual_fs::list_dir(&scripts)
            .into_iter()
            .flatten()
            .any(|entry| virtual_fs::is_file(&scripts.join(entry.name).join("Cargo.toml")))
        || !rust_classes(project_root, &mut problems).is_empty()
        || (!local_plugins::discover(project_root).plugins.is_empty()
            && TrustStore::user().allows(project_root))
        || {
            let trust = TrustStore::user();
            package_plugins::discover(project_root, &trust)
                .0
                .iter()
                .any(|package| trust.allows_package(&package.sha256))
        }
}

/// The crate for `src/`: the files of the enabled [`NativeLanguage`], laid out
/// by it. Names no language.
fn game_code(
    project_root: &Path,
    descriptor: &ProjectDescriptor,
    problems: &mut Vec<String>,
) -> Option<GameCode> {
    let languages = LanguageRegistry::current();
    // One crate has one root, so one language writes it: the first with files.
    let mut natives: Vec<_> = pulsar_plugins::registered::<NativeLanguage>().collect();
    natives.sort_by_key(|native| native.language);
    for native in natives {
        let Some(language) = languages.by_id(native.language) else {
            continue;
        };
        let source_dir = paths::join(project_root, paths::SOURCE_DIR);
        let mut files = Vec::new();
        source_files(&source_dir, "", language, &mut files);
        if files.is_empty() {
            continue;
        }
        files.sort();
        let root = (native.crate_root)(&NativeSources {
            dir: paths::relative(&format!("{}/src", paths::CODE_DIR), paths::SOURCE_DIR),
            files,
        });
        problems.extend(root.problems);
        return Some(GameCode {
            root: root.code,
            dependencies: code_dependencies(descriptor, problems),
        });
    }
    None
}

/// The files under `dir` that are `language`'s, relative to `src/`. Class folders
/// hold what editors write, not project code.
fn source_files(dir: &Path, at: &str, language: &Language, files: &mut Vec<String>) {
    for entry in virtual_fs::list_dir(dir).into_iter().flatten() {
        let path = dir.join(&entry.name);
        let relative = format!("{at}{}", entry.name);
        if !entry.is_dir {
            if language.handles(&path) && !crate::generated::is_generated_source(&path) {
                files.push(relative);
            }
        } else if !entry.name.starts_with('.') && !pulsar_class::registry::is_class_dir(&path) {
            source_files(&path, &format!("{relative}/"), language, files);
        }
    }
}

/// `[rust.dependencies]` as the code crate's manifest spells them: relative
/// paths rebased from the project's root to the crate's.
fn code_dependencies(descriptor: &ProjectDescriptor, problems: &mut Vec<String>) -> toml::Table {
    let mut dependencies = descriptor.dependencies.clone();
    for (name, spec) in dependencies.iter_mut() {
        let Some(path) = spec.as_table_mut().and_then(|spec| spec.get_mut("path")) else {
            continue;
        };
        let Some(written) = path.as_str() else {
            continue;
        };
        if is_absolute_anywhere(written) {
            problems.push(format!(
                "Pulsar.toml: the path of dependency `{name}` is absolute, so the project builds \
                 only on this machine"
            ));
        } else {
            let to_project = paths::relative(paths::CODE_DIR, "");
            *path = format!("{to_project}/{}", written.replace('\\', "/")).into();
        }
    }
    dependencies
}

/// The classes whose saved compile target is Rust, generated. A class that
/// cannot be generated is a problem, not an error: it still runs as a
/// script. The target is the class's language's to read
/// (`ScriptLanguage::compile_target`): this names no language.
fn rust_classes(project_root: &Path, problems: &mut Vec<String>) -> Vec<RustClass> {
    let mut classes: Vec<RustClass> = Vec::new();
    for dir in pulsar_class::registry::find_class_dirs(project_root) {
        let Some(compiler) = pulsar_class::language_of(&dir)
            .ok()
            .flatten()
            .and_then(|language| language.compiler)
            .map(|create| create())
        else {
            continue;
        };
        let target = match compiler.compile_target(&dir) {
            Ok(target) => target,
            Err(error) => {
                problems.push(error);
                continue;
            }
        };
        if target.as_deref() != Some(COMPILE_TARGET_RUST) {
            continue;
        }
        let name = pulsar_class::registry::class_name_of_dir(&dir);
        match generate_class(&dir, &name) {
            Ok(source) => {
                let module = pulsar_script_codegen::actor::snake_case(&name);
                if classes.iter().any(|c| c.module == module) {
                    problems.push(format!(
                        "class `{name}`: another class compiled to Rust has the module name `{module}`; \
                         it runs as a script"
                    ));
                } else {
                    classes.push(RustClass { module, source });
                }
            }
            Err(error) => problems.push(format!(
                "class `{name}` is set to compile to Rust but {error}; it runs as a script"
            )),
        }
    }
    classes.sort_by(|a, b| a.module.cmp(&b.module));
    classes
}

fn generate_class(dir: &Path, name: &str) -> Result<String, String> {
    let (entry, store) =
        pulsar_class::ModuleStore::for_class_dir(dir).ok_or("it is in no project")?;
    let json = virtual_fs::read_to_string(&store.module_path(&entry.id)).map_err(|_| {
        format!(
            "it has not been compiled (no module in {})",
            pulsar_class::modules::STORE_DIR
        )
    })?;
    let module = pulsar_script_vm::Module::from_json(&json)
        .map_err(|e| format!("its compiled module does not read: {e}"))?;
    let prefab = pulsar_class::prefab::PrefabAsset::load_from_dir(dir)
        .map_err(|e| format!("its prefab does not read: {e}"))?;
    let components: Vec<_> = prefab
        .components
        .iter()
        .map(|c| pulsar_script_codegen::actor::ComponentSpec {
            class_name: c.class_name.clone(),
            property_defaults_json: c.data.to_string(),
            enabled: c.enabled,
        })
        .collect();
    pulsar_script_codegen::actor::generate_actor(name, &module, &components)
        .map_err(|e| format!("it cannot be exported: {e}"))
}

/// A Rust identifier for the game's package from `name`: lowercase ASCII,
/// words joined by `_`, never starting with a digit, never a keyword or a
/// name in `taken` (the engine's crates, the scripts crates).
pub fn package_ident(name: &str, taken: &BTreeSet<&str>) -> String {
    let mut ident = String::with_capacity(name.len());
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            ident.push(c.to_ascii_lowercase());
        } else if !ident.ends_with('_') {
            ident.push('_');
        }
    }
    let mut ident = ident.trim_matches('_').to_owned();
    if ident.is_empty() {
        ident = "game".to_owned();
    }
    if ident.starts_with(|c: char| c.is_ascii_digit()) {
        ident.insert_str(0, "game_");
    }
    while RESERVED.contains(&ident.as_str()) || taken.contains(ident.as_str()) {
        ident.push_str("_game");
    }
    ident
}

/// Keywords, and crate names a package must not take.
const RESERVED: &[&str] = &[
    "abstract",
    "alloc",
    "as",
    "async",
    "await",
    "become",
    "box",
    "break",
    "const",
    "continue",
    "core",
    "crate",
    "do",
    "dyn",
    "else",
    "enum",
    "extern",
    "false",
    "final",
    "fn",
    "for",
    "gen",
    "if",
    "impl",
    "in",
    "let",
    "loop",
    "macro",
    "match",
    "mod",
    "move",
    "mut",
    "override",
    "priv",
    "proc_macro",
    "pub",
    "ref",
    "return",
    "self",
    "static",
    "std",
    "struct",
    "super",
    "test",
    "trait",
    "true",
    "try",
    "type",
    "typeof",
    "unsafe",
    "unsized",
    "use",
    "virtual",
    "where",
    "while",
    "yield",
];

/// `MAJOR.MINOR.PATCH`, optionally `-pre` and `+build`.
fn is_cargo_version(version: &str) -> bool {
    let core = version.split(['-', '+']).next().unwrap_or("");
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_names_are_identifiers_that_take_no_other_crate_name() {
        let taken: BTreeSet<&str> = ["helio", "pulsar_game"].into_iter().collect();
        assert_eq!(
            package_ident("Star Fall: Redux!", &taken),
            "star_fall_redux"
        );
        assert_eq!(
            package_ident("voxel-reference-project", &taken),
            "voxel_reference_project"
        );
        assert_eq!(package_ident("2049", &taken), "game_2049");
        assert_eq!(package_ident("Helio", &taken), "helio_game");
        assert_eq!(package_ident("pulsar game", &taken), "pulsar_game_game");
        assert_eq!(package_ident("test", &taken), "test_game");
        assert_eq!(package_ident("???", &taken), "game");
    }

    #[test]
    fn versions_are_checked() {
        for ok in ["0.1.0", "1.20.3-beta.1", "1.0.0+build5"] {
            assert!(is_cargo_version(ok), "{ok}");
        }
        for bad in ["1.0", "v1.0.0", "1.x.0", ""] {
            assert!(!is_cargo_version(bad), "{bad}");
        }
    }

    #[test]
    fn absolute_paths_are_found_on_any_platform() {
        let manifest: toml::Table = toml::from_str(
            "[dependencies]\na = { path = \"C:/Users/x/Pulsar-Native/crates/core/pulsar_game\" }\n\
             b = { path = \"../b\" }\nc = { workspace = true }\n\
             [target.'cfg(unix)'.dependencies]\nd = { path = \"/home/x/d\" }\n",
        )
        .unwrap();
        let found = absolute_dependency_paths(&manifest);
        assert_eq!(found.len(), 2, "{found:?}");
    }
}
