//! `Pulsar.lock`: everything the project's list brings in. Committed, so a
//! clone or a build machine gets the same files. It is read as untrusted as a
//! package: a cloned project brings its own.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::id::{check_folder, check_package_id, is_commit, GitHubRepo};
use crate::manifest::version;
use crate::{refused, Result};

pub const LOCK_FILE: &str = "Pulsar.lock";
const FORMAT: u32 = 1;

const HEADER: &str = "# What the packages of Pulsar.toml bring in. Written by Pulsar; commit it.\n# If a merge conflicts here, take either side and run `pulsar restore`.\n";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockedPackage {
    pub id: String,
    pub version: String,
    pub github: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    pub commit: String,
    /// Of its files.
    pub sha256: String,
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<String>,
}

impl LockedPackage {
    /// The folder of its files below the store. Every part was checked.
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

impl Lock {
    pub fn new(mut packages: Vec<LockedPackage>) -> Self {
        packages.sort_by(|a, b| a.id.cmp(&b.id));
        Self {
            format: FORMAT,
            packages,
        }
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
            GitHubRepo::parse(&package.github)?;
            version(&package.version, LOCK_FILE)?;
            if let Some(folder) = &package.folder {
                check_folder(folder)?;
            }
            let hash =
                package.sha256.len() == 64 && package.sha256.bytes().all(|b| b.is_ascii_hexdigit());
            if !is_commit(&package.commit) || !hash || !ids.insert(package.id.as_str()) {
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
