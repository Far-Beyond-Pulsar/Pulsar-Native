//! `pulsar-package.toml`: what a package says about itself.

use std::collections::BTreeMap;

use semver::Version;
use serde::Deserialize;

use crate::id::{check_folder, check_package_id, GitHubRepo};
use crate::resolve::{Requirement, Source, Want};
use crate::{refused, Result};

pub const MANIFEST_FILE: &str = "pulsar-package.toml";

/// Far more than a manifest needs; it bounds what one package can make the
/// engine parse and fetch.
const MAX_MANIFEST: usize = 256 * 1024;
const MAX_LISTED: usize = 64;

#[derive(Clone, Debug)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: Version,
    pub description: String,
    pub license: String,
    /// The oldest engine it works with.
    pub engine: Option<Version>,
    /// The folder shown to projects as `plugins/<id>/`.
    pub content: String,
    /// Engine plugins its content needs.
    pub requires: Vec<String>,
    pub dependencies: Vec<Requirement>,
    /// Folders a person may copy into their project.
    pub samples: Vec<Sample>,
}

/// One sample of a package.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sample {
    pub name: String,
    /// A folder of the package.
    pub path: String,
}

#[derive(Deserialize)]
struct Raw {
    id: String,
    name: Option<String>,
    version: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    license: String,
    engine: Option<String>,
    content: Option<String>,
    #[serde(default)]
    plugins: Vec<String>,
    #[serde(default)]
    requires: Vec<String>,
    #[serde(default)]
    dependencies: BTreeMap<String, RawDependency>,
    #[serde(default)]
    samples: Vec<RawSample>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDependency {
    github: String,
    version: String,
    folder: Option<String>,
}

#[derive(Deserialize)]
struct RawSample {
    name: Option<String>,
    path: String,
}

pub(crate) fn version(text: &str, what: &str) -> Result<Version> {
    Version::parse(text)
        .or_else(|_| refused(format!("{what}: `{text}` is not a version like 1.4.0")))
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Self> {
        if text.len() > MAX_MANIFEST {
            return refused(format!("{MANIFEST_FILE} is too large"));
        }
        let raw: Raw = toml::from_str(text)
            .or_else(|error| refused(format!("{MANIFEST_FILE} cannot be read: {error}")))?;
        check_package_id(&raw.id)?;
        let id = raw.id;
        if raw.dependencies.len() > MAX_LISTED || raw.requires.len() > MAX_LISTED {
            return refused(format!(
                "`{id}` lists more than {MAX_LISTED} dependencies or engine plugins"
            ));
        }
        if !raw.plugins.is_empty() {
            return refused(format!(
                "`{id}` has plugins. This version of Pulsar adds content packages only: it does not build or run code from a package"
            ));
        }
        let Some(content) = raw.content else {
            return refused(format!(
                "`{id}` names no `content` folder, so it brings nothing"
            ));
        };
        check_folder(&content)?;
        if raw.samples.len() > MAX_LISTED {
            return refused(format!("`{id}` lists more than {MAX_LISTED} samples"));
        }
        let mut samples = Vec::new();
        for sample in raw.samples {
            check_folder(&sample.path)?;
            let folder = sample.path.rsplit('/').next().unwrap_or(&sample.path);
            samples.push(Sample {
                name: sample.name.unwrap_or_else(|| folder.to_owned()),
                path: sample.path,
            });
        }
        let engine = match raw.engine {
            Some(text) => Some(version(&text, &format!("`{id}`, engine"))?),
            None => None,
        };
        let mut dependencies = Vec::new();
        for (dependency, raw) in raw.dependencies {
            check_package_id(&dependency)?;
            if let Some(folder) = &raw.folder {
                check_folder(folder)?;
            }
            dependencies.push(Requirement {
                source: Source {
                    repo: GitHubRepo::parse(&raw.github)?,
                    folder: raw.folder,
                },
                want: Want::AtLeast(version(
                    &raw.version,
                    &format!("`{id}` needs `{dependency}`"),
                )?),
                id: dependency,
            });
        }
        Ok(Self {
            name: raw.name.unwrap_or_else(|| id.clone()),
            version: version(&raw.version, &format!("`{id}`"))?,
            description: raw.description,
            license: raw.license,
            engine,
            content,
            requires: raw.requires,
            dependencies,
            samples,
            id,
        })
    }
}
