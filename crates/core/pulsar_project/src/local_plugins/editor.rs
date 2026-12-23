//! Loading the project's own plugins ([`crate::local_plugins`]) into the
//! editor: what may be built, how it is built, and how each one stands.
//!
//! A plugin library only loads into an editor built from the same engine
//! sources in the same Cargo workspace (its shared libraries' symbols carry
//! hashes that depend on it), so the build needs the source checkout the
//! editor was compiled from: [`SourceCheckout`]. It runs `tools/plugin_builder`
//! there, which makes the plugin a member of the engine workspace for the
//! duration of the build. An installed editor has no sources and says so
//! ([`SourceCheckout::of_this_build`]).
//!
//! Nothing here builds or loads anything of a project the user has not allowed
//! ([`plan`] returns `None`), and the permission is the game's
//! ([`TrustStore`]): no second one, and not a wider one.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use engine_fs::virtual_fs;
use pulsar_plugins::{PluginDescriptor, ProjectPlugins};
use sha2::{Digest, Sha256};

use crate::local_plugins::{self, LocalPlugin, TrustStore};
use crate::paths;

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
}

/// A project plugin the editor cannot load, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    pub id: String,
    pub dir: String,
    pub why: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub build: Vec<Buildable>,
    pub refused: Vec<Refused>,
}

/// What the editor does with the project's plugins: `None` when the user has
/// not allowed them, so nothing of them is built or loaded. Reads TOML and
/// runs nothing. `installed` is every plugin the editor already has, and
/// `listed` the project's `Pulsar.toml` `[plugins]` list; a plugin turned off
/// there, or already loaded for this project, is left out. A folder that is
/// not a plugin is [`local_plugins::discover`]'s to report.
pub fn plan(
    project_root: &Path,
    trust: &TrustStore,
    installed: &[PluginDescriptor],
    listed: &ProjectPlugins,
) -> Option<Plan> {
    if !trust.allows(project_root) {
        return None;
    }
    let loaded: Vec<String> = statuses(project_root)
        .into_iter()
        .filter(|status| status.state == LoadState::Loaded)
        .map(|status| status.id)
        .collect();
    let mut plan = Plan::default();
    for plugin in local_plugins::discover(project_root).plugins {
        let descriptor = &plugin.descriptor;
        let wanted = listed
            .listed
            .get(&descriptor.id)
            .copied()
            .unwrap_or(descriptor.enabled_by_default);
        if !wanted || loaded.contains(&descriptor.id) {
            continue;
        }
        let path = paths::join(project_root, &plugin.dir);
        let why = if installed.iter().any(|other| other.id == descriptor.id) {
            Some(format!(
                "a plugin with the id `{}` is already part of this editor (the engine's, or \
                 one loaded for another project: restart the editor)",
                descriptor.id
            ))
        } else {
            library_setup(&plugin, &path).err()
        };
        match why {
            Some(why) => plan.refused.push(Refused {
                id: descriptor.id.clone(),
                dir: plugin.dir.clone(),
                why,
            }),
            None => plan.build.push(Buildable {
                id: descriptor.id.clone(),
                root: descriptor.root.clone(),
                dir: plugin.dir,
                path,
            }),
        }
    }
    Some(plan)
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
             ({}/Cargo.toml; .agents/PLUGIN_SYSTEM.md, \"A project's own plugins\")",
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

/// Build `plugin` and return its library. Blocks for as long as Cargo runs:
/// call it in a task, whose log gets Cargo's output. A library left by an
/// earlier build is removed first, so a failed build loads nothing.
pub fn build(
    checkout: &SourceCheckout,
    target: &BuildTarget,
    plugin: &Buildable,
    out: &Path,
) -> Result<PathBuf, String> {
    let library = pulsar_install_layout::InstallLayout::new(out)
        .plugins_dir()
        .join(format!(
            "{}.{}",
            plugin.root,
            pulsar_install_layout::plugin_library_extension()
        ));
    if virtual_fs::is_file(&library) {
        virtual_fs::delete_path(&library).map_err(|error| {
            format!(
                "the last build's library is in use ({error:#}); close other editors with \
                 this project open"
            )
        })?;
    }
    let mut child = build_command(checkout, target, plugin, out)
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
    if !status.success() || !virtual_fs::is_file(&library) {
        let what = if errors.is_empty() {
            format!("cargo exited with {status}")
        } else {
            errors.join("; ")
        };
        return Err(format!("it did not build: {what} (see the task's log)"));
    }
    Ok(library)
}

/// How a project plugin stands in this editor process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadState {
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
    REVISION.fetch_add(1, Ordering::AcqRel);
}

/// Take `id` to build it: false while it is building or once it is loaded, so
/// two windows never build or load it twice. A failed one may be tried again.
pub fn claim(project_root: &Path, id: &str, dir: &str) -> bool {
    let mut all = all_statuses();
    let project = all.entry(project_root.to_path_buf()).or_default();
    if project
        .get(id)
        .is_some_and(|status| !matches!(status.state, LoadState::Failed(_)))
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
    REVISION.fetch_add(1, Ordering::AcqRel);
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
