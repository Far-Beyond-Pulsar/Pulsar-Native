//! Where a running game's content comes from.
//!
//! [`ContentRoot::discover`] decides at startup, from the executable's
//! location (never from a path baked in at compile time):
//!
//! 1. `PULSAR_CONTENT_DIR` (env): that directory, as shipped content.
//! 2. `PULSAR_PROJECT_ROOT` (env): that project, as loose dev files.
//! 3. `<exe dir>/Content` holding cooked content (a pak set, or a loose
//!    cook with `Pulsar/class_index.json`): a **packaged** game.
//! 4. The nearest ancestor of the executable that is a project (has a
//!    `Pulsar/` or `.pulsar/` directory): a **dev** build run from its
//!    project's `target/` (`cargo run`).
//! 5. The working directory, if it is a project.
//!
//! Play-in-Editor does not discover: the editor passes the project root
//! ([`ContentRoot::project`]).
//!
//! Every content path is `root.join(<content-relative path>)`. With a pak,
//! [`install`](ContentRoot::install) routes `engine_fs::virtual_fs` reads
//! under the root to the pak ([`ContentFsProvider`](crate::ContentFsProvider)),
//! so loaders that take paths (levels, classes, modules, settings) read
//! from it unchanged.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use engine_fs::virtual_fs;
use parking_lot::RwLock;

use crate::pak::{installed_content_key, PakSet, TOC_FILE_NAME};
use crate::settings::{ProjectSettings, PROJECT_SETTINGS_FILE};

/// The content directory next to a packaged game's executable.
pub const CONTENT_DIR_NAME: &str = "Content";
/// Environment override: use this directory as shipped content.
pub const CONTENT_DIR_ENV: &str = "PULSAR_CONTENT_DIR";
/// Environment override: use this project root (loose dev files).
pub const PROJECT_ROOT_ENV: &str = "PULSAR_PROJECT_ROOT";
/// Set in a game that Build & Run started: its author plays it, though its
/// content is packaged as a player's is (see [`is_shipped`]).
pub const EDITOR_RUN_ENV: &str = "PULSAR_EDITOR_RUN";
/// Environment override: where a pak's assets are unpacked for loaders
/// that only read files (see [`ContentRoot::asset_root`]).
pub const ASSET_CACHE_ENV: &str = "PULSAR_ASSET_CACHE";

/// Why no content could be found at startup.
#[derive(Debug, thiserror::Error)]
pub enum RootError {
    /// `PULSAR_CONTENT_DIR` names a directory that is not usable content.
    #[error("PULSAR_CONTENT_DIR: {0}")]
    ContentDirEnv(io::Error),
    #[error("cannot locate the executable: {0}")]
    NoExecutable(io::Error),
    #[error("{0}")]
    Packaged(io::Error),
    #[error(
        "no game content found: expected {} next to the executable, or a project around it \
         (set PULSAR_CONTENT_DIR or PULSAR_PROJECT_ROOT to override)",
        content.display()
    )]
    NotFound { content: PathBuf },
}

#[derive(Clone, Debug)]
enum Source {
    /// A project directory (editor, Play-in-Editor, `cargo run`).
    Project,
    /// Cooked content: from its pak set when present, else loose files.
    Packaged { pak: Option<Arc<PakSet>> },
}

/// A game's content: a directory, and maybe a pak inside it.
#[derive(Clone, Debug)]
pub struct ContentRoot {
    root: PathBuf,
    source: Source,
}

impl ContentRoot {
    /// A project's own files, loose (dev builds).
    pub fn project(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            source: Source::Project,
        }
    }

    /// Cooked content in `dir`: its pak set when there is one (opened with
    /// the key the game installed, [`crate::install_content_key`]), loose
    /// files otherwise.
    pub fn packaged(dir: impl Into<PathBuf>) -> io::Result<Self> {
        let root = dir.into();
        let pak = if PakSet::exists_in(&root) {
            let key = installed_content_key().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!(
                        "{} holds a pak set, but this binary has no content key to open it",
                        root.display()
                    ),
                )
            })?;
            Some(Arc::new(PakSet::open(&root, key).map_err(io::Error::from)?))
        } else if virtual_fs::is_file(&root.join(crate::CLASS_INDEX_FILE))
            || virtual_fs::is_file(&root.join(PROJECT_SETTINGS_FILE))
        {
            None
        } else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!(
                    "{} holds no cooked content ({TOC_FILE_NAME} or loose files)",
                    root.display()
                ),
            ));
        };
        Ok(Self {
            root,
            source: Source::Packaged { pak },
        })
    }

    /// Open `dir` as whatever it is: cooked content, or a project.
    pub fn open(dir: impl Into<PathBuf>) -> io::Result<Self> {
        let dir = dir.into();
        if is_cooked(&dir) {
            Self::packaged(dir)
        } else if virtual_fs::is_dir(&dir) {
            Ok(Self::project(dir))
        } else {
            Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("{} does not exist", dir.display()),
            ))
        }
    }

    /// Find this process's content. See the module doc for the order.
    pub fn discover() -> Result<Self, RootError> {
        if let Some(dir) = std::env::var_os(CONTENT_DIR_ENV).filter(|v| !v.is_empty()) {
            return Self::packaged(PathBuf::from(dir)).map_err(RootError::ContentDirEnv);
        }
        if let Some(dir) = std::env::var_os(PROJECT_ROOT_ENV).filter(|v| !v.is_empty()) {
            return Ok(Self::project(PathBuf::from(dir)));
        }
        let exe = std::env::current_exe().map_err(RootError::NoExecutable)?;
        let exe_dir = exe.parent().map(Path::to_path_buf).unwrap_or_default();
        Self::discover_from(&exe_dir, std::env::current_dir().ok().as_deref())
    }

    /// [`discover`](Self::discover) for an executable in `exe_dir`, without
    /// the environment overrides.
    pub fn discover_from(exe_dir: &Path, cwd: Option<&Path>) -> Result<Self, RootError> {
        let content = exe_dir.join(CONTENT_DIR_NAME);
        if is_cooked(&content) {
            return Self::packaged(content).map_err(RootError::Packaged);
        }
        if let Some(project) = exe_dir.ancestors().find(|dir| is_project_root(dir)) {
            return Ok(Self::project(project));
        }
        if let Some(cwd) = cwd.filter(|dir| is_project_root(dir)) {
            return Ok(Self::project(cwd));
        }
        Err(RootError::NotFound { content })
    }

    /// The content directory (packaged) or project root (dev).
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Whether this is cooked, shipped content.
    pub fn is_packaged(&self) -> bool {
        matches!(self.source, Source::Packaged { .. })
    }

    /// The pak, when content comes from one.
    pub fn pak(&self) -> Option<&Arc<PakSet>> {
        match &self.source {
            Source::Packaged { pak } => pak.as_ref(),
            Source::Project => None,
        }
    }

    /// The path content-relative `rel` has under the root. With a pak it
    /// may exist only virtually: read it through [`read`](Self::read) or
    /// `engine_fs::virtual_fs` after [`install`](Self::install).
    pub fn path(&self, rel: &str) -> PathBuf {
        match crate::normalize_rel(rel) {
            Some(rel) => self.root.join(rel),
            None => self.root.clone(),
        }
    }

    /// Content-relative form of `path`, when it is under the root.
    pub fn relative(&self, path: &Path) -> Option<String> {
        let rel = path.strip_prefix(&self.root).ok()?;
        crate::normalize_rel(&rel.to_string_lossy())
    }

    /// Read content-relative `rel`: from the pak when it has it, else the
    /// loose file.
    pub fn read(&self, rel: &str) -> io::Result<Vec<u8>> {
        if let Some(pak) = self.pak() {
            if pak.contains(rel) {
                return pak.read(rel).map_err(io::Error::from);
            }
        }
        virtual_fs::read_file(&self.path(rel)).map_err(io_error)
    }

    /// Whether content-relative `rel` exists (in the pak or loose).
    pub fn exists(&self, rel: &str) -> bool {
        self.pak().is_some_and(|pak| pak.contains(rel)) || virtual_fs::is_file(&self.path(rel))
    }

    /// `Pulsar/project.json`, or the defaults when it is missing or
    /// unreadable (with a warning).
    pub fn settings(&self) -> ProjectSettings {
        match self.read(PROJECT_SETTINGS_FILE) {
            Ok(bytes) => ProjectSettings::from_json(&bytes).unwrap_or_else(|error| {
                tracing::warn!("{error}; using default project settings");
                ProjectSettings::default()
            }),
            Err(_) => ProjectSettings::default(),
        }
    }

    /// Make this the process's content: [`current`] returns it and, for a
    /// pak, `engine_fs::virtual_fs` reads under the root come from it.
    pub fn install(&self) {
        // A packaged game serves the plugins' folders from the snapshot the
        // packager wrote into its content, not from the plugins.
        engine_fs::virtual_fs::serve_packaged_folders(
            self.is_packaged().then(|| self.root.clone()),
        );
        if let Some(pak) = self.pak() {
            #[cfg(not(target_arch = "wasm32"))]
            let content = crate::ContentFsProvider::new(self.root.clone(), Arc::clone(pak));
            // A browser has no disk: what the pak does not hold is in the
            // content the program fetched and installed before this.
            #[cfg(target_arch = "wasm32")]
            let content = crate::ContentFsProvider::over(
                self.root.clone(),
                Arc::clone(pak),
                engine_fs::virtual_fs::base_provider(),
            );
            engine_fs::virtual_fs::set_provider(Arc::new(content));
        }
        set_current(Some(self.clone()));
        tracing::info!(
            root = %self.root.display(),
            packaged = self.is_packaged(),
            pak = self.pak().is_some(),
            "Game content"
        );
    }

    /// A real directory where `assets/...` files (and the project settings,
    /// [`crate::ENGINE_SETTINGS_DIR`]) exist on disk, for loaders
    /// that only open files by path (Helio's mesh loader). Loose content
    /// and projects: the root itself. A pak: its `assets/` entries,
    /// unpacked once into a cache directory keyed by the pak's contents:
    /// `PULSAR_ASSET_CACHE`, else on Linux the user's cache directory, which
    /// keeps the last few games', and elsewhere the system temp directory.
    ///
    /// Stopgap until those loaders read through the content root: they
    /// then read the pak directly and nothing is unpacked.
    pub fn asset_root(&self) -> io::Result<PathBuf> {
        if let Some(base) = std::env::var_os(ASSET_CACHE_ENV).filter(|v| !v.is_empty()) {
            return self.asset_root_in(Path::new(&base));
        }
        let kept = cfg!(target_os = "linux")
            .then(|| user_cache(|name| std::env::var_os(name)))
            .flatten();
        match kept {
            // The temporary directory is emptied at a restart; this one is
            // not, so what it holds is limited here.
            Some(base) => {
                let dir = self.asset_root_in(&base)?;
                if let Err(error) = prune_cache(&base, &dir, KEPT_CONTENTS) {
                    tracing::warn!("Old unpacked assets were not removed: {error}");
                }
                Ok(dir)
            }
            None => self.asset_root_in(&std::env::temp_dir().join(shared_cache_name())),
        }
    }

    /// [`asset_root`](Self::asset_root) with an explicit cache directory.
    // std::fs allowed: unpacks into a cache directory on the real machine (the system temp
    // directory by default) for loaders that open files by OS path; not a project file
    #[expect(clippy::disallowed_methods)]
    pub fn asset_root_in(&self, base: &Path) -> io::Result<PathBuf> {
        let Some(pak) = self.pak() else {
            return Ok(self.root.clone());
        };
        let dir = base.join(format!("{:032x}", pak.content_id()));
        let complete = dir.join(".complete");
        if complete.is_file() {
            return Ok(dir);
        }
        let mut unpacked = 0usize;
        // The project's saved settings are files the settings store opens too,
        // the id table is what the file index resolves asset ids from, and the
        // texture loader opens the settings of single textures.
        let wanted = |path: &str| {
            path.starts_with("assets/")
                || path == engine_fs::ASSET_ID_MANIFEST
                || path == crate::TEXTURE_OVERRIDES_FILE
                || path
                    .strip_prefix(crate::ENGINE_SETTINGS_DIR)
                    .is_some_and(|rest| rest.starts_with('/'))
        };
        let entries = pak.entries();
        let files: Vec<_> = entries.iter().filter(|(path, _)| wanted(path)).collect();
        let total: u64 = files.iter().map(|(_, entry)| entry.len).sum();
        // This can take minutes, with nothing else happening: say so.
        tracing::info!(
            files = files.len(),
            mib = total >> 20,
            dir = %dir.display(),
            "Unpacking pak assets"
        );
        let (mut written, mut reported) = (0u64, 0);
        for (path, entry) in files {
            let out = dir.join(path);
            if let Some(parent) = out.parent() {
                std::fs::create_dir_all(parent)?;
            }
            write_whole(&out, &pak.read(path).map_err(io::Error::from)?)?;
            unpacked += 1;
            written += entry.len;
            let tenth = written * 10 / total.max(1);
            if tenth > reported {
                reported = tenth;
                tracing::info!("Unpacking pak assets: {}0%", tenth);
            }
        }
        std::fs::create_dir_all(&dir)?;
        std::fs::write(&complete, b"")?;
        tracing::info!(dir = %dir.display(), files = unpacked, "Unpacked pak assets for file-based loaders");
        Ok(dir)
    }

    /// Delete what other content unpacked into `base`, so that an updated game
    /// does not keep a copy of its assets for every build it has run. Only for
    /// a cache that is one game's alone: a shared one holds other games'.
    // std::fs allowed: the same real cache directory `asset_root_in` writes
    #[expect(clippy::disallowed_methods)]
    pub fn remove_other_assets(&self, base: &Path) -> io::Result<()> {
        let current = self.pak().map(|pak| format!("{:032x}", pak.content_id()));
        let entries = match std::fs::read_dir(base) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        for entry in entries {
            let entry = entry?;
            if entry.file_name().to_str() == current.as_deref() {
                continue;
            }
            tracing::info!(dir = %entry.path().display(), "Removing assets unpacked from earlier content");
            if entry.file_type()?.is_dir() {
                std::fs::remove_dir_all(entry.path())?;
            } else {
                std::fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }
}

/// How many games' (or builds') unpacked assets the user's cache keeps.
const KEPT_CONTENTS: usize = 4;

/// The user's cache directory on Linux, as the XDG base directories say.
/// `None` without a home, as some services run.
fn user_cache(set: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    let folder = |name: &str| {
        set(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    folder("XDG_CACHE_HOME")
        .or_else(|| folder("HOME").map(|home| home.join(".cache")))
        .map(|cache| cache.join("pulsar-asset-cache"))
}

/// Delete all but `kept` of the unpacked contents under `base`, the ones used
/// longest ago first, never `current`. One still being unpacked, which has no
/// `.complete` yet, goes only after a day.
// std::fs allowed: the same real cache directory `asset_root_in` writes
#[expect(clippy::disallowed_methods)]
fn prune_cache(base: &Path, current: &Path, kept: usize) -> io::Result<()> {
    // A use of `current`: its mark is written again.
    std::fs::write(current.join(".complete"), b"")?;
    let day = std::time::Duration::from_secs(24 * 60 * 60);
    let mut used = Vec::new();
    for entry in std::fs::read_dir(base)? {
        let path = entry?.path();
        let ours = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.len() == 32 && name.chars().all(|c| c.is_ascii_hexdigit()));
        if !ours || path == current {
            continue;
        }
        match std::fs::metadata(path.join(".complete")).and_then(|mark| mark.modified()) {
            Ok(when) => used.push((when, path)),
            Err(_) => {
                let old = std::fs::metadata(&path)
                    .and_then(|meta| meta.modified())
                    .is_ok_and(|when| when.elapsed().is_ok_and(|age| age > day));
                if old {
                    std::fs::remove_dir_all(&path)?;
                }
            }
        }
    }
    used.sort_by_key(|(when, _)| std::cmp::Reverse(*when));
    for (_, path) in used.into_iter().skip(kept.saturating_sub(1)) {
        tracing::info!(dir = %path.display(), "Removing assets unpacked for content not used lately");
        std::fs::remove_dir_all(path)?;
    }
    Ok(())
}

/// The default asset cache's folder name in the temporary directory.
fn shared_cache_name() -> String {
    let user = std::env::var("USER").ok();
    cache_name(
        cfg!(target_os = "linux")
            .then_some(user.as_deref())
            .flatten(),
    )
}

/// Linux's temporary directory is every user's: the folder one user makes
/// there is closed to the others, so each has one of their own.
fn cache_name(user: Option<&str>) -> String {
    let user: String = user
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    if user.is_empty() {
        "pulsar-asset-cache".to_owned()
    } else {
        format!("pulsar-asset-cache-{user}")
    }
}

/// Whether `dir` holds cooked content.
pub fn is_cooked(dir: &Path) -> bool {
    PakSet::exists_in(dir) || virtual_fs::is_file(&dir.join(crate::CLASS_INDEX_FILE))
}

/// Whether `dir` is a Pulsar project root: it holds the project file
/// (`Pulsar.toml`, `pulsar_plugins::PROJECT_FILE`), as opening a project
/// requires, and is not cooked content. A folder that merely has a `Pulsar`
/// or `.pulsar` child is not one: the engine's own per-user folder
/// (`%LOCALAPPDATA%\Pulsar`) has one, and a game started anywhere under it
/// must not take the user's home for a project.
pub fn is_project_root(dir: &Path) -> bool {
    virtual_fs::is_file(&dir.join(pulsar_plugins::PROJECT_FILE)) && !is_cooked(dir)
}

/// A `virtual_fs` error as an `io::Error`, keeping the kind (`NotFound`) when
/// the provider reported one.
fn io_error(error: anyhow::Error) -> io::Error {
    error
        .downcast::<io::Error>()
        .unwrap_or_else(|other| io::Error::other(other.to_string()))
}

static CURRENT: RwLock<Option<ContentRoot>> = RwLock::new(None);

/// The process's content, once [`ContentRoot::install`]ed.
pub fn current() -> Option<ContentRoot> {
    CURRENT.read().clone()
}

/// Whether this is the game as its players get it: packaged, and not started by
/// the editor. What only its author wants to see is not for them.
pub fn is_shipped() -> bool {
    let from_editor = std::env::var_os(EDITOR_RUN_ENV).is_some_and(|value| !value.is_empty());
    !from_editor && current().is_some_and(|content| content.is_packaged())
}

/// Replace (or clear) the process's content without touching the virtual
/// filesystem.
pub fn set_current(root: Option<ContentRoot>) {
    *CURRENT.write() = root;
}

/// Write then rename, so that a concurrent reader never sees half a file.
/// Several processes may unpack the same content at once (the servers of a
/// world's zones), so each writes under a name of its own.
// std::fs allowed: the same real cache directory `asset_root_in` writes
#[expect(clippy::disallowed_methods)]
fn write_whole(out: &Path, bytes: &[u8]) -> io::Result<()> {
    static WRITES: AtomicU64 = AtomicU64::new(0);
    let mut name = out.file_name().unwrap_or_default().to_owned();
    let write = WRITES.fetch_add(1, Ordering::Relaxed);
    name.push(format!(".{}.{write}.unpacking", std::process::id()));
    let tmp = out.with_file_name(name);
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, out).or_else(|error| {
        // Another process may have put the same file there and have it open,
        // which not every system lets a rename replace.
        let _ = std::fs::remove_file(&tmp);
        if out.is_file() {
            Ok(())
        } else {
            Err(error)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pak::{install_content_key, write_pak_set, ContentKey, PackSettings};

    /// Pack `files` into `dir` under the key these tests install.
    fn pack(dir: &Path, files: &[(&str, &[u8])]) {
        let key = ContentKey([9; 32]);
        install_content_key(key);
        let files = files
            .iter()
            .map(|(path, bytes)| ((*path).to_owned(), bytes.to_vec()))
            .collect();
        write_pak_set(dir, &files, key, PackSettings::DEV, &mut |_| {}, &|| false).unwrap();
    }

    #[test]
    fn content_unpacked_by_several_at_once_is_whole_for_each() {
        let tmp = tempfile::tempdir().unwrap();
        let content = tmp.path().join("Content");
        let names: Vec<String> = (0..200).map(|i| format!("assets/{i}.bin")).collect();
        let files: Vec<(&str, &[u8])> = names
            .iter()
            .map(|name| (name.as_str(), name.as_bytes()))
            .collect();
        pack(&content, &files);
        let root = ContentRoot::open(&content).unwrap();
        // Each round unpacks anew: the writes only meet some of the time.
        for round in 0..20 {
            let cache = tmp.path().join(format!("cache{round}"));
            std::thread::scope(|scope| {
                let unpack = || root.asset_root_in(&cache);
                let all: Vec<_> = (0..8).map(|_| scope.spawn(unpack)).collect();
                for one in all {
                    let dir = one.join().unwrap().expect("unpacks");
                    for name in &names {
                        assert_eq!(std::fs::read(dir.join(name)).unwrap(), name.as_bytes());
                    }
                }
            });
        }
    }

    #[test]
    fn discovery_prefers_content_next_to_the_exe_then_a_project_around_it() {
        let tmp = tempfile::tempdir().unwrap();
        // A dev build: <project>/target/debug/game.
        let project = tmp.path().join("proj");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join(pulsar_plugins::PROJECT_FILE), "").unwrap();
        // Folders named like the engine's (its per-user `Pulsar` folder, a
        // project's `.pulsar` cache) do not make a project.
        std::fs::create_dir_all(tmp.path().join("Pulsar")).unwrap();
        std::fs::create_dir_all(tmp.path().join(".pulsar")).unwrap();
        let exe_dir = project.join("target").join("debug");
        std::fs::create_dir_all(&exe_dir).unwrap();
        let found = ContentRoot::discover_from(&exe_dir, None).unwrap();
        assert!(!found.is_packaged());
        assert_eq!(found.root(), project);

        // A packaged game: a pak set in <dir>/Content next to the exe.
        let shipped = tmp.path().join("shipped");
        pack(
            &shipped.join(CONTENT_DIR_NAME),
            &[
                (
                    PROJECT_SETTINGS_FILE,
                    br#"{"startup_level":"scenes/a.level"}"#,
                ),
                ("assets/meshes/a.mesh", b"mesh"),
            ],
        );
        let found = ContentRoot::discover_from(&shipped, Some(&project)).unwrap();
        assert!(found.is_packaged());
        assert!(found.pak().is_some());
        assert_eq!(
            found.settings().startup_level.as_deref(),
            Some("scenes/a.level")
        );
        assert!(found.exists("assets/meshes/a.mesh"));
        assert_eq!(found.read("assets/meshes/a.mesh").unwrap(), b"mesh");

        // Nothing around: the working directory, then an error.
        let lost = tmp.path().join("lost");
        std::fs::create_dir_all(&lost).unwrap();
        assert_eq!(
            ContentRoot::discover_from(&lost, Some(&project))
                .unwrap()
                .root(),
            project
        );
        assert!(ContentRoot::discover_from(&lost, None).is_err());
    }

    #[test]
    fn users_sharing_a_temporary_directory_have_their_own_cache() {
        assert_eq!(cache_name(None), "pulsar-asset-cache");
        assert_eq!(cache_name(Some("ann")), "pulsar-asset-cache-ann");
        assert_eq!(cache_name(Some("a/../b")), "pulsar-asset-cache-a..b");
        assert_ne!(cache_name(Some("ann")), cache_name(Some("bo")));
    }

    #[test]
    fn the_users_cache_follows_the_xdg_directories() {
        let set = |pairs: &'static [(&str, &str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| std::ffi::OsString::from(value))
            }
        };
        // Absolute on every system these tests run on.
        let base = if cfg!(windows) { r"C:\h" } else { "/h" };
        let home = move |name: &str| (name == "HOME").then(|| base.into());
        assert_eq!(
            user_cache(home),
            Some(Path::new(base).join(".cache").join("pulsar-asset-cache"))
        );
        assert_eq!(user_cache(set(&[("HOME", "relative")])), None);
    }

    #[test]
    fn only_the_last_used_contents_are_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let names: Vec<String> = (0..4).map(|n| format!("{n:032x}")).collect();
        for (age, name) in names.iter().enumerate() {
            let dir = tmp.path().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            let mark = std::fs::File::create(dir.join(".complete")).unwrap();
            let used = std::time::SystemTime::now()
                - std::time::Duration::from_secs(1000 * (4 - age as u64));
            mark.set_modified(used).unwrap();
        }
        std::fs::create_dir_all(tmp.path().join("unrelated")).unwrap();
        // The oldest is the one in use now.
        prune_cache(tmp.path(), &tmp.path().join(&names[0]), 2).unwrap();
        let left = |name: &str| tmp.path().join(name).exists();
        assert!(left(&names[0]) && left(&names[3]) && left("unrelated"));
        assert!(!left(&names[1]) && !left(&names[2]));
    }

    #[test]
    fn assets_unpacked_from_earlier_content_are_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let content = tmp.path().join(CONTENT_DIR_NAME);
        pack(&content, &[("assets/meshes/a.mesh", b"mesh")]);
        let root = ContentRoot::packaged(&content).unwrap();
        let cache = tmp.path().join("cache");
        root.remove_other_assets(&cache).unwrap();
        let current = root.asset_root_in(&cache).unwrap();
        std::fs::create_dir_all(cache.join("earlier/assets")).unwrap();

        root.remove_other_assets(&cache).unwrap();
        assert!(current.join("assets/meshes/a.mesh").is_file());
        assert!(!cache.join("earlier").exists());
    }

    /// #2458: the game resolves an asset id from the table in its pak, through
    /// the same file index the editor uses, with nothing recorded before.
    #[test]
    fn ids_of_packed_assets_resolve_where_the_assets_unpack() {
        let tmp = tempfile::tempdir().unwrap();
        let content = tmp.path().join(CONTENT_DIR_NAME);
        let id = "5f0c2a44-91c7-4a8e-9a53-2f4d6b1e8c10";
        let table = engine_fs::asset_id_manifest([("assets/a.widget", "widget", id)]);
        pack(
            &content,
            &[
                ("assets/a.widget", b"w"),
                (engine_fs::ASSET_ID_MANIFEST, &table),
            ],
        );
        let root = ContentRoot::packaged(&content).unwrap();
        let assets = root.asset_root_in(&tmp.path().join("cache")).unwrap();

        let index = engine_fs::open_project_file_index(&assets)
            .unwrap()
            .unwrap();
        let found = index.path_for_asset_id_kind("widget", id).unwrap().unwrap();
        assert!(found.ends_with("assets/a.widget"), "{}", found.display());
    }

    #[test]
    fn pak_assets_unpack_once_for_file_loaders() {
        let tmp = tempfile::tempdir().unwrap();
        let content = tmp.path().join(CONTENT_DIR_NAME);
        pack(
            &content,
            &[
                ("assets/meshes/a.mesh", b"mesh"),
                (".pulsar/project/voxels.toml", b"sky_rays = 8"),
                (".pulsar/projects.toml", b"not a setting"),
                ("scenes/a.level", b"{}"),
            ],
        );
        let root = ContentRoot::packaged(&content).unwrap();

        let assets = root.asset_root_in(&tmp.path().join("cache")).unwrap();
        // Unpacked once: a second call finds the cache complete.
        assert_eq!(
            root.asset_root_in(&tmp.path().join("cache")).unwrap(),
            assets
        );
        assert!(assets.starts_with(tmp.path().join("cache")));
        assert_eq!(
            std::fs::read(assets.join("assets/meshes/a.mesh")).unwrap(),
            b"mesh"
        );
        // The saved project settings are unpacked too: the settings store
        // opens files.
        assert_eq!(
            std::fs::read(assets.join(".pulsar/project/voxels.toml")).unwrap(),
            b"sky_rays = 8"
        );
        assert!(!assets.join(".pulsar/projects.toml").exists());
        assert!(
            !assets.join("scenes/a.level").exists(),
            "only assets and settings are unpacked"
        );

        // Loose content is its own asset root.
        let loose = ContentRoot::project(tmp.path());
        assert_eq!(loose.asset_root().unwrap(), tmp.path());
    }
}
