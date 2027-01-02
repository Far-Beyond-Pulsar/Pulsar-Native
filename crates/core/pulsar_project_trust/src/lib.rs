//! Which projects the user trusts on this machine. Two lists: the projects
//! they agreed to open in the editor ([`ProjectTrust::user_opening`]), and
//! those whose own native code they allowed ([`ProjectTrust::user`]): the
//! plugins in `extensions/` and the libraries in `native/`.
//!
//! A list is kept in the user's app data, outside every project, so a
//! project that is opened or cloned never allows itself. The editor writes it
//! (`pulsar_project::local_plugins::TrustStore`); a game reads it before it
//! loads a library of its project.

use std::path::{Path, PathBuf};

use engine_fs::providers::{FsProvider, LocalFsProvider};
use engine_fs::virtual_fs;
use serde::{Deserialize, Serialize};

/// The trust file, in the user's app data.
pub const TRUST_FILE: &str = "project_plugin_trust.json";

/// The file of the projects the user agreed to open, beside [`TRUST_FILE`].
pub const OPEN_TRUST_FILE: &str = "trusted_projects.json";

/// Projects remembered; the oldest is forgotten past it.
const TRUST_LIMIT: usize = 512;

/// What a trust file holds.
#[derive(Default, Serialize, Deserialize)]
pub struct TrustList {
    /// Project folders, canonical, oldest first.
    #[serde(default)]
    pub allowed: Vec<String>,
}

/// The list in one file.
#[derive(Clone, Debug)]
pub struct ProjectTrust {
    file: PathBuf,
    /// Whether a project that is on a server can be listed too.
    cloud: bool,
}

impl ProjectTrust {
    /// The user's.
    pub fn user() -> Self {
        Self::at(pulsar_install_layout::appdata_dir().join(TRUST_FILE))
    }

    /// One kept in `file`.
    pub fn at(file: PathBuf) -> Self {
        Self { file, cloud: false }
    }

    /// The projects the user agreed to open.
    pub fn user_opening() -> Self {
        Self::opening_at(pulsar_install_layout::appdata_dir().join(OPEN_TRUST_FILE))
    }

    /// A list of projects to open, kept in `file`: unlike [`Self::at`], it
    /// also lists cloud projects, by their address.
    pub fn opening_at(file: PathBuf) -> Self {
        Self { file, cloud: true }
    }

    /// Whether the project at `project_root` is on the list.
    pub fn allows(&self, project_root: &Path) -> bool {
        self.key(project_root)
            .is_some_and(|key| self.read().allowed.contains(&key))
    }

    pub fn allow(&self, project_root: &Path) -> Result<(), String> {
        let key = self
            .key(project_root)
            .ok_or_else(|| format!("{} is not a local folder", project_root.display()))?;
        let mut list = self.read();
        list.allowed.retain(|allowed| *allowed != key);
        list.allowed.push(key);
        let excess = list.allowed.len().saturating_sub(TRUST_LIMIT);
        list.allowed.drain(..excess);
        self.write(&list)
    }

    pub fn revoke(&self, project_root: &Path) -> Result<(), String> {
        let Some(key) = self.key(project_root) else {
            return Ok(());
        };
        let mut list = self.read();
        list.allowed.retain(|allowed| *allowed != key);
        self.write(&list)
    }

    /// A project's identity: its canonical folder, or a cloud project's
    /// address if this list takes those.
    fn key(&self, project_root: &Path) -> Option<String> {
        if virtual_fs::is_cloud_path(project_root) {
            return self
                .cloud
                .then(|| project_root.to_string_lossy().into_owned());
        }
        let canonical = LocalFsProvider::new().canonicalize(project_root).ok()?;
        Some(canonical.to_string_lossy().into_owned())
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
            .map_err(|error| format!("{}: {error:#}", self.file.display()))?;
        announce_changes();
        Ok(())
    }
}

static CHANGED: pulsar_plugins::Listeners = pulsar_plugins::Listeners::new();

/// Tell [`subscribe_changes`] that what this user allows changed: for a list
/// kept beside this one, such as the downloaded packages'.
pub fn announce_changes() {
    CHANGED.announce();
}

/// Call `listener` after this process changed what the user allows, until the
/// returned subscription drops. Another process's writes are not told.
#[must_use = "the listener is removed when the subscription drops"]
pub fn subscribe_changes(listener: impl Fn() + Send + 'static) -> pulsar_plugins::Subscription {
    CHANGED.subscribe(listener)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowing_and_revoking_a_project_are_announced() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static TOLD: AtomicUsize = AtomicUsize::new(0);
        let dir = tempfile::tempdir().unwrap();
        let trust = ProjectTrust::at(dir.path().join(TRUST_FILE));
        let _subscription = subscribe_changes(|| {
            TOLD.fetch_add(1, Ordering::Relaxed);
        });
        trust.allow(dir.path()).unwrap();
        let allowed = TOLD.load(Ordering::Relaxed);
        assert!(allowed >= 1);
        trust.revoke(dir.path()).unwrap();
        assert!(TOLD.load(Ordering::Relaxed) > allowed);
    }

    #[test]
    fn only_the_list_of_projects_to_open_takes_cloud_ones() {
        let dir = tempfile::tempdir().unwrap();
        let cloud = Path::new("cloud+pulsar://example.invalid/workspace/project");
        let native = ProjectTrust::at(dir.path().join(TRUST_FILE));
        assert!(native.allow(cloud).is_err() && !native.allows(cloud));
        let opening = ProjectTrust::opening_at(dir.path().join(OPEN_TRUST_FILE));
        assert!(!opening.allows(cloud));
        opening.allow(cloud).unwrap();
        assert!(opening.allows(cloud));
    }

    #[test]
    fn a_project_is_allowed_by_the_user_alone() {
        let dir = tempfile::tempdir().unwrap();
        let (mine, other) = (dir.path().join("mine"), dir.path().join("other"));
        for project in [&mine, &other] {
            virtual_fs::create_dir_all(project).unwrap();
        }
        let trust = ProjectTrust::at(dir.path().join("data").join(TRUST_FILE));
        assert!(!trust.allows(&mine));
        trust.allow(&mine).unwrap();
        assert!(trust.allows(&mine) && !trust.allows(&other));
        assert!(trust.allows(&other.join("../mine")), "the same folder");
        // What a project brings itself says nothing.
        let own = ProjectTrust::at(other.join(TRUST_FILE));
        own.allow(&other).unwrap();
        assert!(!trust.allows(&other));
        trust.revoke(&mine).unwrap();
        assert!(!trust.allows(&mine));
        assert!(!trust.allows(&dir.path().join("nowhere")));
        virtual_fs::write_file(&dir.path().join("data").join(TRUST_FILE), b"{").unwrap();
        assert!(!trust.allows(&mine), "a damaged file allows nothing");
    }
}
