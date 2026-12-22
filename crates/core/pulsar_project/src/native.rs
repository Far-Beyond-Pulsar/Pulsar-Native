//! What a successful `cargo build` of a project was made from, so that the next
//! build can tell it has nothing to do without starting Cargo.
//!
//! A [`Stamp`] is written after a build ([`record`]) and checked before the
//! next one ([`check`]). It holds the files of every local package the build
//! compiled and of the project's own code folders, everything Cargo's dep-info
//! and the build scripts name, the lockfiles and Cargo's configuration files,
//! the command, the environment the build reads, the toolchain, the editor
//! that generated the project and the files the build left.
//!
//! The rule is that a wrong answer may only ever be "build": anything that
//! differs, cannot be read, cannot be parsed, or changed while Cargo ran means
//! Cargo runs. Registry and git dependencies are pinned by the lockfiles and,
//! as Cargo does, taken to be immutable.
//!
//! A file is compared by size and modification time, and by content when only
//! the time moved; an output of the build by size and time alone.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use engine_fs::virtual_fs;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::hash::sha256_hex;
use crate::paths;

/// Bumped when a stamp of the previous format could be read as meaning less
/// than it has to.
const FORMAT: u32 = 1;

/// A file written this much before the snapshot may still be one written
/// during the build: file times come from a coarser clock than [`now_ns`].
const CLOCK_SLACK_NS: u64 = 100_000_000;

/// How deep a folder is walked: a link back to an ancestor ends here, and the
/// walk fails rather than leaving files out.
const MAX_DEPTH: u32 = 48;

/// Where the stamp of the build for `target` in `profile` is kept: one file
/// per pair, so what is kept is bounded.
pub fn stamp_path(project_root: &Path, target: &str, profile: &str) -> PathBuf {
    paths::join(project_root, paths::BUILD_DIR)
        .join("stamps")
        .join(format!("{target}-{profile}.json"))
}

/// What is asked of Cargo, by whom, in what environment.
#[derive(Clone, Debug, Default)]
pub struct Build {
    /// The command: subcommand, arguments and the variables it is given.
    pub command: String,
    /// `rustc -vV`.
    pub toolchain: String,
    /// The environment Cargo would get: the process's, under the command's.
    pub env: BTreeMap<String, String>,
    /// The programs that generate what is built (the editor, its plugin
    /// libraries), compared by size and time.
    pub tools: Vec<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Mode {
    /// Rust sources and manifests.
    Sources,
    /// Every file: a package with a build script, which may read any of them.
    All,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Root {
    dir: PathBuf,
    mode: Mode,
    /// Leave out Rust the engine writes beside the user's files (the Blueprint
    /// editor's, in `src/classes`), which the game's code does not take. One
    /// that is compiled all the same is in the dep-info.
    skip_generated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct FileState {
    size: u64,
    /// 0 when the filesystem does not say.
    modified_ns: u64,
    /// Empty for an output, which is not hashed.
    hash: String,
}

/// Path → what is there; `None` for nothing.
type Files = BTreeMap<String, Option<FileState>>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stamp {
    format: u32,
    command: String,
    toolchain: String,
    tools: Files,
    /// Variable → hash of its value (they may hold tokens); `None` for unset.
    env: BTreeMap<String, Option<String>>,
    roots: Vec<Root>,
    /// The files found under `roots`.
    walked: Files,
    /// The files named one by one.
    named: Files,
    outputs: Files,
    /// What the caller wants back with a build it may reuse.
    pub data: Value,
}

impl Stamp {
    /// The stamp at `path`, or `None` without a readable one of this format.
    pub fn read(path: &Path) -> Option<Self> {
        let bytes = virtual_fs::read_file(path).ok()?;
        serde_json::from_slice::<Self>(&bytes)
            .ok()
            .filter(|stamp| stamp.format == FORMAT)
    }

    pub fn write(&self, path: &Path) -> Result<(), String> {
        let json = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        crate::apply::write(path, &json).map_err(|e| e.to_string())
    }
}

/// The project's files as they were before Cargo ran.
#[derive(Debug)]
pub struct Snapshot {
    started_ns: u64,
    roots: Vec<Root>,
    walked: Files,
    named: Files,
}

/// Read the project's inputs before a build. `package` is the folder of the
/// manifest a platform made for Cargo, when it made one. `previous` saves
/// hashing what has not been touched.
pub fn snapshot(
    project_root: &Path,
    package: Option<&Path>,
    previous: Option<&Stamp>,
) -> Result<Snapshot, String> {
    let started_ns = now_ns();
    let mut roots = project_roots(project_root);
    if let Some(dir) = package {
        roots.push(Root {
            dir: dir.to_path_buf(),
            mode: Mode::Sources,
            skip_generated: false,
        });
    }
    let known = previous.map(|stamp| &stamp.walked);
    let walked = read_all(walk(&roots)?, known)?;
    let named = read_all(
        project_files(project_root)?,
        previous.map(|stamp| &stamp.named),
    )?;
    Ok(Snapshot {
        started_ns,
        roots,
        walked,
        named,
    })
}

/// The stamp of a build that succeeded. `workspace` is the folder of the
/// manifest Cargo built, `messages` what it printed with
/// `--message-format=json`. Refuses, saying why, when what was compiled cannot
/// be told for certain.
pub fn record(
    build: &Build,
    project_root: &Path,
    before: Snapshot,
    workspace: &Path,
    messages: &[Value],
    data: Value,
) -> Result<Stamp, String> {
    let products = Products::read(messages)?;
    let mut roots = before.roots.clone();
    let mut named: BTreeSet<PathBuf> = project_files(project_root)?.into_iter().collect();
    // Cargo writes this one while it builds.
    let lockfile = workspace.join("Cargo.lock");
    named.insert(lockfile.clone());
    let mut env_names = BTreeSet::new();

    for package in products.packages.values().filter(|package| package.local) {
        roots.push(Root {
            dir: package.dir.clone(),
            mode: if package.has_build_script {
                Mode::All
            } else {
                Mode::Sources
            },
            skip_generated: false,
        });
        // A workspace above the package says what it inherits.
        for dir in package.dir.ancestors() {
            named.insert(dir.join("Cargo.toml"));
        }
    }

    // What the build scripts ask to be rerun for, as written and as resolved:
    // one may name a file that is not there.
    let mut rerun = BTreeSet::new();
    for (package_id, out_dir) in &products.build_scripts {
        let package = products
            .packages
            .get(package_id)
            .ok_or_else(|| format!("no package for the build script of {package_id}"))?;
        let text = read_text(&build_script_output(out_dir)?)?;
        for line in text.lines() {
            let Some(directive) = line
                .strip_prefix("cargo::")
                .or_else(|| line.strip_prefix("cargo:"))
            else {
                continue;
            };
            if let Some(path) = directive.strip_prefix("rerun-if-changed=") {
                rerun.insert(path.to_owned());
                let path = package.dir.join(path);
                rerun.insert(normal(&path));
                if virtual_fs::is_dir(&path) {
                    roots.push(Root {
                        dir: path,
                        mode: Mode::All,
                        skip_generated: false,
                    });
                } else {
                    named.insert(path);
                }
            } else if let Some(name) = directive.strip_prefix("rerun-if-env-changed=") {
                env_names.insert(name.to_owned());
            }
        }
    }

    let mut linked = Vec::new();
    for artifact in &products.artifacts {
        let package = &products.packages[&artifact.package_id];
        let mut found = false;
        for candidate in dep_info_files(&artifact.files) {
            if !virtual_fs::is_file(&candidate) {
                continue;
            }
            found = true;
            let (files, names) = parse_dep_info(&read_text(&candidate)?);
            env_names.extend(names);
            // A registry or git package's sources are what the lockfile says.
            if !package.local {
                continue;
            }
            for file in files {
                let path = workspace.join(&file);
                if rerun.contains(&file) || rerun.contains(&normal(&path)) {
                    continue;
                }
                if !virtual_fs::is_file(&path) && !virtual_fs::is_dir(&path) {
                    return Err(format!(
                        "{}: named by {} and not there",
                        path.display(),
                        candidate.display()
                    ));
                }
                if virtual_fs::is_file(&path) {
                    named.insert(path);
                }
            }
        }
        if !found && package.local && !artifact.build_script {
            linked.push(artifact);
        }
    }
    // A shared library is put beside the program that links it, its dep-info
    // is not. The program's names the library's files; what else the library
    // read is in the one left where it was compiled.
    let folders = if linked.is_empty() {
        BTreeSet::new()
    } else {
        products.compile_folders()?
    };
    for artifact in linked {
        let mut found = false;
        for candidate in dep_info_files(&artifact.files) {
            for file in candidate
                .file_name()
                .into_iter()
                .flat_map(|name| folders.iter().map(move |folder| folder.join(name)))
            {
                if virtual_fs::is_file(&file) {
                    found = true;
                    env_names.extend(parse_dep_info(&read_text(&file)?).1);
                }
            }
        }
        if !found || !named.contains(&artifact.source) {
            return Err(format!(
                "Cargo left no dep-info for {}",
                artifact.package_id
            ));
        }
    }

    dedupe(&mut roots);
    let walked = read_all(walk(&roots)?, Some(&before.walked))?;
    let named = read_all(named.into_iter().collect(), Some(&before.named))?;

    // Nothing may have changed while Cargo ran: what it compiled would not be
    // what is recorded.
    let made_by_build = |path: &str| {
        products
            .out_dirs()
            .any(|dir| Path::new(path).starts_with(dir))
    };
    let lockfile = key(&lockfile);
    let changed_during = |now: &Files, then: &Files| -> Option<String> {
        for (path, state) in now {
            if *path == lockfile || made_by_build(path) {
                continue;
            }
            // A file can be found one way before the build and another after.
            let was = then
                .get(path)
                .or_else(|| before.walked.get(path))
                .or_else(|| before.named.get(path));
            let same = match was {
                Some(was) => same_content(was, state),
                None => state
                    .as_ref()
                    .is_none_or(|s| s.modified_ns + CLOCK_SLACK_NS < before.started_ns),
            };
            if !same {
                return Some(path.clone());
            }
        }
        then.keys()
            .find(|path| !now.contains_key(*path) && !made_by_build(path))
            .cloned()
    };
    if let Some(path) =
        changed_during(&walked, &before.walked).or_else(|| changed_during(&named, &before.named))
    {
        return Err(format!("{path} changed while Cargo ran"));
    }

    let outputs = output_states(products.outputs())?;
    if outputs.is_empty() {
        return Err("Cargo named no built file".into());
    }
    Ok(Stamp {
        format: FORMAT,
        command: build.command.clone(),
        toolchain: build.toolchain.clone(),
        tools: output_states(build.tools.iter().cloned())?,
        env: env_states(&build.env, &env_names),
        roots,
        walked,
        named,
        outputs,
        data,
    })
}

/// Whether `stamp`'s build is still what `build` would make. `Err` names the
/// first thing that differs.
pub fn check(build: &Build, project_root: &Path, stamp: &Stamp) -> Result<(), String> {
    if stamp.command != build.command {
        return Err("the build command or its variables changed".into());
    }
    if stamp.toolchain != build.toolchain {
        return Err("the Rust toolchain changed".into());
    }
    let tools = output_states(build.tools.iter().cloned())?;
    if let Some(path) = difference(&stamp.tools, &tools) {
        return Err(format!("the editor or a plugin library changed: {path}"));
    }
    let names: BTreeSet<String> = stamp.env.keys().cloned().collect();
    let env = env_states(&build.env, &names);
    if env != stamp.env {
        let name = env
            .keys()
            .chain(stamp.env.keys())
            .find(|name| env.get(*name) != stamp.env.get(*name));
        return Err(format!(
            "the environment variable {} changed",
            name.map_or("?", String::as_str)
        ));
    }
    let walked = read_all(walk(&stamp.roots)?, Some(&stamp.walked))?;
    if let Some(path) = difference(&stamp.walked, &walked) {
        return Err(format!("{path} changed"));
    }
    let mut named: BTreeSet<PathBuf> = stamp.named.keys().map(PathBuf::from).collect();
    named.extend(project_files(project_root)?);
    let named = read_all(named.into_iter().collect(), Some(&stamp.named))?;
    if let Some(path) = difference(&stamp.named, &named) {
        return Err(format!("{path} changed"));
    }
    let outputs = output_states(stamp.outputs.keys().map(PathBuf::from))?;
    if let Some(path) = difference(&stamp.outputs, &outputs) {
        return Err(format!("the built file {path} changed or is gone"));
    }
    Ok(())
}

fn now_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_nanos() as u64)
}

fn key(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// `path` with `.` and `..` folded away, without asking the filesystem.
fn normal(path: &Path) -> String {
    let mut folded = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                folded.pop();
            }
            part => folded.push(part),
        }
    }
    key(&folded)
}

/// The folders of a project that hold what a build reads, whether or not the
/// last build read them: a new file in one of them is a change.
fn project_roots(project_root: &Path) -> Vec<Root> {
    let root = |rel: &str, mode, skip_generated| Root {
        dir: paths::join(project_root, rel),
        mode,
        skip_generated,
    };
    vec![
        root(paths::SOURCE_DIR, Mode::Sources, true),
        root(paths::SCRIPTS_DIR, Mode::Sources, false),
        root(paths::BUILD_DIR, Mode::Sources, false),
        root(paths::SDK_DIR, Mode::Sources, false),
        // A platform's entry file kept in the project.
        root("platforms", Mode::Sources, false),
        // Settings the generated entry package is made from.
        root(".pulsar/project", Mode::All, false),
        root(".pulsar/plugin", Mode::All, false),
    ]
}

/// The files a build reads by name, present or not: one that appears counts.
fn project_files(project_root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files: Vec<PathBuf> = [
        paths::DESCRIPTOR,
        paths::ROOT_MANIFEST,
        paths::LOCKFILE,
        ".pulsar/content.key",
    ]
    .iter()
    .map(|rel| paths::join(project_root, rel))
    .collect();
    let mut configs = Vec::new();
    for dir in project_root.ancestors() {
        files.push(dir.join("rust-toolchain"));
        files.push(dir.join("rust-toolchain.toml"));
        configs.push(dir.join(".cargo").join("config"));
        configs.push(dir.join(".cargo").join("config.toml"));
    }
    let home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|home| PathBuf::from(home).join(".cargo"))
        });
    if let Some(home) = home {
        configs.push(home.join("config"));
        configs.push(home.join("config.toml"));
    }
    for config in &configs {
        if virtual_fs::is_file(config) {
            let includes = toml::from_str::<toml::Table>(&read_text(config)?)
                .map_err(|e| format!("{}: {e}", config.display()))?
                .contains_key("include");
            if includes {
                return Err(format!(
                    "{} includes other files, which are not followed",
                    config.display()
                ));
            }
        }
    }
    files.extend(configs);
    Ok(files)
}

/// One root per folder, the wider mode winning.
fn dedupe(roots: &mut Vec<Root>) {
    let mut kept: Vec<Root> = Vec::new();
    for root in roots.drain(..) {
        match kept.iter_mut().find(|held| held.dir == root.dir) {
            Some(held) => {
                if root.mode == Mode::All {
                    held.mode = Mode::All;
                }
                held.skip_generated &= root.skip_generated;
            }
            None => kept.push(root),
        }
    }
    *roots = kept;
}

/// The files under `roots`, without build output and dot entries.
fn walk(roots: &[Root]) -> Result<Vec<PathBuf>, String> {
    let mut found = BTreeSet::new();
    for root in roots {
        if !virtual_fs::is_dir(&root.dir) {
            continue;
        }
        let mut stack = vec![(root.dir.clone(), 0)];
        while let Some((dir, depth)) = stack.pop() {
            if depth > MAX_DEPTH {
                return Err(format!("{}: nested too deeply", dir.display()));
            }
            let entries =
                virtual_fs::list_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            for entry in entries {
                if entry.name.starts_with('.') {
                    continue;
                }
                let path = dir.join(&entry.name);
                if entry.is_dir || virtual_fs::is_dir(&path) {
                    if entry.name != "target" {
                        stack.push((path, depth + 1));
                    }
                    continue;
                }
                let wanted = match root.mode {
                    Mode::All => true,
                    Mode::Sources => {
                        entry.name == "Cargo.toml"
                            || (entry.name.ends_with(".rs")
                                && !(root.skip_generated
                                    && crate::generated::is_generated_source(&path)))
                    }
                };
                if wanted {
                    found.insert(path);
                }
            }
        }
    }
    Ok(found.into_iter().collect())
}

/// Size and time of the file at `path`; `None` when nothing is there.
fn stat(path: &Path) -> Result<Option<(u64, u64)>, String> {
    match virtual_fs::metadata(path) {
        Ok(meta) if meta.is_dir => Ok(None),
        Ok(meta) => Ok(Some((
            meta.size,
            meta.modified_ns.map_or(0, |ns| ns as u64),
        ))),
        Err(error) => match virtual_fs::exists(path) {
            Ok(false) => Ok(None),
            _ => Err(format!("{}: {error}", path.display())),
        },
    }
}

/// The state of each file, taking the hash from `known` for one whose size and
/// time are as they were.
fn read_all(paths: Vec<PathBuf>, known: Option<&Files>) -> Result<Files, String> {
    let mut files = Files::new();
    for path in paths {
        let name = key(&path);
        let state = match stat(&path)? {
            None => None,
            Some((size, modified_ns)) => {
                let hash = match known.and_then(|known| known.get(&name)) {
                    Some(Some(was))
                        if modified_ns != 0
                            && was.size == size
                            && was.modified_ns == modified_ns =>
                    {
                        was.hash.clone()
                    }
                    _ => sha256_hex(
                        &virtual_fs::read_file(&path)
                            .map_err(|e| format!("{}: {e}", path.display()))?,
                    ),
                };
                Some(FileState {
                    size,
                    modified_ns,
                    hash,
                })
            }
        };
        files.insert(name, state);
    }
    Ok(files)
}

/// The state of files compared by size and time: all have to be there.
fn output_states(paths: impl IntoIterator<Item = PathBuf>) -> Result<Files, String> {
    let mut files = Files::new();
    for path in paths {
        let (size, modified_ns) = stat(&path)?
            .filter(|(_, modified)| *modified != 0)
            .ok_or_else(|| format!("{} is not there", path.display()))?;
        files.insert(
            key(&path),
            Some(FileState {
                size,
                modified_ns,
                hash: String::new(),
            }),
        );
    }
    Ok(files)
}

fn same_content(a: &Option<FileState>, b: &Option<FileState>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) if a.hash.is_empty() => a == b,
        (Some(a), Some(b)) => a.size == b.size && a.hash == b.hash,
        _ => false,
    }
}

/// The first path that is not the same in both.
fn difference(was: &Files, now: &Files) -> Option<String> {
    was.iter()
        .find(|(path, state)| !now.get(*path).is_some_and(|s| same_content(state, s)))
        .map(|(path, _)| path.clone())
        .or_else(|| now.keys().find(|path| !was.contains_key(*path)).cloned())
}

/// Whether Cargo or a tool it runs may read the variable without saying so.
fn read_by_builds(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    // Read by the running game, not the build.
    if matches!(name.as_str(), "RUST_LOG" | "RUST_BACKTRACE") {
        return false;
    }
    let prefixed = [
        "CARGO",
        "RUST",
        "PKG_CONFIG",
        "CMAKE",
        "AWS_LC_SYS",
        "CFLAGS",
        "CXXFLAGS",
        "CPPFLAGS",
        "LDFLAGS",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix));
    let tool = ["CC", "CXX", "AR", "HOST_CC", "TARGET_CC", "LINK"]
        .iter()
        .any(|tool| {
            name.strip_prefix(tool)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('_'))
        });
    let other = matches!(
        name.as_str(),
        "INCLUDE" | "LIB" | "SDKROOT" | "MACOSX_DEPLOYMENT_TARGET" | "_CL_" | "CL"
    );
    prefixed || tool || other || name.ends_with("_LINKER")
}

fn env_states(
    env: &BTreeMap<String, String>,
    named: &BTreeSet<String>,
) -> BTreeMap<String, Option<String>> {
    env.keys()
        .filter(|name| read_by_builds(name))
        .chain(named)
        .map(|name| {
            let value = env.get(name).map(|value| sha256_hex(value.as_bytes()));
            (name.clone(), value)
        })
        .collect()
}

fn read_text(path: &Path) -> Result<String, String> {
    let bytes = virtual_fs::read_file(path).map_err(|e| format!("{}: {e}", path.display()))?;
    String::from_utf8(bytes).map_err(|_| format!("{}: not UTF-8", path.display()))
}

struct Package {
    dir: PathBuf,
    local: bool,
    has_build_script: bool,
}

struct Artifact {
    package_id: String,
    build_script: bool,
    /// The crate's root file.
    source: PathBuf,
    files: Vec<PathBuf>,
}

/// What a build's JSON messages say it made.
struct Products {
    packages: BTreeMap<String, Package>,
    artifacts: Vec<Artifact>,
    /// Package id and `OUT_DIR`.
    build_scripts: Vec<(String, PathBuf)>,
}

impl Products {
    fn read(messages: &[Value]) -> Result<Self, String> {
        let mut products = Self {
            packages: BTreeMap::new(),
            artifacts: Vec::new(),
            build_scripts: Vec::new(),
        };
        let text = |value: &Value, what: &str| {
            value
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("a Cargo message has no {what}"))
        };
        for message in messages {
            match message["reason"].as_str() {
                Some("compiler-artifact") => {
                    let package_id = text(&message["package_id"], "package_id")?;
                    let manifest = PathBuf::from(text(&message["manifest_path"], "manifest_path")?);
                    let dir = manifest
                        .parent()
                        .ok_or("a manifest path with no folder")?
                        .to_path_buf();
                    let build_script = message["target"]["kind"]
                        .as_array()
                        .is_some_and(|kinds| kinds.iter().any(|k| k == "custom-build"));
                    let package = products
                        .packages
                        .entry(package_id.clone())
                        .or_insert(Package {
                            dir,
                            local: package_id.starts_with("path+"),
                            has_build_script: false,
                        });
                    package.has_build_script |= build_script;
                    let files = message["filenames"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(PathBuf::from)
                        .collect();
                    products.artifacts.push(Artifact {
                        package_id,
                        build_script,
                        source: message["target"]["src_path"]
                            .as_str()
                            .unwrap_or_default()
                            .into(),
                        files,
                    });
                }
                Some("build-script-executed") => {
                    products.build_scripts.push((
                        text(&message["package_id"], "package_id")?,
                        PathBuf::from(text(&message["out_dir"], "out_dir")?),
                    ));
                }
                _ => {}
            }
        }
        if products.artifacts.is_empty() {
            return Err("Cargo named nothing it built".into());
        }
        Ok(products)
    }

    fn out_dirs(&self) -> impl Iterator<Item = &Path> {
        self.build_scripts.iter().map(|(_, dir)| dir.as_path())
    }

    /// The folders crates were compiled in: `deps`, or in Cargo's newer layout
    /// one `build/<package>/<hash>/out` each.
    fn compile_folders(&self) -> Result<BTreeSet<PathBuf>, String> {
        let mut folders = BTreeSet::new();
        let mut packages = BTreeSet::new();
        for file in self.artifacts.iter().flat_map(|artifact| &artifact.files) {
            let Some(folder) = file.parent() else {
                continue;
            };
            if folder.ends_with("deps") {
                folders.insert(folder.to_path_buf());
            } else if folder.ends_with("out") {
                packages.extend(folder.ancestors().nth(3));
            }
        }
        let list = |dir: &Path| {
            virtual_fs::list_dir(dir)
                .map(|entries| entries.into_iter().filter(|entry| entry.is_dir))
                .map_err(|e| format!("{}: {e}", dir.display()))
        };
        for build in packages {
            for package in list(build)? {
                let package = build.join(&package.name);
                folders.extend(list(&package)?.map(|hash| package.join(hash.name).join("out")));
            }
        }
        Ok(folders)
    }

    /// The programs and shared libraries, which a run or a package takes.
    fn outputs(&self) -> impl Iterator<Item = PathBuf> + '_ {
        self.artifacts
            .iter()
            .filter(|artifact| !artifact.build_script)
            .flat_map(|artifact| &artifact.files)
            .filter(|file| {
                !file
                    .extension()
                    .is_some_and(|ext| ext == "rlib" || ext == "rmeta")
            })
            .cloned()
    }
}

/// The file with what the build script of `out_dir` printed: `output` beside
/// that folder, or `run/stdout` in Cargo's newer layout of the build folder.
fn build_script_output(out_dir: &Path) -> Result<PathBuf, String> {
    let above = out_dir
        .parent()
        .ok_or_else(|| format!("{}: no folder above it", out_dir.display()))?;
    [above.join("run").join("stdout"), above.join("output")]
        .into_iter()
        .find(|file| virtual_fs::is_file(file))
        .ok_or_else(|| format!("{}: nothing its build script printed", above.display()))
}

/// Where the dep-info of an artifact's files would be: beside an uplifted
/// binary under its name, and in `deps/` without the `lib` prefix.
fn dep_info_files(files: &[PathBuf]) -> BTreeSet<PathBuf> {
    let mut candidates = BTreeSet::new();
    for file in files {
        candidates.insert(file.with_extension("d"));
        if let Some(stem) = file.file_stem().and_then(|s| s.to_str()) {
            if let Some(bare) = stem.strip_prefix("lib") {
                candidates.insert(file.with_file_name(format!("{bare}.d")));
            }
        }
    }
    candidates
}

/// The files a dep-info file names, and the variables it says were read.
fn parse_dep_info(text: &str) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut files = BTreeSet::new();
    let mut env = BTreeSet::new();
    for line in text.lines() {
        if let Some(read) = line.strip_prefix("# env-dep:") {
            let name = read.split_once('=').map_or(read, |(name, _)| name);
            env.insert(name.to_owned());
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        // `target: dep dep`; a drive letter's colon has no space after it.
        let Some((_, deps)) = line.split_once(": ") else {
            continue;
        };
        let mut current = String::new();
        let mut chars = deps.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\\' if chars.peek() == Some(&' ') => {
                    chars.next();
                    current.push(' ');
                }
                ' ' => {
                    if !current.is_empty() {
                        files.insert(std::mem::take(&mut current));
                    }
                }
                c => current.push(c),
            }
        }
        if !current.is_empty() {
            files.insert(current);
        }
    }
    (files, env)
}

#[cfg(test)]
mod tests;
