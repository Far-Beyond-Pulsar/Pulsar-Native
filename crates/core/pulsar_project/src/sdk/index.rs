//! The SDK index: everything a game project needs to know about the engine
//! it builds against, with every path relative to the SDK root.
//!
//! - **packages**: the engine's local packages a game's dependency graph
//!   activates, each with its directory. Computed by Cargo itself
//!   (`cargo tree`, normal and build edges, every target) from the crates a
//!   game links: the game crate's engine dependencies and every runtime
//!   plugin's root crate, with the features a build may turn on
//!   ([`GAME_FEATURES`]). Inactive optional dependencies are left out: Cargo
//!   reads no manifest of an inactive optional path dependency of a package
//!   that is not a workspace member, which every mirrored package is.
//! - **crates**: the name of every package in that graph, local or not
//!   (which `[patch]` entries and profile overrides apply to a game).
//! - **workspace**: the engine workspace's `[workspace.package]`,
//!   `[workspace.dependencies]`, `[patch]` and `[profile]` tables, which
//!   normalize mirrored manifests and seed the game's root manifest.
//! - **plugins**: the descriptors of the engine's installed plugins (the
//!   dependencies of its [`INSTALLED_SET_CRATE`]).
//! - **lock**: the engine's `Cargo.lock`, which seeds the game's.
//!
//! Built from a source checkout ([`SdkIndex::build`]); an exported SDK ships
//! it as [`INDEX_FILE`].

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};

use super::error::SdkError;
use super::fs::{is_dir, is_file, read_string as read};
use super::normalize::Source;
use crate::{hash, paths};

/// Bumped when the index's meaning changes; an index of another format is
/// rebuilt (checkout) or refused (exported SDK).
pub const INDEX_FORMAT: u32 = 5;

/// Where a checkout says which version it is.
pub(super) const ENGINE_MANIFEST: &str = "crates/core/engine/Cargo.toml";

/// Features of the engine's crates that a build of a game may turn on, as
/// Cargo takes them: what they need is part of the SDK.
const GAME_FEATURES: [&str; 1] = ["pulsar_game/hot-reload"];

/// The index file at the root of an exported SDK.
pub const INDEX_FILE: &str = "pulsar-sdk.json";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SdkIndex {
    pub format: u32,
    /// Sorted by `dir`.
    pub packages: Vec<SdkPackage>,
    pub crates: BTreeSet<String>,
    /// The engine workspace's tables (the SDK root's `Cargo.toml`).
    pub workspace: SdkWorkspace,
    /// Every workspace a package inherits from, by its directory (relative
    /// to the SDK root; `""` is the engine's). A package inherits from its
    /// own workspace, which is not always the engine's: a submodule such as
    /// the renderer is a workspace of its own.
    pub workspaces: BTreeMap<String, SdkWorkspace>,
    /// Descriptor sources (`pulsar-plugin.toml`), sorted by plugin id.
    pub plugins: Vec<String>,
    pub lock: String,
    /// Files and directories outside the packages that packages embed
    /// (`include_str!` and the like): the engine workspace's
    /// `[workspace.metadata.pulsar] sdk-files`, relative to the SDK root.
    pub files: Vec<String>,
    /// Files and directories inside packages that no game's build reads, such
    /// as what only the editor half of a plugin embeds: the engine
    /// workspace's `[workspace.metadata.pulsar] sdk-left-out`, relative to
    /// the SDK root.
    #[serde(default)]
    pub left_out: Vec<String>,
    /// The Rust version the engine pins (`rust-toolchain.toml`'s channel),
    /// which a game is built with too.
    pub toolchain: Option<String>,
    /// The engine's version, and the commit an exported SDK was made from:
    /// `0.3.3 (0123abcd...)`. For a game's log and crash reports.
    #[serde(default)]
    pub engine: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SdkPackage {
    pub name: String,
    pub version: String,
    /// Relative to the SDK root, forward slashes.
    pub dir: String,
    /// The directory of the workspace it inherits from (a key of
    /// [`SdkIndex::workspaces`]), if it is in one.
    pub workspace: Option<String>,
    /// Whether it has default features, which a dedicated server leaves out.
    pub default_features: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SdkWorkspace {
    pub package: toml::Table,
    pub dependencies: toml::Table,
    pub patch: toml::Table,
    pub profile: toml::Table,
}

impl SdkIndex {
    /// Identifies this SDK: a change to anything a game is generated from
    /// changes it.
    pub fn fingerprint(&self) -> String {
        let json = serde_json::to_vec(self).expect("the index serializes");
        hash::sha256_hex(&json)
    }

    /// [`SdkIndex::left_out`] inside the package at `dir`, relative to it.
    pub fn left_out_of(&self, dir: &str) -> Vec<&str> {
        self.left_out
            .iter()
            .filter_map(|path| path.strip_prefix(dir)?.strip_prefix('/'))
            .collect()
    }

    pub fn package_by_name(&self, name: &str) -> Option<&SdkPackage> {
        self.packages.iter().find(|p| p.name == name)
    }

    pub fn has_dir(&self, dir: &str) -> bool {
        self.packages.iter().any(|p| p.dir == dir)
    }

    /// Whether a game can take the package of `source`: one of this SDK, or
    /// one that never was the engine's. A repository the engine patches with a
    /// package of its own is the engine's.
    pub fn gives_games(&self, source: Source<'_>) -> bool {
        match source {
            Source::Dir(dir) => self.has_dir(dir),
            Source::Git { url, package } => self
                .workspace
                .patch
                .get(url)
                .and_then(|entries| entries.get(package)?.get("path")?.as_str())
                .and_then(paths::normalize_rel)
                .is_none_or(|dir| self.has_dir(&dir)),
        }
    }

    /// The parsed plugin descriptors, sorted by id.
    pub fn plugin_descriptors(&self) -> Result<Vec<pulsar_plugins::PluginDescriptor>, SdkError> {
        self.plugins
            .iter()
            .map(|source| pulsar_plugins::PluginDescriptor::parse(source).map_err(SdkError::from))
            .collect()
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("the index serializes")
    }

    pub fn from_json(text: &str) -> Result<Self, SdkError> {
        let index: Self = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if index.format != INDEX_FORMAT {
            return Err(SdkError::Message(format!(
                "SDK index format {} (this engine reads format {INDEX_FORMAT})",
                index.format
            )));
        }
        Ok(index)
    }

    /// Build the index of the engine source checkout at `root` (the
    /// directory of its workspace `Cargo.toml`). Runs Cargo there with
    /// `--locked`: the checkout is only read.
    pub fn build(root: &Path) -> Result<Self, SdkError> {
        let manifest_path = root.join("Cargo.toml");
        let manifest_text = read(&manifest_path)?;
        let manifest: toml::Table = toml::from_str(&manifest_text)
            .map_err(|e| format!("{}: {e}", manifest_path.display()))?;
        let workspace =
            workspace_tables(&manifest).map_err(|e| format!("{}: {e}", manifest_path.display()))?;

        let members = workspace_members(root)?;
        let plugins = installed_plugins(root, &members)?;

        let member_names: BTreeSet<&str> = members.iter().map(|m| m.name.as_str()).collect();
        let mut roots: BTreeSet<String> = crate::render::engine_dependencies()
            .chain(IMPLEMENTATIONS)
            .filter(|name| member_names.contains(name))
            .map(str::to_owned)
            .collect();
        for (_, source) in &plugins {
            let descriptor = pulsar_plugins::PluginDescriptor::parse(source)?;
            if descriptor.runtime() {
                roots.insert(descriptor.root);
            }
        }
        if !roots.contains("pulsar_game") {
            return Err(SdkError::Message(format!(
                "{} has no `pulsar_game` package: not an engine checkout",
                root.display()
            )));
        }

        let tree = cargo_tree(root, &roots)?;
        let (mut packages, crates) = parse_tree(&tree, root)?;
        packages.sort_by(|a, b| a.dir.cmp(&b.dir));
        packages.dedup_by(|a, b| a.dir == b.dir);

        let with_defaults: BTreeSet<&str> = members
            .iter()
            .filter(|m| m.default_features)
            .map(|m| m.name.as_str())
            .collect();
        let mut workspaces: BTreeMap<String, SdkWorkspace> = BTreeMap::new();
        for package in &mut packages {
            package.default_features = with_defaults.contains(package.name.as_str());
            package.workspace = workspace_of(root, &package.dir)?;
            if let Some(dir) = &package.workspace {
                if !workspaces.contains_key(dir) {
                    let path = crate::paths::join(root, dir).join("Cargo.toml");
                    let text = read(&path)?;
                    let manifest: toml::Table =
                        toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
                    let tables = workspace_tables(&manifest)
                        .map_err(|e| format!("{}: {e}", path.display()))?;
                    workspaces.insert(dir.clone(), tables);
                }
            }
        }

        let files = listed_paths(root, &manifest, "sdk-files")?;
        let left_out = listed_paths(root, &manifest, "sdk-left-out")?;
        let lock = read(&root.join("Cargo.lock"))?;
        let toolchain = toolchain_channel(root)?;
        Ok(Self {
            engine: engine_version(root)?,
            toolchain,
            files,
            left_out,
            format: INDEX_FORMAT,
            packages,
            crates,
            workspace,
            workspaces,
            plugins: plugins.into_iter().map(|(_, source)| source).collect(),
            lock,
        })
    }

    /// The workspace `package` inherits from, if any.
    pub fn workspace_of(&self, package: &SdkPackage) -> Option<(&str, &SdkWorkspace)> {
        let (dir, workspace) = self
            .workspaces
            .get_key_value(package.workspace.as_deref()?)?;
        Some((dir.as_str(), workspace))
    }
}

/// The version in the engine's own manifest, which no game links.
fn engine_version(root: &Path) -> Result<Option<String>, SdkError> {
    let path = root.join(ENGINE_MANIFEST);
    if !is_file(&path) {
        return Ok(None);
    }
    let manifest: toml::Table =
        toml::from_str(&read(&path)?).map_err(|e| format!("{}: {e}", path.display()))?;
    let version = manifest.get("package").and_then(|p| p.get("version"));
    Ok(version.and_then(toml::Value::as_str).map(str::to_owned))
}

/// The channel the engine's `rust-toolchain.toml` pins, if it has one.
fn toolchain_channel(root: &Path) -> Result<Option<String>, SdkError> {
    let path = root.join(crate::paths::TOOLCHAIN);
    if !is_file(&path) {
        return Ok(None);
    }
    let file: toml::Table =
        toml::from_str(&read(&path)?).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(file
        .get("toolchain")
        .and_then(|toolchain| toolchain.get("channel"))
        .and_then(toml::Value::as_str)
        .map(str::to_owned))
}

/// The paths of `[workspace.metadata.pulsar] <key>`, each checked to exist.
fn listed_paths(root: &Path, manifest: &toml::Table, key: &str) -> Result<Vec<String>, SdkError> {
    let listed = manifest
        .get("workspace")
        .and_then(|w| w.get("metadata"))
        .and_then(|m| m.get("pulsar"))
        .and_then(|p| p.get(key))
        .and_then(toml::Value::as_array);
    let mut files = Vec::new();
    for entry in listed.into_iter().flatten() {
        let relative = entry
            .as_str()
            .and_then(crate::paths::normalize_rel)
            .filter(|rel| !rel.is_empty())
            .ok_or_else(|| format!("`{key}` entry {entry} is not a path in the engine"))?;
        let path = crate::paths::join(root, &relative);
        if !is_file(&path) && !is_dir(&path) {
            return Err(SdkError::Message(format!(
                "`{key}` lists {relative}, which the engine does not have"
            )));
        }
        files.push(relative);
    }
    files.sort();
    Ok(files)
}

/// The workspace the package at `dir` (relative to `root`) inherits from,
/// found the way Cargo finds it: the path in its `package.workspace`, else
/// the nearest directory at or above it, within `root`, whose `Cargo.toml`
/// has a `[workspace]` that does not exclude it.
fn workspace_of(root: &Path, dir: &str) -> Result<Option<String>, SdkError> {
    let manifest_path = crate::paths::join(root, dir).join("Cargo.toml");
    let manifest: toml::Table = toml::from_str(&read(&manifest_path)?)
        .map_err(|e| format!("{}: {e}", manifest_path.display()))?;
    if let Some(explicit) = manifest
        .get("package")
        .and_then(|p| p.get("workspace"))
        .and_then(toml::Value::as_str)
    {
        let resolved =
            crate::paths::normalize_rel(&format!("{dir}/{explicit}")).ok_or_else(|| {
                format!(
                    "{}: `package.workspace` leaves the SDK",
                    manifest_path.display()
                )
            })?;
        return Ok(Some(resolved));
    }
    let mut candidate = Some(dir.to_owned());
    while let Some(current) = candidate {
        let path = crate::paths::join(root, &current).join("Cargo.toml");
        if let Some(bytes) = super::fs::read_if_exists(&path)? {
            let text =
                String::from_utf8(bytes).map_err(|_| format!("{}: not UTF-8", path.display()))?;
            let manifest: toml::Table =
                toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
            if let Some(ws) = manifest.get("workspace").and_then(toml::Value::as_table) {
                let inside = dir
                    .strip_prefix(current.as_str())
                    .unwrap_or(dir)
                    .trim_start_matches('/');
                let excluded = ws
                    .get("exclude")
                    .and_then(toml::Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(toml::Value::as_str)
                    .filter_map(crate::paths::normalize_rel)
                    .any(|ex| inside == ex || inside.starts_with(&format!("{ex}/")));
                if !excluded {
                    return Ok(Some(current));
                }
            }
        }
        candidate = if current.is_empty() {
            None
        } else {
            Some(
                current
                    .rsplit_once('/')
                    .map_or(String::new(), |(parent, _)| parent.to_owned()),
            )
        };
    }
    Ok(None)
}

/// The workspace tables an index carries, from an engine's root manifest.
pub(crate) fn workspace_tables(manifest: &toml::Table) -> Result<SdkWorkspace, String> {
    let table = |value: Option<&toml::Value>, what: &str| -> Result<toml::Table, String> {
        match value {
            None => Ok(toml::Table::new()),
            Some(toml::Value::Table(t)) => Ok(t.clone()),
            Some(_) => Err(format!("`{what}` is not a table")),
        }
    };
    let ws = manifest
        .get("workspace")
        .and_then(toml::Value::as_table)
        .ok_or("no [workspace] table: not a workspace root")?;
    Ok(SdkWorkspace {
        package: table(ws.get("package"), "workspace.package")?,
        dependencies: table(ws.get("dependencies"), "workspace.dependencies")?,
        patch: table(manifest.get("patch"), "patch")?,
        profile: table(manifest.get("profile"), "profile")?,
    })
}

/// The implementations the shared APIs load at run time. Nothing depends on
/// them, but a platform's build compiles them from the SDK beside the game
/// (`pulsar_platforms::entry`).
const IMPLEMENTATIONS: [&str; 2] = ["scenedb_impl", "profiling_impl"];

/// The feature a dependency turns on unless it says otherwise.
pub(crate) const DEFAULT_FEATURES: &str = "default";

/// The engine crate whose dependencies are the installed plugins' root
/// crates (`plugins/installed`, generated from the vendored descriptors).
pub const INSTALLED_SET_CRATE: &str = "installed_plugins";

struct Member {
    name: String,
    dir: std::path::PathBuf,
    /// Its normal dependencies' package names.
    dependencies: BTreeSet<String>,
    default_features: bool,
}

/// The id and descriptor of each plugin the engine at `root` installs: those
/// its installed-set crate depends on (a workspace can hold other plugins,
/// such as test fixtures, that the engine does not install).
fn installed_plugins(root: &Path, members: &[Member]) -> Result<Vec<(String, String)>, SdkError> {
    let installed_set = members
        .iter()
        .find(|m| m.name == INSTALLED_SET_CRATE)
        .ok_or_else(|| {
            format!(
                "{} has no `{INSTALLED_SET_CRATE}` package: not an engine checkout",
                root.display()
            )
        })?;
    let mut plugins: Vec<(String, String)> = Vec::new();
    for member in members
        .iter()
        .filter(|m| installed_set.dependencies.contains(&m.name))
    {
        let descriptor = member.dir.join(pulsar_plugins::DESCRIPTOR_FILE);
        if !is_file(&descriptor) {
            continue;
        }
        let source = read(&descriptor)?;
        let parsed = pulsar_plugins::PluginDescriptor::parse(&source)
            .map_err(|e| format!("{}: {e}", descriptor.display()))?;
        if parsed.root != member.name {
            return Err(SdkError::Message(format!(
                "{}: `root = \"{}\"` but the package beside it is `{}`",
                descriptor.display(),
                parsed.root,
                member.name
            )));
        }
        plugins.push((parsed.id.clone(), source));
    }
    plugins.sort();
    Ok(plugins)
}

fn cargo() -> Command {
    Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
}

/// The engine workspace's members (`cargo metadata --no-deps`).
fn workspace_members(root: &Path) -> Result<Vec<Member>, String> {
    let output = cargo()
        .args(["metadata", "--format-version", "1", "--no-deps", "--locked"])
        .arg("--manifest-path")
        .arg(root.join("Cargo.toml"))
        .output()
        .map_err(|e| format!("running cargo metadata: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo metadata in {} failed:\n{}",
            root.display(),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    #[derive(Deserialize)]
    struct Metadata {
        packages: Vec<Package>,
    }
    #[derive(Deserialize)]
    struct Package {
        name: String,
        manifest_path: std::path::PathBuf,
        dependencies: Vec<Dependency>,
        features: BTreeMap<String, Vec<String>>,
    }
    #[derive(Deserialize)]
    struct Dependency {
        name: String,
        /// `None` for a normal dependency, `"dev"` or `"build"` otherwise.
        kind: Option<String>,
    }
    let metadata: Metadata = serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("reading cargo metadata: {e}"))?;
    let mut members: Vec<Member> = metadata
        .packages
        .into_iter()
        .filter_map(|p| {
            Some(Member {
                dir: p.manifest_path.parent()?.to_path_buf(),
                name: p.name,
                default_features: p.features.contains_key(DEFAULT_FEATURES),
                dependencies: p
                    .dependencies
                    .into_iter()
                    .filter(|d| d.kind.is_none())
                    .map(|d| d.name)
                    .collect(),
            })
        })
        .collect();
    members.sort_by(|a, b| a.dir.cmp(&b.dir));
    Ok(members)
}

/// `cargo tree` from `roots`: one `name vVERSION (source)` line per package
/// reached through normal and build edges on any target.
fn cargo_tree(root: &Path, roots: &BTreeSet<String>) -> Result<String, String> {
    let mut command = cargo();
    command
        .args(["tree", "--locked", "-e", "normal,build", "--target", "all"])
        .args(["--prefix", "none", "--format", "{p}"])
        // It is read here, whatever the terminal or `CARGO_TERM_COLOR` asks for.
        .args(["--color", "never"])
        .args(["--features", &GAME_FEATURES.join(",")])
        .arg("--manifest-path")
        .arg(root.join("Cargo.toml"));
    for name in roots {
        command.arg("-p").arg(name);
    }
    let output = command
        .output()
        .map_err(|e| format!("running cargo tree: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo tree in {} failed:\n{}",
            root.display(),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    String::from_utf8(output.stdout).map_err(|e| format!("cargo tree output: {e}"))
}

/// The local packages (under `root`) and every package name in a
/// `cargo tree --format {p}` listing.
fn parse_tree(tree: &str, root: &Path) -> Result<(Vec<SdkPackage>, BTreeSet<String>), String> {
    let mut packages = Vec::new();
    let mut crates = BTreeSet::new();
    for line in tree.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let Some(package) = parse_tree_line(line) else {
            return Err(format!("unexpected cargo tree line: {line}"));
        };
        crates.insert(package.name.to_owned());
        let Some(source) = package.source else {
            continue; // a registry crate
        };
        if source.contains("://") {
            continue; // a git source
        }
        if !Path::new(source).is_absolute() {
            return Err(format!(
                "unexpected package source in cargo tree output: {line}"
            ));
        }
        let rel = strip_root(source, &root.to_string_lossy()).ok_or_else(|| {
                format!(
                    "package `{}` is at {source}, outside the engine checkout {}: an SDK must hold every local package",
                    package.name,
                    root.display()
                )
            })?;
        packages.push(SdkPackage {
            name: package.name.to_owned(),
            version: package.version.to_owned(),
            dir: rel,
            workspace: None,
            default_features: false,
        });
    }
    Ok((packages, crates))
}

struct TreeLine<'a> {
    name: &'a str,
    version: &'a str,
    source: Option<&'a str>,
}

/// `name vX.Y.Z`, then optionally ` (proc-macro)`, ` (source)` and ` (*)`
/// (Cargo prints the proc-macro marker before the source).
fn parse_tree_line(line: &str) -> Option<TreeLine<'_>> {
    const PROC_MACRO: &str = "(proc-macro)";
    let rest = line.strip_suffix(" (*)").unwrap_or(line);
    let (name, rest) = rest.split_once(' ')?;
    let (version, rest) = match rest.split_once(' ') {
        Some((version, rest)) => (version, Some(rest)),
        None => (rest, None),
    };
    let version = version.strip_prefix('v')?;
    let rest = rest.map(|r| {
        let r = r.strip_prefix(PROC_MACRO).unwrap_or(r).trim_start();
        r.strip_suffix(PROC_MACRO).unwrap_or(r).trim_end()
    });
    let source = match rest {
        None | Some("") => None,
        Some(rest) => Some(rest.strip_prefix('(')?.strip_suffix(')')?),
    };
    Some(TreeLine {
        name,
        version,
        source,
    })
}

/// `path` relative to `root`, forward slashes, or `None` when it is not
/// inside it. Windows paths compare ASCII-case-insensitively: Cargo and
/// `current_exe` can spell a drive letter or folder in different case.
pub(crate) fn strip_root(path: &str, root: &str) -> Option<String> {
    fn clean(path: &str) -> String {
        let path = path
            .strip_prefix(r"\\?\")
            .or_else(|| path.strip_prefix("//?/"))
            .unwrap_or(path);
        path.replace('\\', "/").trim_end_matches('/').to_owned()
    }
    let (path, root) = (clean(path), clean(root));
    if path.len() < root.len() || !path.is_char_boundary(root.len()) {
        return None;
    }
    let (head, rest) = path.split_at(root.len());
    let same = if cfg!(windows) {
        head.eq_ignore_ascii_case(&root)
    } else {
        head == root
    };
    (same && (rest.is_empty() || rest.starts_with('/')))
        .then(|| rest.trim_start_matches('/').to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tree_lines_parse_with_their_markers() {
        let line =
            parse_tree_line(r"pulsar_game v0.1.0 (D:\e\crates\core\pulsar_game) (*)").unwrap();
        assert_eq!(
            (line.name, line.version, line.source),
            (
                "pulsar_game",
                "0.1.0",
                Some(r"D:\e\crates\core\pulsar_game")
            )
        );
        let line = parse_tree_line("serde_derive v1.0.228 (proc-macro)").unwrap();
        assert_eq!((line.name, line.source), ("serde_derive", None));
        // Cargo puts the proc-macro marker before a local package's source.
        let line = parse_tree_line(
            r"engine_class_derive v0.1.0 (proc-macro) (D:\e\crates\core\engine_class_derive) (*)",
        )
        .unwrap();
        assert_eq!(line.source, Some(r"D:\e\crates\core\engine_class_derive"));
        let line = parse_tree_line(
            "wgpu v30.0.1 (https://github.com/x/wgpu?branch=helio%2Fv30.0.1#abc) (*)",
        )
        .unwrap();
        assert_eq!(line.version, "30.0.1");
        assert!(line.source.unwrap().starts_with("https://"));
        let line =
            parse_tree_line(r"m v0.1.0 (proc-macro) (C:\Program Files (x86)\e\m) (*)").unwrap();
        assert_eq!(line.source, Some(r"C:\Program Files (x86)\e\m"));
        let tree = "odd v0.1.0 (relative/path)\n";
        assert!(
            parse_tree(tree, Path::new("/e")).is_err(),
            "an unknown source shape is an error"
        );
    }

    #[test]
    fn local_packages_are_relative_to_the_root_and_outsiders_are_refused() {
        let root = if cfg!(windows) {
            Path::new(r"D:\Engine")
        } else {
            Path::new("/engine")
        };
        let inside = if cfg!(windows) {
            r"d:\engine\crates\core\pulsar_game"
        } else {
            "/engine/crates/core/pulsar_game"
        };
        let tree = format!("pulsar_game v0.1.0 ({inside})\nserde v1.0.0\n");
        let (packages, crates) = parse_tree(&tree, root).unwrap();
        assert_eq!(packages[0].dir, "crates/core/pulsar_game");
        assert!(crates.contains("serde"));

        let outside = if cfg!(windows) {
            r"D:\EngineOther\x"
        } else {
            "/engineother/x"
        };
        let tree = format!("x v0.1.0 ({outside})\n");
        assert!(parse_tree(&tree, root).is_err());
    }
}
