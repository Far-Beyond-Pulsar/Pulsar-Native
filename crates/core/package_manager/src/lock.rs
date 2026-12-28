//! `Pulsar.lock`: everything the project's list brings in. Committed, so a
//! clone or a build machine gets the same files. It is read as untrusted as a
//! package: a cloned project brings its own.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::id::{check_folder, check_local_path, check_package_id, is_commit, GitHubRepo};
use crate::manifest::version;
use crate::snapshot::join;
use crate::store;
use crate::{refused, Result};

pub const LOCK_FILE: &str = "Pulsar.lock";
const FORMAT: u32 = 1;

const HEADER: &str = "# What the packages of Pulsar.toml bring in. Written by Pulsar; commit it.\n# If a merge conflicts here, take either side and run `pulsar restore`.\n";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockedPackage {
    pub id: String,
    pub version: String,
    /// Empty, like `commit` and `sha256`, for a `path` package.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub github: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// A package whose files are this folder of the project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub commit: String,
    /// Of its files.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sha256: String,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<String>,
    /// The crates from outside the engine that its plugins compiled when a
    /// person last allowed them in this project, as `name version source
    /// checksum`: the versions every other machine takes too. It allows
    /// nothing by itself.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub crates: BTreeSet<String>,
}

impl LockedPackage {
    /// The entry of a `path` package.
    pub(crate) fn local(id: String, version: String, path: String, requires: Vec<String>) -> Self {
        Self {
            id,
            version,
            github: String::new(),
            folder: None,
            path: Some(path),
            commit: String::new(),
            sha256: String::new(),
            bytes: 0,
            requires,
            crates: BTreeSet::new(),
        }
    }

    /// Where its files are in `project`.
    pub(crate) fn dir(&self, project: &Path) -> PathBuf {
        match &self.path {
            Some(path) => join(project, path),
            None => store::root(project).join(self.folder_name()),
        }
    }

    /// The folder of the files of a package from GitHub below the store. Every
    /// part was checked.
    pub(crate) fn folder_name(&self) -> String {
        format!("{}-{}", self.id, &self.commit[..12])
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lock {
    format: u32,
    #[serde(default, rename = "package", skip_serializing_if = "Vec::is_empty")]
    pub packages: Vec<LockedPackage>,
}

/// Whether `line` is `name version source`, with a checksum when the source is
/// a registry.
fn is_locked_crate(line: &str) -> bool {
    let parts: Vec<&str> = line.split(' ').collect();
    let (name, version, source, checksum) = match parts.as_slice() {
        [name, version, source] => (name, version, source, None),
        [name, version, source, checksum] => (name, version, source, Some(checksum)),
        _ => return false,
    };
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        && semver::Version::parse(version).is_ok()
        && ["registry+", "sparse+", "git+"]
            .iter()
            .any(|kind| source.starts_with(kind))
        && !source.chars().any(char::is_control)
        && checksum.is_none_or(|sum| sum.len() == 64 && sum.bytes().all(|b| b.is_ascii_hexdigit()))
}

impl Lock {
    pub fn new(mut packages: Vec<LockedPackage>) -> Self {
        packages.sort_by(|a, b| a.id.cmp(&b.id));
        Self {
            format: FORMAT,
            packages,
        }
    }

    /// The crates recorded for exactly these files of `id`.
    pub(crate) fn crates_of(&self, id: &str, sha256: &str) -> BTreeSet<String> {
        self.get(id)
            .filter(|package| package.sha256 == sha256)
            .map(|package| package.crates.clone())
            .unwrap_or_default()
    }

    pub fn get(&self, id: &str) -> Option<&LockedPackage> {
        self.packages.iter().find(|p| p.id == id)
    }

    pub fn parse(text: &str) -> Result<Self> {
        let lock: Self = toml::from_str(text)
            .or_else(|error| refused(format!("{LOCK_FILE} cannot be read: {error}")))?;
        if lock.format != FORMAT {
            return refused(format!(
                "{LOCK_FILE} has format {}, and this engine reads {FORMAT}",
                lock.format
            ));
        }
        let mut ids = BTreeSet::new();
        for package in &lock.packages {
            check_package_id(&package.id)?;
            version(&package.version, LOCK_FILE)?;
            if let Some(folder) = &package.folder {
                check_folder(folder)?;
            }
            let well_formed = match &package.path {
                Some(path) => {
                    check_local_path(path)?;
                    package.github.is_empty()
                        && package.commit.is_empty()
                        && package.folder.is_none()
                        && package.crates.is_empty()
                }
                None => {
                    GitHubRepo::parse(&package.github)?;
                    is_commit(&package.commit)
                        && package.sha256.len() == 64
                        && package.sha256.bytes().all(|b| b.is_ascii_hexdigit())
                        && package.crates.iter().all(|line| is_locked_crate(line))
                }
            };
            if !well_formed || !ids.insert(package.id.as_str()) {
                return refused(format!(
                    "{LOCK_FILE}: the entry `{}` is not well formed",
                    package.id
                ));
            }
        }
        Ok(lock)
    }

    pub fn to_text(&self) -> Result<String> {
        let body = toml::to_string(self)
            .or_else(|error| refused(format!("{LOCK_FILE} cannot be written: {error}")))?;
        Ok(format!("{HEADER}{body}"))
    }
}
