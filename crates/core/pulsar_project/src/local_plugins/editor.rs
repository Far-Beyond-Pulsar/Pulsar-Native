//! Loading the project's own plugins ([`crate::local_plugins`]) and those of
//! its packages from GitHub ([`crate::package_plugins`]) into the editor:
//! what may be built, how it is built, and how each one stands.
//!
//! A plugin library only loads into an editor built from the same engine
//! sources in the same Cargo workspace (its shared libraries' symbols carry
//! hashes that depend on it), so the build needs the source checkout the
//! editor was compiled from: [`SourceCheckout`]. It runs `tools/plugin_builder`
//! there, which makes the plugin a member of the engine workspace for the
//! duration of the build. An installed editor has no sources and says so
//! ([`SourceCheckout::of_this_build`]).
//!
//! That edits the checkout's `Cargo.toml` and `Cargo.lock`, so a build only
//! runs when the user asks for one, after [`preflight`]. Opening a project only
//! loads a library already built from the same [`library_key`]
//! ([`cached_library`]).
//!
//! Nothing here builds or loads anything the user has not allowed, and each
//! permission is the game's ([`TrustStore`]): no second one, and not a wider
//! one. A project's own plugins need the project's; a package's need the
//! permission for its files, on this engine.
//!
//! A package's build also has to compile no crate that permission does not
//! cover, and the checkout resolves apart from the game. So the builder first
//! only resolves (`--resolve`: `cargo metadata`, which runs no build script),
//! the crates are compared here, and the build then takes that lockfile with
//! `--locked`.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use engine_fs::edit_journal::{self, EditJournal, Recovery};
use engine_fs::virtual_fs;
use pulsar_plugins::{PluginDescriptor, ProjectPlugins};
use sha2::{Digest, Sha256};

use crate::external::HOST;
use crate::local_plugins::{self, LocalPlugin, TrustStore};
use crate::package_plugins;
use crate::paths;

/// Where `tools/plugin_builder` copies what it builds, under the checkout
/// (`plugin_builder::STAGE_DIR`).
const STAGE_DIR: &str = "plugins/.project";

/// Folder of the app data the built libraries go to, one folder per project.
/// Outside every project, so a project cannot ship a library to be loaded.
pub const OUTPUT_DIR: &str = "project_plugins";

/// A project plugin the editor may build and load.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Buildable {
    pub id: String,
    /// Its folder, project-relative.
    pub dir: String,
    /// Its folder.
    pub path: PathBuf,
    /// Its root crate, which the library is named after.
    pub root: String,
    /// The package it comes from; `None` for one of the project's own.
    pub package: Option<PackageBuild>,
}

/// What building the plugin of a package is held to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageBuild {
    /// Of the package's files.
    pub sha256: String,
    /// The package's folder, which is copied whole but for [`Self::data`]:
    /// its crates may use each other.
    pub folder: PathBuf,
    /// Its folders that hold no code.
    pub data: Vec<String>,
    /// The crates from outside the engine it was allowed to compile.
    pub crates: BTreeSet<String>,
    /// Those `Pulsar.lock` records: the versions to take.
    pub locked_crates: BTreeSet<String>,
}

/// A project plugin the editor cannot load, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    pub id: String,
    pub dir: String,
    pub why: String,
    /// The package whose native code to review, when allowing the crates it
    /// would compile is what it takes.
    pub review: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub build: Vec<Buildable>,
    pub refused: Vec<Refused>,
}

impl Plan {
    /// What building has to do: the plugins of [`Self::build`] that wait for
    /// it, going by `statuses`; none while one is being built. One that was
    /// refused earlier and can be built now counts; one that cannot be built
    /// does not.
    pub fn to_build(&self, statuses: &[Status]) -> Vec<&Buildable> {
        if statuses.iter().any(|s| s.state == LoadState::Building) {
            return Vec::new();
        }
        let waits = |plugin: &&Buildable| {
            statuses.iter().any(|status| {
                status.id == plugin.id
                    && matches!(status.state, LoadState::NeedsBuild | LoadState::Failed(_))
            })
        };
        self.build.iter().filter(waits).collect()
    }
}

/// What the editor does with the project's plugins and its packages': `None`
/// when the user has allowed neither, so nothing of them is built or loaded.
/// Reads files and runs nothing. `installed` is every plugin the editor
/// already has, and `listed` the project's `Pulsar.toml` `[plugins]` list; a
/// plugin turned off there, or already loaded for this project, is left out.
/// A folder that is not a plugin is [`local_plugins::discover`]'s to report,
/// and a package that waits to be allowed [`package_plugins::awaiting`]'s.
pub fn plan(
    project_root: &Path,
    trust: &TrustStore,
    installed: &[PluginDescriptor],
    listed: &ProjectPlugins,
) -> Option<Plan> {
    let own = trust.allows(project_root);
    let packages = package_plugins::allowed(project_root, trust);
    if !own && packages.is_empty() {
        return None;
    }
    let loaded: Vec<String> = statuses(project_root)
        .into_iter()
        .filter(|status| status.state == LoadState::Loaded)
        .map(|status| status.id)
        .collect();
    let wanted = |plugin: &LocalPlugin| {
        package_plugins::is_on(listed, plugin) && !loaded.contains(&plugin.descriptor.id)
    };
    let mut plan = Plan::default();
    let mut ids = BTreeSet::new();
    if own {
        for plugin in local_plugins::discover(project_root).plugins {
            if wanted(&plugin) {
                ids.insert(plugin.descriptor.id.clone());
                add(
                    &mut plan,
                    project_root,
                    trust,
                    installed,
                    plugin,
                    None,
                    None,
                );
            }
        }
    }
    for found in packages {
        if !wanted(&found.plugin) {
            continue;
        }
        let descriptor = &found.plugin.descriptor;
        let why = if !trust.runs_on_this_engine(&found.sha256, found.engine.as_ref()) {
            Some(package_plugins::other_engine(
                &found.package,
                found.engine.as_ref(),
            ))
        } else if !ids.insert(descriptor.id.clone()) {
            Some("the project already has a plugin with its id".to_owned())
        } else {
            None
        };
        // Without a remembered permission there is nothing to hold the build to.
        let Some(crates) = trust.permitted(&found.sha256) else {
            continue;
        };
        let refusal = package_plugins::refused_for_editor(&found.sha256, &crates);
        if let (None, Some(why)) = (&why, refusal) {
            plan.refused.push(Refused {
                id: descriptor.id.clone(),
                dir: found.plugin.dir.clone(),
                why,
                review: Some(found.package),
            });
            continue;
        }
        let build = PackageBuild {
            folder: paths::join(project_root, &found.folder),
            sha256: found.sha256,
            data: found.data,
            crates,
            locked_crates: found.locked_crates,
        };
        add(
            &mut plan,
            project_root,
            trust,
            installed,
            found.plugin,
            Some(build),
            why,
        );
    }
    Some(plan)
}

/// Put `plugin` into the plan: to be built, or refused with `why` or with what
/// stands in the way of any plugin.
fn add(
    plan: &mut Plan,
    project_root: &Path,
    trust: &TrustStore,
    installed: &[PluginDescriptor],
    plugin: LocalPlugin,
    package: Option<PackageBuild>,
    why: Option<String>,
) {
    let descriptor = &plugin.descriptor;
    let path = paths::join(project_root, &plugin.dir);
    let why = why.or_else(|| {
        if installed.iter().any(|other| other.id == descriptor.id) {
            Some(format!(
                "a plugin with the id `{}` is already part of this editor (the engine's, or \
                 one loaded for another project: restart the editor)",
                descriptor.id
            ))
        } else {
            library_setup(&plugin, &path)
                .err()
                .or_else(|| trust.external().lacking(descriptor, HOST))
        }
    });
    match why {
        Some(why) => plan.refused.push(Refused {
            id: descriptor.id.clone(),
            dir: plugin.dir.clone(),
            why,
            review: None,
        }),
        None => plan.build.push(Buildable {
            id: descriptor.id.clone(),
            root: descriptor.root.clone(),
            dir: plugin.dir,
            path,
            package,
        }),
    }
}

/// Whether what `plugin` was planned under still holds: a build takes minutes.
pub fn still_allowed(project_root: &Path, trust: &TrustStore, plugin: &Buildable) -> bool {
    match &plugin.package {
        None => trust.allows(project_root),
        Some(package) => trust.allows_package(&package.sha256),
    }
}

/// Whether the plugin's root crate builds as a library.
fn library_setup(plugin: &LocalPlugin, path: &Path) -> Result<(), String> {
    let manifest_path = path.join("Cargo.toml");
    let manifest: toml::Table = virtual_fs::read_to_string(&manifest_path)
        .map_err(|error| error.to_string())
        .and_then(|text| toml::from_str(&text).map_err(|error| error.to_string()))
        .map_err(|error| format!("{}/Cargo.toml: {error}", plugin.dir))?;
    let has_dll = manifest
        .get("features")
        .and_then(toml::Value::as_table)
        .is_some_and(|features| features.contains_key("dll"));
    let has_cdylib = manifest
        .get("lib")
        .and_then(|lib| lib.get("crate-type"))
        .and_then(toml::Value::as_array)
        .is_some_and(|types| types.iter().any(|t| t.as_str() == Some("cdylib")));
    if has_dll && has_cdylib {
        Ok(())
    } else {
        Err(format!(
            "the game uses it, but to load in the editor its root crate also needs \
             `crate-type = [\"cdylib\", \"rlib\"]` under `[lib]` and a `dll` feature \
             ({}/Cargo.toml; docs/public/docs/engine-dev/foundations/plugin-system.md, \"A project's own plugins\")",
            plugin.dir
        ))
    }
}

/// The engine sources a plugin library can be built against.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceCheckout {
    root: PathBuf,
}

impl SourceCheckout {
    /// The checkout at `root`, if that is one.
    pub fn at(root: &Path) -> Option<Self> {
        let is_checkout = virtual_fs::is_file(&root.join("Cargo.toml"))
            && virtual_fs::is_file(&root.join("tools/plugin_builder/Cargo.toml"));
        is_checkout.then(|| Self {
            root: root.to_path_buf(),
        })
    }

    /// The checkout this program was compiled from. An installed editor has
    /// none.
    pub fn of_this_build() -> Result<Self, String> {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(3)
            .and_then(Self::at)
            .ok_or_else(|| {
                "this editor has no engine sources: a project's plugin can only be built for the \
                 editor from the source checkout the editor was compiled from (its Cargo \
                 workspace, Cargo.lock and toolchain), which an installed editor does not \
                 include. The plugin is still built into the game."
                    .to_owned()
            })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
}

/// The Cargo target directory and profile the running editor was built in:
/// its plugin libraries must be built in the same.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildTarget {
    pub dir: PathBuf,
    pub release: bool,
}

impl BuildTarget {
    /// Of the editor executable at `exe` (`<dir>/debug|release/<name>`).
    pub fn of_executable(exe: &Path) -> Result<Self, String> {
        let profile_dir = exe.parent();
        let release = match profile_dir
            .and_then(Path::file_name)
            .and_then(|n| n.to_str())
        {
            Some("release") => Some(true),
            Some("debug") => Some(false),
            _ => None,
        };
        match (release, profile_dir.and_then(Path::parent)) {
            (Some(release), Some(dir)) => Ok(Self {
                dir: dir.to_path_buf(),
                release,
            }),
            _ => Err(format!(
                "the editor at {} does not run from a Cargo target directory (debug or \
                 release), so a plugin library cannot be built to match it",
                exe.display()
            )),
        }
    }

    /// Of the running program.
    pub fn of_this_process() -> Result<Self, String> {
        let exe = std::env::current_exe().map_err(|error| error.to_string())?;
        Self::of_executable(&exe)
    }
}

/// Where the libraries of the project at `project_root` are built to.
pub fn output_dir(project_root: &Path) -> PathBuf {
    let digest = Sha256::digest(project_root.to_string_lossy().as_bytes());
    let key: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    pulsar_install_layout::appdata_dir()
        .join(OUTPUT_DIR)
        .join(key)
}

/// The command that builds `plugin` as a library into `out`.
pub fn build_command(
    checkout: &SourceCheckout,
    target: &BuildTarget,
    plugin: &Buildable,
    out: &Path,
) -> Command {
    let mut command = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    command
        .current_dir(checkout.root())
        .args(["run", "-p", "plugin_builder", "--"]);
    if target.release {
        command.arg("--release");
    }
    command
        .arg("--plugin-dir")
        .arg(&plugin.path)
        .arg("--out")
        .arg(out)
        .env("CARGO_TARGET_DIR", &target.dir);
    if let Some(package) = &plugin.package {
        command.arg("--within").arg(&package.folder);
        for data in &package.data {
            command.arg("--skip").arg(data);
        }
    }
    // An editor started by `cargo run` carries its own package's variables;
    // build scripts read some, so they would rebuild what the editor uses
    // (`tools/plugin_builder` drops them for the same reason).
    for (name, _) in std::env::vars_os() {
        let Some(name) = name.to_str() else { continue };
        if name == "CARGO_MANIFEST_DIR"
            || name == "CARGO_MANIFEST_PATH"
            || name == "CARGO_CRATE_NAME"
            || name == "CARGO_BIN_NAME"
            || name == "CARGO_PRIMARY_PACKAGE"
            || name.starts_with("CARGO_PKG_")
            || name.starts_with("CARGO_BIN_EXE_")
        {
            command.env_remove(name);
        }
    }
    command
}

/// The key of a library: the plugin's sources, the engine and its toolchain
/// (`engine`) and the profile. A library is loaded only under the key it was
/// built from, and built again only when the key changes.
pub fn library_key(plugin_dir: &Path, engine: &str, release: bool) -> Result<String, String> {
    let mut files = Vec::new();
    source_files(plugin_dir, "", &mut files)?;
    files.sort();
    let mut hasher = Sha256::new();
    hasher.update(engine.as_bytes());
    hasher.update([0, u8::from(release)]);
    for (relative, path) in files {
        let content = virtual_fs::read_file(&path).map_err(|error| format!("{error:#}"))?;
        hasher.update(relative.as_bytes());
        hasher.update([0]);
        hasher.update((content.len() as u64).to_le_bytes());
        hasher.update(&content);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// The [`library_key`] of `plugin`. A package's files are the ones its
/// `sha256` names (discovery verifies them), so they are not read again: its
/// key is that, the plugin's folder and the recorded versions.
pub fn key_of(plugin: &Buildable, engine: &str, release: bool) -> Result<String, String> {
    let Some(package) = &plugin.package else {
        return library_key(&plugin.path, engine, release);
    };
    let mut hasher = Sha256::new();
    let own = [engine, &package.sha256, &plugin.dir];
    let crates = package.locked_crates.iter().map(String::as_str);
    for part in own.into_iter().chain(crates) {
        hasher.update(part.as_bytes());
        hasher.update([0]);
    }
    hasher.update([u8::from(release)]);
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// What a build copies (`tools/plugin_builder`): no build output, version
/// control or links.
fn source_files(dir: &Path, prefix: &str, out: &mut Vec<(String, PathBuf)>) -> Result<(), String> {
    for entry in virtual_fs::list_dir(dir).map_err(|error| format!("{error:#}"))? {
        let path = dir.join(&entry.name);
        if entry.name == "target"
            || entry.name == ".git"
            || virtual_fs::is_symlink(&path).unwrap_or(false)
        {
            continue;
        }
        let relative = format!("{prefix}{}", entry.name);
        if entry.is_dir {
            source_files(&path, &format!("{relative}/"), out)?;
        } else {
            out.push((relative, path));
        }
    }
    Ok(())
}

/// The folder one plugin of the project is built to.
pub fn plugin_output(project_root: &Path, plugin: &Buildable) -> PathBuf {
    output_dir(project_root).join(&plugin.root)
}

fn library_path(out: &Path, root: &str) -> PathBuf {
    pulsar_install_layout::InstallLayout::new(out)
        .plugins_dir()
        .join(format!(
            "{root}.{}",
            pulsar_install_layout::plugin_library_extension()
        ))
}

const KEY_FILE: &str = "key";

/// The library in `out` of root crate `root`, if it was built from `key`.
pub fn cached_library(out: &Path, root: &str, key: &str) -> Option<PathBuf> {
    let library = library_path(out, root);
    (virtual_fs::read_to_string(&out.join(KEY_FILE)).is_ok_and(|built| built == key)
        && virtual_fs::is_file(&library))
    .then_some(library)
}

/// Record that the library in `out` was built from `key`.
pub fn store_key(out: &Path, key: &str) -> Result<(), String> {
    virtual_fs::write_file_atomically(&out.join(KEY_FILE), key.as_bytes())
        .map_err(|error| format!("{error:#}"))
}

/// Forget the library in `out`, so that it is built again (it did not load).
pub fn forget_build(out: &Path) {
    let key = out.join(KEY_FILE);
    if virtual_fs::is_file(&key) {
        if let Err(error) = virtual_fs::delete_path(&key) {
            tracing::warn!("{}: {error:#}", key.display());
        }
    }
}

/// Why a build, which edits the checkout's manifest and lock, may not start now.
pub fn preflight(checkout: &SourceCheckout, target: &BuildTarget) -> Result<(), String> {
    let dirty = edit_journal::uncommitted_changes(checkout.root(), &["Cargo.toml", "Cargo.lock"])?;
    if !dirty.is_empty() {
        return Err(format!(
            "{} in {} has uncommitted changes, and building edits it for the duration: commit \
             or set them aside, then press Build again",
            dirty.join(" and "),
            checkout.root().display()
        ));
    }
    if edit_journal::cargo_is_building(&target.dir) {
        return Err(format!(
            "a Cargo build is running in {}: press Build again when it has finished",
            target.dir.display()
        ));
    }
    Ok(())
}

/// Put back what a killed build left edited in `checkout`. `None` while a build
/// is running.
pub fn recover_killed_build(checkout: &SourceCheckout) -> Result<Option<Recovery>, String> {
    let journal = pulsar_install_layout::project_plugin_journal_dir(checkout.root());
    Ok(EditJournal::open(&journal)?.map(|(_, recovered)| recovered))
}

/// Build `plugin` and return its library. Blocks for as long as Cargo runs:
/// call it in a task, whose log gets Cargo's output. A library left by an
/// earlier build is removed first, so a failed build loads nothing. `key` is
/// recorded for the library when it succeeds. `envs` are set for the builder
/// and the Cargo it runs, such as those that send compiles to a build cluster.
pub fn build(
    checkout: &SourceCheckout,
    target: &BuildTarget,
    plugin: &Buildable,
    out: &Path,
    key: &str,
    envs: &[(String, String)],
) -> Result<PathBuf, String> {
    forget_build(out);
    let library = library_path(out, &plugin.root);
    if virtual_fs::is_file(&library) {
        virtual_fs::delete_path(&library).map_err(|error| {
            format!(
                "the last build's library is in use ({error:#}); restart the editor, and close \
                 others with this project open"
            )
        })?;
    }
    let mut command = build_command(checkout, target, plugin, out);
    command.envs(envs.iter().map(|(k, v)| (k, v)));
    if let Some(package) = &plugin.package {
        let lock = allowed_lockfile(checkout, target, plugin, package, out)?;
        command.arg("--lock").arg(lock);
    }
    run_builder(command, || virtual_fs::is_file(&library))?;
    store_key(out, key)?;
    Ok(library)
}

/// Resolve what building the plugin of `package` would compile, without
/// building anything, and return the lockfile of that resolution when every
/// crate from outside the engine is one the permission lists.
fn allowed_lockfile(
    checkout: &SourceCheckout,
    target: &BuildTarget,
    plugin: &Buildable,
    package: &PackageBuild,
    out: &Path,
) -> Result<PathBuf, String> {
    let folder = out.join("review");
    virtual_fs::create_dir_all(&folder).map_err(|error| format!("{error:#}"))?;
    let read = |path: &Path| {
        virtual_fs::read_to_string(path).map_err(|e| format!("{}: {e:#}", path.display()))
    };
    let engine_lock = read(&checkout.root().join(paths::LOCKFILE))?;
    // The recorded versions, where the checkout does not lock one.
    let (seeded, _) = package_plugins::taking(&package.locked_crates, &engine_lock, &engine_lock)?;
    let start = folder.join("start.lock");
    virtual_fs::write_file_atomically(&start, seeded.as_bytes())
        .map_err(|error| format!("{error:#}"))?;
    let metadata = folder.join("metadata.json");
    let lock = folder.join(paths::LOCKFILE);
    for stale in [&metadata, &lock] {
        if virtual_fs::is_file(stale) {
            virtual_fs::delete_path(stale).map_err(|error| format!("{error:#}"))?;
        }
    }

    let mut command = build_command(checkout, target, plugin, out);
    command
        .arg("--lock")
        .arg(&start)
        .arg("--resolve")
        .arg(&folder);
    run_builder(command, || {
        virtual_fs::is_file(&metadata) && virtual_fs::is_file(&lock)
    })?;
    let resolved: serde_json::Value = serde_json::from_str(&read(&metadata)?)
        .map_err(|error| format!("cargo metadata: {error}"))?;
    // As large as the engine's workspace, and of no further use.
    virtual_fs::delete_path(&metadata).map_err(|error| format!("{error:#}"))?;
    let crates = package_plugins::crates_of(&resolved, &read(&lock)?, &engine_lock, STAGE_DIR)?
        .ok_or("cargo resolved no crate of the package")?;
    package_plugins::check_editor_build(&package.sha256, &package.crates, crates)?;
    Ok(lock)
}

/// Run the plugin builder, giving its errors to the task's log. It has
/// succeeded when it exits so and `made` what was asked for.
fn run_builder(mut command: Command, made: impl FnOnce() -> bool) -> Result<(), String> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("could not run cargo: {error}"))?;
    let mut errors = Vec::new();
    if let Some(stderr) = child.stderr.take() {
        let mut reader = BufReader::new(stderr);
        let mut line = Vec::new();
        while reader.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
            let text = String::from_utf8_lossy(&line).trim_end().to_owned();
            line.clear();
            tracing::info!("{text}");
            let is_error = text.starts_with("error") || text.starts_with("plugin_builder:");
            if is_error && errors.len() < 4 {
                errors.push(text);
            }
        }
    }
    let status = child.wait().map_err(|error| error.to_string())?;
    if !status.success() || !made() {
        let what = if errors.is_empty() {
            format!("cargo exited with {status}")
        } else {
            errors.join("; ")
        };
        return Err(format!("it did not build: {what} (see the task's log)"));
    }
    Ok(())
}

/// How a project plugin stands in this editor process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadState {
    /// No library was built from its current [`library_key`].
    NeedsBuild,
    Building,
    Loaded,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub id: String,
    /// Its folder, project-relative.
    pub dir: String,
    pub state: LoadState,
}

type Statuses = BTreeMap<PathBuf, BTreeMap<String, Status>>;

static STATUSES: Mutex<Statuses> = Mutex::new(BTreeMap::new());
static REVISION: AtomicU64 = AtomicU64::new(0);
static CHANGED: pulsar_plugins::Listeners = pulsar_plugins::Listeners::new();

fn bump() {
    REVISION.fetch_add(1, Ordering::AcqRel);
    CHANGED.announce();
}

/// Call `listener` after every new [`revision`] until the returned
/// subscription drops. It may run with the statuses locked: send into a
/// channel and return.
#[must_use = "the listener is removed when the subscription drops"]
pub fn subscribe_changes(listener: impl Fn() + Send + 'static) -> pulsar_plugins::Subscription {
    CHANGED.subscribe(listener)
}

fn all_statuses() -> std::sync::MutexGuard<'static, Statuses> {
    STATUSES.lock().unwrap_or_else(|poison| poison.into_inner())
}

pub fn set_status(project_root: &Path, id: &str, dir: &str, state: LoadState) {
    all_statuses()
        .entry(project_root.to_path_buf())
        .or_default()
        .insert(
            id.to_owned(),
            Status {
                id: id.to_owned(),
                dir: dir.to_owned(),
                state,
            },
        );
    bump();
}

/// Note that `id` has no library to load and can be built. A build that is
/// running keeps saying so; why it failed or was refused before no longer
/// holds.
pub fn mark_needs_build(project_root: &Path, id: &str, dir: &str) {
    if statuses(project_root)
        .iter()
        .all(|status| status.id != id || matches!(status.state, LoadState::Failed(_)))
    {
        set_status(project_root, id, dir, LoadState::NeedsBuild);
    }
}

/// Forget how the plugins stand that the editor would no longer build or load
/// (removed, turned off, or their permission was taken back): nobody can act on
/// that. A loaded library stays loaded, and a running build says how it ended.
pub fn forget_unplanned(project_root: &Path, plan: Option<&Plan>) {
    let planned = |id: &str| {
        plan.is_some_and(|plan| {
            plan.build.iter().any(|plugin| plugin.id == id)
                || plan.refused.iter().any(|plugin| plugin.id == id)
        })
    };
    let mut all = all_statuses();
    let Some(project) = all.get_mut(project_root) else {
        return;
    };
    let before = project.len();
    project.retain(|id, status| {
        matches!(status.state, LoadState::Loaded | LoadState::Building) || planned(id)
    });
    if project.len() != before {
        bump();
    }
}

/// Take `id` to build or load it: false while that is running or once it is
/// loaded, so two windows never do it twice.
pub fn claim(project_root: &Path, id: &str, dir: &str) -> bool {
    let mut all = all_statuses();
    let project = all.entry(project_root.to_path_buf()).or_default();
    if project
        .get(id)
        .is_some_and(|status| matches!(status.state, LoadState::Building | LoadState::Loaded))
    {
        return false;
    }
    project.insert(
        id.to_owned(),
        Status {
            id: id.to_owned(),
            dir: dir.to_owned(),
            state: LoadState::Building,
        },
    );
    bump();
    true
}

/// The project's plugins the editor has tried to load, by id.
pub fn statuses(project_root: &Path) -> Vec<Status> {
    all_statuses()
        .get(project_root)
        .map(|project| project.values().cloned().collect())
        .unwrap_or_default()
}

/// Changes with every status, for a view that shows them.
pub fn revision() -> u64 {
    REVISION.load(Ordering::Acquire)
}
