//! The plugins of the project's packages from GitHub (`package_manager`), and
//! what the user allowed of them on this machine.
//!
//! They are native code somebody else wrote, so the project folder's one yes
//! ([`TrustStore::allows`]) is not enough: a permission is for exactly the
//! files of a package (their `sha256`) and the crates from outside the engine
//! that they bring in. A game is generated with them only while both still
//! hold, so changed files or a changed set of crates ask again. The crates are
//! also recorded in the committed `Pulsar.lock`, so that every machine takes the
//! versions that were allowed; that record allows nothing by itself.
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

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, MutexGuard, PoisonError};

use engine_fs::providers::{FsProvider, LocalFsProvider};
use engine_fs::virtual_fs;
use package_interface::{ExternalListing, Version};
use pulsar_plugins::{PluginDescriptor, ProjectPlugins};
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use crate::apply::GenerationRecord;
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
pub(crate) const DEPENDENCY_TABLES: &[&str] = &[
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
    /// Where its files are from.
    pub origin: Origin,
    /// Of the package's files.
    pub sha256: String,
    /// The package's folder, project-relative.
    pub folder: String,
    /// The oldest engine the package says it works with.
    pub engine: Option<Version>,
    /// The package's folders that hold no code.
    pub data: Vec<String>,
    /// The crates `Pulsar.lock` records for it, as [`Review::crates`].
    pub locked_crates: BTreeSet<String>,
    /// Its `dir` is project-relative.
    pub plugin: LocalPlugin,
}

impl PackagePlugin {
    /// Whether this machine allows its files and every crate they bring in, as
    /// `Pulsar.lock` records those and as the last sync, which left out
    /// `left_out`, found them.
    fn is_allowed(&self, left_out: &BTreeMap<String, LeftOut>, trust: &TrustStore) -> bool {
        let found = left_out
            .get(&self.package)
            .filter(|left| left.sha256 == self.sha256)
            .and_then(|left| left.crates.as_ref());
        trust.allows_package(&self.sha256)
            && trust.allows_crates(&self.sha256, &self.locked_crates)
            && found.is_none_or(|crates| trust.allows_crates(&self.sha256, crates))
    }
}

/// The engine minor version of `version`, as `0.3`.
fn minor(version: &Version) -> String {
    format!("{}.{}", version.major, version.minor)
}

/// Why a package that names `declared` is not built by this engine until the
/// person tries anyway.
pub(crate) fn other_engine(package: &str, declared: Option<&Version>) -> String {
    let here = package_interface::engine_version();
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

/// The commit a package's files are from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    /// `owner/repository` on GitHub.
    pub github: String,
    /// Its whole hash, so nobody can put other files behind it.
    pub commit: String,
}

impl Origin {
    /// The page on GitHub that shows the files.
    pub fn page(&self) -> String {
        format!("https://github.com/{}/tree/{}", self.github, self.commit)
    }
}

/// What a person last allowed of a package, for its next review to say what
/// is new since.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Before {
    pub version: String,
    pub origin: Origin,
    /// As [`Review::all_crates`].
    pub crates: BTreeSet<String>,
}

/// What allowing a package would allow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Review {
    pub package: String,
    pub version: String,
    pub origin: Origin,
    pub sha256: String,
    /// What was allowed of it on this machine most recently, in any project.
    pub before: Option<Before>,
    /// Id and name of each plugin.
    pub plugins: Vec<(String, String)>,
    /// The crates from outside the engine that building them compiles, as
    /// `name version source checksum`.
    pub crates: BTreeSet<String>,
    /// Those that only building them for the editor compiles, as a build this
    /// process refused found them ([`check_editor_build`]). `Pulsar.lock` does
    /// not record these, since the game does not take them.
    pub editor_crates: BTreeSet<String>,
    /// The files of others that the plugins ask to download, each under a
    /// license of its own that allowing the package does not accept.
    pub external: Vec<ExternalListing>,
    /// The oldest engine the package says it works with.
    pub engine: Option<Version>,
    /// This engine is not one it is built by, so allowing it is trying anyway.
    pub other_engine: bool,
}

impl Review {
    /// Every crate that allowing it allows.
    pub fn all_crates(&self) -> BTreeSet<String> {
        self.crates.union(&self.editor_crates).cloned().collect()
    }

    /// The crates that were not allowed before: another version, source or
    /// checksum of one that was is new too. Empty when nothing was, since then
    /// there is nothing to compare with.
    pub fn new_crates(&self) -> BTreeSet<String> {
        self.before
            .as_ref()
            .map(|before| {
                self.all_crates()
                    .difference(&before.crates)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The repository its files came from when it was last allowed, when that
    /// is another one now: somebody else may have written these.
    pub fn moved_from(&self) -> Option<&str> {
        let before = &self.before.as_ref()?.origin.github;
        // GitHub's names ignore case.
        (!before.eq_ignore_ascii_case(&self.origin.github)).then_some(before.as_str())
    }

    /// The page on GitHub that compares the commit last allowed with this one,
    /// when both are in one repository.
    pub fn comparison(&self) -> Option<String> {
        let before = &self.before.as_ref()?.origin;
        (self.moved_from().is_none() && before.commit != self.origin.commit).then(|| {
            format!(
                "https://github.com/{}/compare/{}...{}",
                self.origin.github, before.commit, self.origin.commit
            )
        })
    }

    /// The crates that come from neither GitHub nor crates.io, as `name
    /// version`, and the host each comes from.
    pub fn from_other_hosts<'a>(&'a self) -> Vec<(String, &'a str)> {
        let other = |line: &'a String| {
            let mut words = line.split(' ');
            let (name, version, source) = (words.next()?, words.next()?, words.next()?);
            Some((
                format!("{name} {version}"),
                package_interface::other_host(source)?,
            ))
        };
        self.crates
            .iter()
            .chain(&self.editor_crates)
            .filter_map(other)
            .collect()
    }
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
    /// The engine minor versions the person allowed these files on.
    #[serde(default)]
    engines: BTreeSet<String>,
    /// Whose files they are. A permission from before this was kept has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    of: Option<PermissionOf>,
}

/// The package a permission was given for. It allows nothing: only the files
/// and crates of a [`Permission`] do.
#[derive(Serialize, Deserialize)]
struct PermissionOf {
    package: String,
    version: String,
    #[serde(flatten)]
    origin: Origin,
}

/// Package files allowed until this process ends, each with the crates it may
/// bring in.
static THIS_RUN: Mutex<BTreeMap<String, BTreeSet<String>>> = Mutex::new(BTreeMap::new());

fn this_run() -> MutexGuard<'static, BTreeMap<String, BTreeSet<String>>> {
    THIS_RUN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What building package files for this editor would compile, by their
/// `sha256`, as the builds that were refused for it found out. Kept until
/// this process ends: it depends on the checkout the editor is built from.
static EDITOR_CRATES: Mutex<BTreeMap<String, BTreeSet<String>>> = Mutex::new(BTreeMap::new());

fn editor_crates() -> MutexGuard<'static, BTreeMap<String, BTreeSet<String>>> {
    EDITOR_CRATES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether building the package files `sha256` for the editor may compile
/// `crates`, when the permission covers `permitted`. A refusal is remembered:
/// the package is not planned to be built again until its crates are allowed,
/// and [`review`] lists them.
pub fn check_editor_build(
    sha256: &str,
    permitted: &BTreeSet<String>,
    crates: BTreeSet<String>,
) -> Result<(), String> {
    let Some(why) = editor_refusal(permitted, &crates) else {
        return Ok(());
    };
    // Its plugins are resolved one by one, and the permission is for them all.
    editor_crates()
        .entry(sha256.to_owned())
        .or_default()
        .extend(crates);
    Err(why)
}

/// Why an earlier build of `sha256` for the editor was refused, while
/// `permitted` still does not cover what it would compile.
pub(crate) fn refused_for_editor(sha256: &str, permitted: &BTreeSet<String>) -> Option<String> {
    editor_refusal(permitted, editor_crates().get(sha256)?)
}

fn editor_refusal(permitted: &BTreeSet<String>, crates: &BTreeSet<String>) -> Option<String> {
    // `name version`; the review lists where each comes from too.
    let short = |line: &String| line.split(' ').take(2).collect::<Vec<_>>().join(" ");
    let more: Vec<String> = crates.difference(permitted).map(short).collect();
    (!more.is_empty()).then(|| {
        format!(
            "it would compile crates that were not allowed ({}). Review its native code in the \
             Extensions window to allow them",
            more.join(", ")
        )
    })
}

impl TrustStore {
    /// The download cache of the packages, beside the trust file as the app
    /// data holds both (`package_manager::user_cache_dir`).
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
        this_run().contains_key(sha256)
            || self
                .permissions()
                .allowed
                .iter()
                .any(|p| p.sha256 == sha256)
    }

    /// Whether these files are allowed to bring in every one of `crates`.
    pub fn allows_crates(&self, sha256: &str, crates: &BTreeSet<String>) -> bool {
        this_run()
            .get(sha256)
            .is_some_and(|allowed| crates.is_subset(allowed))
            || self
                .permissions()
                .allowed
                .iter()
                .any(|p| p.sha256 == sha256 && crates.is_subset(&p.crates))
    }

    /// The crates these files are allowed to bring in, when they were allowed
    /// and remembered.
    pub(crate) fn permitted(&self, sha256: &str) -> Option<BTreeSet<String>> {
        self.permissions()
            .allowed
            .into_iter()
            .find(|p| p.sha256 == sha256)
            .map(|p| p.crates)
    }

    /// What was allowed of package `id` most recently, in any project.
    fn last_allowed(&self, id: &str) -> Option<Before> {
        self.permissions().allowed.into_iter().rev().find_map(|p| {
            let of = p.of.filter(|of| of.package == id)?;
            Some(Before {
                version: of.version,
                origin: of.origin,
                crates: p.crates,
            })
        })
    }

    /// Whether this engine builds these files of a package that names
    /// `declared`: the same minor version, or one they were allowed on. A
    /// package that names none is held to the engines it was allowed on.
    pub fn runs_on_this_engine(&self, sha256: &str, declared: Option<&Version>) -> bool {
        let here = minor(&package_interface::engine_version());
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
    /// (with [`Review::other_engine`], that they try anyway), and record the
    /// crates in the project's `Pulsar.lock`. Only call for a person's own
    /// answer to the list: nothing in a project, and no tool an agent runs
    /// unasked, may grant it.
    pub fn allow_package(&self, project_root: &Path, review: &Review) -> Result<(), String> {
        // First, since the record alone allows nothing.
        package_interface::record_crates(
            project_root,
            &review.package,
            &review.sha256,
            &review.crates,
        )?;
        self.remember(review)
    }

    fn remember(&self, review: &Review) -> Result<(), String> {
        let mut list = self.permissions();
        let mut engines: BTreeSet<String> = list
            .allowed
            .iter()
            .filter(|p| p.sha256 == review.sha256)
            .flat_map(|p| p.engines.iter().cloned())
            .collect();
        engines.insert(minor(&package_interface::engine_version()));
        list.allowed.retain(|p| p.sha256 != review.sha256);
        list.allowed.push(Permission {
            sha256: review.sha256.clone(),
            crates: review.all_crates(),
            engines,
            of: Some(PermissionOf {
                package: review.package.clone(),
                version: review.version.clone(),
                origin: review.origin.clone(),
            }),
        });
        let excess = list.allowed.len().saturating_sub(PERMISSIONS_LIMIT);
        list.allowed.drain(..excess);
        self.store(&list)
    }

    /// Take back what allows the files of package `id` that are in the project
    /// now, on every engine and in every project of this machine that has the
    /// same files. The next sync leaves them out of the game; a library an
    /// editor has loaded stays until that editor ends. The crates `Pulsar.lock`
    /// names stay, since they allow nothing. An error when nothing allows them.
    pub fn take_back_package(&self, project_root: &Path, id: &str) -> Result<(), String> {
        let (found, broken) = discover(project_root, self);
        let files: BTreeSet<String> = found
            .into_iter()
            .filter(|p| p.package == id)
            .map(|p| p.sha256)
            .collect();
        if files.is_empty() {
            let mut why = vec![format!(
                "the project has no downloaded package `{id}` with plugins"
            )];
            why.extend(
                broken
                    .into_iter()
                    .map(|b| format!("{}: {}", b.dir, b.message)),
            );
            return Err(why.join("\n"));
        }
        if !files.iter().any(|sha256| self.allows_package(sha256)) {
            return Err(format!("`{id}` is not allowed on this machine"));
        }
        this_run().retain(|sha256, _| !files.contains(sha256));
        let mut list = self.permissions();
        list.allowed.retain(|p| !files.contains(&p.sha256));
        self.store(&list)
    }

    fn store(&self, list: &Permissions) -> Result<(), String> {
        let file = self.permissions_file();
        let bytes = serde_json::to_vec_pretty(list).map_err(|error| error.to_string())?;
        LocalFsProvider::new()
            .write_file_atomically(&file, &bytes)
            .map_err(|error| format!("{}: {error:#}", file.display()))?;
        pulsar_project_trust::announce_changes();
        Ok(())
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
    let packages = match package_interface::code_packages(&trust.package_cache(), project_root) {
        Ok(packages) => packages,
        Err(error) => {
            broken.push(BrokenPlugin {
                dir: package_interface::STORE_DIR.to_owned(),
                message: error,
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
                    origin: Origin {
                        github: package.github.clone(),
                        commit: package.commit.clone(),
                    },
                    sha256: package.sha256.clone(),
                    folder: package.relative.clone(),
                    engine: package.engine.clone(),
                    data: package.data.clone(),
                    locked_crates: package.locked_crates.clone(),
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
    let on = listed.says(&plugin.descriptor.id);
    on.unwrap_or(plugin.descriptor.enabled_by_default)
}

/// The packages with a plugin that is on and that this machine has to allow
/// first, since a game built now would leave it out: their files are not
/// allowed, or not on this engine, or they bring in a crate that is not. Which
/// crates those are is what `Pulsar.lock` records and what the last sync found.
pub fn awaiting(project_root: &Path, trust: &TrustStore) -> Vec<String> {
    let left_out = last_left_out(project_root);
    let waiting: BTreeSet<String> = plugins_on(project_root, trust)
        .into_iter()
        .filter(|p| {
            !(p.is_allowed(&left_out, trust)
                && trust.runs_on_this_engine(&p.sha256, p.engine.as_ref()))
        })
        .map(|p| p.package)
        .collect();
    waiting.into_iter().collect()
}

/// The plugins of downloaded packages that this machine allows, with every
/// crate they bring in.
pub(crate) fn allowed(project_root: &Path, trust: &TrustStore) -> Vec<PackagePlugin> {
    let left_out = last_left_out(project_root);
    let mut found = discover(project_root, trust).0;
    found.retain(|p| p.is_allowed(&left_out, trust));
    found
}

/// The plugins that need files of a vendor's, each with its package, among
/// those this machine allows: nobody is asked to accept a license for code that
/// is not.
pub fn needing_files(project_root: &Path, trust: &TrustStore) -> Vec<(String, PluginDescriptor)> {
    allowed(project_root, trust)
        .into_iter()
        .filter(|p| !p.plugin.descriptor.external.is_empty())
        .map(|p| (p.package, p.plugin.descriptor))
        .collect()
}

/// The packages with a plugin that is on and that the last sync left out of
/// the game since it could not find out what they would build, with why.
pub fn unchecked(project_root: &Path, trust: &TrustStore) -> BTreeMap<String, String> {
    let mut left_out = last_left_out(project_root);
    plugins_on(project_root, trust)
        .into_iter()
        .filter_map(|p| {
            let left = left_out.remove(&p.package)?;
            (left.sha256 == p.sha256 && left.crates.is_none()).then_some((p.package, left.why))
        })
        .collect()
}

/// The plugins of downloaded packages that are on in the project.
fn plugins_on(project_root: &Path, trust: &TrustStore) -> Vec<PackagePlugin> {
    let listed = ProjectDescriptor::read(project_root)
        .map(|descriptor| descriptor.plugins)
        .unwrap_or_default();
    let mut found = discover(project_root, trust).0;
    found.retain(|p| is_on(&listed, &p.plugin));
    found
}

/// What the last sync of the project left out.
fn last_left_out(project_root: &Path) -> BTreeMap<String, LeftOut> {
    GenerationRecord::read(project_root)
        .ok()
        .flatten()
        .map(|record| record.left_out)
        .unwrap_or_default()
}

/// Allow, until this process ends, exactly what `Pulsar.lock` names: the
/// package files that are here now, and the crates it records for them
/// (`pulsar package --allow-packages`, for build machines). Nothing is
/// remembered.
pub fn allow_for_this_run(project_root: &Path, trust: &TrustStore) {
    let found = discover(project_root, trust).0;
    this_run().extend(found.into_iter().map(|p| (p.sha256, p.locked_crates)));
}

/// A package a sync left out of the game although its files are allowed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftOut {
    /// Of the package's files.
    pub sha256: String,
    /// The crates it would build, as [`Review::crates`]; `None` when that could
    /// not be found out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crates: Option<BTreeSet<String>>,
    pub why: String,
}

/// A package whose plugins a game is being generated with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageUse {
    /// Of the package's files.
    pub sha256: String,
    /// Its folder, project-relative.
    pub folder: String,
    /// The crates `Pulsar.lock` records for it, as [`Review::crates`].
    pub locked_crates: BTreeSet<String>,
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
    let (metadata, lock) = resolve_generated(
        project_root,
        trust,
        &files,
        &model.packages_used,
        &lock,
        &index.lock,
    )?;
    let crates = crates_of(&metadata, &lock, &index.lock, &package.folder)?
        .ok_or_else(|| format!("cargo resolved no crate of `{}`", package.folder))?;
    let editor_crates = editor_crates()
        .get(&sha256)
        .map(|found| found.difference(&crates).cloned().collect())
        .unwrap_or_default();
    Ok(Review {
        package: id.to_owned(),
        version: first.version.clone(),
        origin: first.origin.clone(),
        sha256,
        before: trust.last_allowed(id),
        plugins: plugins
            .iter()
            .map(|p| {
                let descriptor = &p.plugin.descriptor;
                (descriptor.id.clone(), descriptor.name.clone())
            })
            .collect(),
        crates,
        editor_crates,
        external: plugins
            .iter()
            .flat_map(|p| p.plugin.descriptor.external.iter().map(ExternalListing::of))
            .collect(),
        engine,
        other_engine,
    })
}

/// The packages of `used` that must not be generated into the game: those that
/// would compile a crate their permission does not cover. `metadata` and `lock`
/// are what [`resolve_generated`] made of that game.
pub(crate) fn not_as_allowed(
    trust: &TrustStore,
    used: &BTreeMap<String, PackageUse>,
    metadata: &Json,
    lock: &str,
    engine_lock: &str,
) -> BTreeMap<String, LeftOut> {
    let mut refused = BTreeMap::new();
    for (id, package) in used {
        let (crates, why) = match crates_of(metadata, lock, engine_lock, &package.folder) {
            Ok(Some(crates)) if trust.allows_crates(&package.sha256, &crates) => continue,
            Ok(Some(crates)) => {
                let why = format!("`{id}` is left out: {}", other_crates(id, &crates));
                (Some(crates), why)
            }
            Ok(None) => (
                None,
                format!("`{id}` is left out: cargo resolved no crate of it"),
            ),
            Err(error) => (None, not_checked(id, &error)),
        };
        refused.insert(
            id.clone(),
            LeftOut {
                sha256: package.sha256.clone(),
                crates,
                why,
            },
        );
    }
    refused
}

/// Why `id` is left out when finding out what it would build gave `error`.
pub(crate) fn not_checked(id: &str, error: &str) -> String {
    format!("`{id}` is left out, since what it would build could not be checked: {error}")
}

/// Why `id`, which would build `crates`, is not built.
fn other_crates(id: &str, crates: &BTreeSet<String>) -> String {
    let crates: Vec<&str> = crates.iter().map(String::as_str).collect();
    format!(
        "it would build crates that were not allowed ({}). Look at them with `pulsar allow {id}`, \
         allow them with `--yes`, and commit Pulsar.lock",
        crates.join(", ")
    )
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
            return Err(format!("`{id}`: {}", other_crates(id, &crates)));
        }
    }
    Ok(())
}

/// `cargo metadata` of the game a sync would write (`files`, with the crates of
/// the project and of `packages`), copied into the app data so that nothing of
/// the project configures Cargo. Returns the metadata and the lockfile Cargo
/// leaves, starting from `lock` and the versions `Pulsar.lock` records for
/// `packages`. When Cargo cannot use those (one is gone, or another crate of the
/// game needs a newer one), it is what resolves without them, so that the caller
/// sees which crates that would build.
pub(crate) fn resolve_generated(
    project_root: &Path,
    trust: &TrustStore,
    files: &FileSet,
    packages: &BTreeMap<String, PackageUse>,
    lock: &str,
    engine_lock: &str,
) -> Result<(Json, String), String> {
    // Two resolutions of one process would share the folder.
    static SCRATCH: Mutex<()> = Mutex::new(());
    let _one = SCRATCH.lock().unwrap_or_else(PoisonError::into_inner);
    let scratch = trust
        .file
        .with_file_name(REVIEW_DIR)
        .join(std::process::id().to_string());
    let recorded: BTreeSet<String> = packages
        .values()
        .flat_map(|package| package.locked_crates.iter().cloned())
        .collect();
    let resolve = |lock: &str| {
        remove(&scratch)?;
        write_scratch(&scratch, project_root, files, packages, lock)
            .and_then(|()| resolved(&scratch.join(paths::ROOT_MANIFEST)))
    };
    let result = if recorded.is_empty() {
        resolve(lock)
    } else {
        taking(&recorded, lock, engine_lock).and_then(|(with, without)| {
            // The first error says what is wrong with what was allowed.
            resolve(&with).or_else(|error| resolve(&without).map_err(|_| error))
        })
    };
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
    Ok(entries(lock)?
        .iter()
        .filter(|p| p.get("source").is_some())
        .map(|p| {
            let checksum = p.get("checksum").and_then(toml::Value::as_str);
            (entry_key(p), checksum.unwrap_or_default().to_owned())
        })
        .collect())
}

/// `source` as `cargo metadata` writes it. A lockfile escapes the name of a git
/// branch (`?branch=helio%2Fv31`), and `cargo metadata` does not.
fn plain_source(source: &str) -> String {
    urlencoding::decode(source).map_or_else(|_| source.to_owned(), Cow::into_owned)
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
            plain_source(&text(package, "source")),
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

/// The `(name, version, source)` of a lockfile entry, the source as in
/// [`plain_source`].
fn entry_key(entry: &toml::Value) -> (String, String, String) {
    let text = |key: &str| {
        entry
            .get(key)
            .and_then(toml::Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    (text("name"), text("version"), plain_source(&text("source")))
}

fn entries(lock: &str) -> Result<Vec<toml::Value>, String> {
    let lock: toml::Table = toml::from_str(lock).map_err(|e| format!("Cargo.lock: {e}"))?;
    Ok(lock
        .get("package")
        .and_then(toml::Value::as_array)
        .cloned()
        .unwrap_or_default())
}

/// `lock` made to take the crates of `recorded` ([`Review::crates`]), and the
/// same without either them or what stood in their place. What the engine locks
/// (`engine_lock`) stays as it is: only one version of a crate is built among
/// those that are compatible, and the engine's comes first. Cargo finds what each
/// entry depends on among the others.
pub(crate) fn taking(
    recorded: &BTreeSet<String>,
    lock: &str,
    engine_lock: &str,
) -> Result<(String, String), String> {
    let mut document: toml::Table = toml::from_str(lock).map_err(|e| format!("Cargo.lock: {e}"))?;
    let engine = locked(engine_lock)?;
    let recorded: Vec<toml::Value> = recorded
        .iter()
        .map(|line| {
            let keys = ["name", "version", "source", "checksum"].map(str::to_owned);
            let values = line.split(' ').map(toml::Value::from);
            toml::Value::Table(keys.into_iter().zip(values).collect())
        })
        .collect();
    let places: BTreeSet<_> = recorded
        .iter()
        .map(|entry| place(entry_key(entry)))
        .collect();
    let mut all = entries(lock)?;
    all.retain(|entry| {
        let key = entry_key(entry);
        engine.contains_key(&key) || !places.contains(&place(key))
    });
    let mut text = |packages: Vec<toml::Value>| {
        document.insert("package".into(), packages.into());
        toml::to_string(&document).map_err(|e| e.to_string())
    };
    let without = text(all.clone())?;
    let have: BTreeSet<_> = all.iter().map(entry_key).collect();
    all.extend(
        recorded
            .into_iter()
            .filter(|entry| !have.contains(&entry_key(entry))),
    );
    Ok((text(all)?, without))
}

/// What only one version of a build can take: a crate's name and source, and
/// the part of its version that compatible ones share.
fn place((name, version, source): (String, String, String)) -> (String, String, String) {
    let shared = match Version::parse(&version) {
        Ok(v) if v.major > 0 => v.major.to_string(),
        Ok(v) if v.minor > 0 => format!("0.{}", v.minor),
        _ => version,
    };
    (name, shared, source)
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
    fn a_git_branch_is_the_same_however_cargo_spells_it() {
        let from = |branch: &str| format!("git+https://host/gfx?branch={branch}#0a1b");
        let (escaped, plain) = (from("helio%2Fv31"), from("helio/v31"));
        let lock = |name: &str, source: &str| {
            format!("[[package]]\nname = \"{name}\"\nversion = \"1.0.0\"\nsource = \"{source}\"\n")
        };
        let metadata = serde_json::json!({
            "packages": [
                { "id": "talk", "name": "talk", "version": "1.0.0", "source": null,
                  "manifest_path": format!("/game/{FOLDER}/talk/Cargo.toml") },
                { "id": "gfx", "name": "gfx", "version": "1.0.0", "source": plain },
                { "id": "extra", "name": "extra", "version": "1.0.0", "source": plain },
            ],
            "resolve": { "nodes": [
                { "id": "talk", "dependencies": ["gfx", "extra"] },
            ] },
        });
        let engine = lock("gfx", &escaped);
        let all = format!("{engine}{}", lock("extra", &escaped));
        let found = crates_of(&metadata, &all, &engine, FOLDER)
            .unwrap()
            .unwrap();
        // The engine's own is not among them.
        assert_eq!(found, [format!("extra 1.0.0 {plain}")].into());
        // What was recorded is there already, and not there twice.
        let (with, _) = taking(&found, &all, &engine).unwrap();
        assert_eq!(entries(&with).unwrap().len(), 2, "{with}");
        assert_eq!(plain_source("100%+a%2"), "100%+a%2");
    }

    fn origin() -> Origin {
        Origin {
            github: "acme/talk".into(),
            commit: "0".repeat(40),
        }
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
            .remember(&Review {
                package: "acme.talk".into(),
                version: "1.0.0".into(),
                origin: origin(),
                before: None,
                sha256: "files".into(),
                plugins: Vec::new(),
                crates: crates(&["a", "b"]),
                editor_crates: BTreeSet::new(),
                external: Vec::new(),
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
        let here = package_interface::engine_version();
        let same = Version::new(here.major, here.minor, here.patch + 7);
        let other = if here.minor == 0 { 1 } else { here.minor - 1 };
        let older = Version::new(here.major, other, 0);

        assert!(trust.runs_on_this_engine("files", Some(&same)));
        assert!(trust.runs_on_this_engine("files", None));
        assert!(!trust.runs_on_this_engine("files", Some(&older)));
        // Allowing on this engine is what "Try anyway" remembers.
        trust
            .remember(&Review {
                package: "acme.talk".into(),
                version: "1.0.0".into(),
                origin: origin(),
                before: None,
                sha256: "files".into(),
                plugins: Vec::new(),
                crates: BTreeSet::new(),
                editor_crates: BTreeSet::new(),
                external: Vec::new(),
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
    fn a_lockfile_takes_the_recorded_versions_but_the_engine_keeps_its_own() {
        let recorded = |lines: &[&str]| -> BTreeSet<String> {
            let line = |line: &&str| format!("{line} {REGISTRY} r");
            lines.iter().map(line).collect()
        };
        let versions = |lock: &str| -> Vec<String> {
            let found = locked(lock).unwrap().into_keys();
            found
                .map(|(name, version, _)| format!("{name} {version}"))
                .collect()
        };
        let engine = lock(&[("serde", "1.0.0", "s")]);
        let project = lock(&[
            ("serde", "1.0.0", "s"),
            ("extra", "1.2.0", "e"),
            ("extra", "2.0.0", "e"),
            ("other", "0.3.1", "o"),
        ]);
        let (with, without) = taking(
            &recorded(&["extra 1.1.0", "serde 1.0.5"]),
            &project,
            &engine,
        )
        .unwrap();
        assert_eq!(
            versions(&without),
            ["extra 2.0.0", "other 0.3.1", "serde 1.0.0"]
        );
        assert_eq!(
            versions(&with),
            [
                "extra 1.1.0",
                "extra 2.0.0",
                "other 0.3.1",
                "serde 1.0.0",
                "serde 1.0.5"
            ]
        );
        // `0.3` and `0.4` are not compatible.
        let (with, _) = taking(&recorded(&["other 0.4.0"]), &project, &engine).unwrap();
        assert!(versions(&with).contains(&"other 0.3.1".to_owned()));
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

    #[test]
    fn a_review_names_the_crates_from_other_hosts() {
        let review = Review {
            package: "acme.talk".into(),
            version: "1.0.0".into(),
            origin: origin(),
            before: None,
            sha256: String::new(),
            plugins: Vec::new(),
            crates: [
                format!("extra 1.0.0 {REGISTRY} 00ff"),
                "far 0.2.0 git+https://gitlab.com/acme/far?rev=01#01".to_owned(),
                "near 0.1.0 git+https://github.com/acme/near?rev=01#01".to_owned(),
            ]
            .into(),
            editor_crates: BTreeSet::new(),
            external: Vec::new(),
            engine: None,
            other_engine: false,
        };
        let far = ("far 0.2.0".to_owned(), "gitlab.com");
        assert_eq!(review.from_other_hosts(), [far]);
    }
}
