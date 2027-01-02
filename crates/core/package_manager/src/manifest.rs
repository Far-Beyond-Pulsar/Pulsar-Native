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
pub(crate) const MAX_MANIFEST: usize = 256 * 1024;
const MAX_LISTED: usize = 64;
const MAX_PLUGINS: usize = 16;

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

/// Everything a manifest says, plugins included, for listing what a package
/// would bring. Only [`Manifest`] is ever installed.
#[derive(Clone, Debug)]
pub(crate) struct Declared {
    /// `content` is empty for a package of plugins alone.
    pub(crate) manifest: Manifest,
    /// Folders that each hold a `pulsar-plugin.toml`.
    pub(crate) plugins: Vec<String>,
}

#[derive(Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        title = "pulsar-package.toml",
        deny_unknown_fields,
        // A package without plugins brings content.
        extend("anyOf" = [
            { "required": ["content"] },
            { "required": ["plugins"], "properties": { "plugins": { "minItems": 1 } } },
        ]),
    )
)]
pub struct Raw {
    /// The package's id: lower case, and not starting `pulsar.`.
    #[cfg_attr(
        feature = "schema",
        schemars(
            length(max = 64),
            regex(pattern = r"^[a-z0-9_][a-z0-9_-]*(\.[a-z0-9_][a-z0-9_-]*)*$")
        )
    )]
    id: String,
    /// Its display name; the id without one.
    name: Option<String>,
    /// Its version, like `1.4.0`.
    #[cfg_attr(
        feature = "schema",
        schemars(regex(pattern = r"^[0-9]+\.[0-9]+\.[0-9]+([-+].*)?$"))
    )]
    version: String,
    /// What it brings.
    #[serde(default)]
    description: String,
    /// The license it is shared under.
    #[serde(default)]
    license: String,
    /// The oldest engine it works with.
    #[cfg_attr(
        feature = "schema",
        schemars(regex(pattern = r"^[0-9]+\.[0-9]+\.[0-9]+([-+].*)?$"))
    )]
    engine: Option<String>,
    /// The folder shown to projects as `plugins/<id>/`.
    #[cfg_attr(
        feature = "schema",
        schemars(regex(pattern = r#"^[^/\\:*?"<>|]+(/[^/\\:*?"<>|]+)*$"#))
    )]
    content: Option<String>,
    /// Folders that each hold a `pulsar-plugin.toml`.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(length(max = MAX_PLUGINS), inner(regex(pattern = r#"^[^/\\:*?"<>|]+(/[^/\\:*?"<>|]+)*$"#))))]
    plugins: Vec<String>,
    /// Engine plugins its content needs, by id.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(length(max = MAX_LISTED)))]
    requires: Vec<String>,
    /// The packages it needs, by id.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(extend("maxProperties" = MAX_LISTED, "propertyNames" = { "pattern": r"^[a-z0-9_][a-z0-9_-]*(\.[a-z0-9_][a-z0-9_-]*)*$", "maxLength": 64 })))]
    dependencies: BTreeMap<String, RawDependency>,
    /// Folders a person may copy into their project.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(length(max = MAX_LISTED)))]
    samples: Vec<RawSample>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
struct RawDependency {
    /// `owner/repository`, or its https://github.com address.
    #[cfg_attr(
        feature = "schema",
        schemars(regex(
            pattern = r"^(https://github\.com/)?[A-Za-z0-9][A-Za-z0-9-]{0,38}/[A-Za-z0-9._-]{1,100}/?$"
        ))
    )]
    github: String,
    /// The oldest version that will do, like `1.4.0`.
    #[cfg_attr(
        feature = "schema",
        schemars(regex(pattern = r"^[0-9]+\.[0-9]+\.[0-9]+([-+].*)?$"))
    )]
    version: String,
    /// The package's folder in the repository, if it is not at the root.
    #[cfg_attr(
        feature = "schema",
        schemars(regex(pattern = r#"^[^/\\:*?"<>|]+(/[^/\\:*?"<>|]+)*$"#))
    )]
    folder: Option<String>,
}

#[derive(Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(deny_unknown_fields))]
struct RawSample {
    /// The sample's name; its folder's without one.
    name: Option<String>,
    /// A folder of the package.
    #[cfg_attr(
        feature = "schema",
        schemars(regex(pattern = r#"^[^/\\:*?"<>|]+(/[^/\\:*?"<>|]+)*$"#))
    )]
    path: String,
}

pub(crate) fn version(text: &str, what: &str) -> Result<Version> {
    Version::parse(text)
        .or_else(|_| refused(format!("{what}: `{text}` is not a version like 1.4.0")))
}

impl Manifest {
    /// The manifest of a package that can be installed: one of content alone.
    pub fn parse(text: &str) -> Result<Self> {
        let Declared { manifest, plugins } = Declared::parse(text)?;
        if !plugins.is_empty() {
            return refused(format!(
                "`{}` has plugins. This version of Pulsar adds content packages only: it does not build or run code from a package",
                manifest.id
            ));
        }
        Ok(manifest)
    }
}

impl Manifest {
    /// The manifest of a downloaded package, which may have plugins. Their
    /// code is only built once it is allowed; `content` is empty for a
    /// package of plugins alone.
    pub(crate) fn parse_downloaded(text: &str) -> Result<Self> {
        Ok(Declared::parse(text)?.manifest)
    }
}

/// Whether one of two folders of a package is, or is inside, the other.
pub(crate) fn overlap(a: &str, b: &str) -> bool {
    let within = |a: &str, b: &str| {
        a.strip_prefix(b)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    within(a, b) || within(b, a)
}

impl Declared {
    pub(crate) fn parse(text: &str) -> Result<Self> {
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
        let content = match raw.content {
            Some(content) => {
                check_folder(&content)?;
                content
            }
            None if !raw.plugins.is_empty() => String::new(),
            None => {
                return refused(format!(
                    "`{id}` names no `content` folder, so it brings nothing"
                ));
            }
        };
        if raw.plugins.len() > MAX_PLUGINS {
            return refused(format!("`{id}` lists more than {MAX_PLUGINS} plugins"));
        }
        for (n, folder) in raw.plugins.iter().enumerate() {
            check_folder(folder)?;
            let taken = raw.plugins[..n]
                .iter()
                .chain((!content.is_empty()).then_some(&content))
                .chain(raw.samples.iter().map(|sample| &sample.path))
                .find(|other| overlap(folder, other));
            if let Some(other) = taken {
                return refused(format!(
                    "`{id}`: the plugin folder `{folder}` and `{other}` overlap"
                ));
            }
        }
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
        let manifest = Manifest {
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
        };
        Ok(Self {
            manifest,
            plugins: raw.plugins,
        })
    }
}
