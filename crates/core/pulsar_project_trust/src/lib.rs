//! Which projects' own native code the user allowed on this machine: the
//! plugins in `extensions/` and the libraries in `native/`.
//!
//! The list is kept in the user's app data, outside every project, so a
//! project that is opened or cloned never allows itself. The editor writes it
//! (`pulsar_project::local_plugins::TrustStore`); a game reads it before it
//! loads a library of its project.

use std::path::{Path, PathBuf};

use engine_fs::providers::{FsProvider, LocalFsProvider};
use engine_fs::virtual_fs;
use serde::{Deserialize, Serialize};

/// The trust file, in the user's app data.
pub const TRUST_FILE: &str = "project_plugin_trust.json";

/// Projects remembered; the oldest is forgotten past it.
const TRUST_LIMIT: usize = 512;

/// What [`TRUST_FILE`] holds.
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
}

impl ProjectTrust {
    /// The user's.
    pub fn user() -> Self {
        Self::at(pulsar_install_layout::appdata_dir().join(TRUST_FILE))
    }

    /// One kept in `file`.
    pub fn at(file: PathBuf) -> Self {
        Self { file }
    }

    /// Whether the user allowed the native code of the project at
    /// `project_root`.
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

/// A local project's identity: its canonical folder. `None` for one that is
/// not on this disk.
fn key(project_root: &Path) -> Option<String> {
    if virtual_fs::is_cloud_path(project_root) {
        return None;
    }
    let canonical = LocalFsProvider::new().canonicalize(project_root).ok()?;
    Some(canonical.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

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
