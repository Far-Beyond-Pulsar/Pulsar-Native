//! `Pulsar.toml`, the project descriptor the user owns: the project's
//! identity (`[project]`) and its plugins (`[plugins]`,
//! `pulsar_plugins::ProjectPlugins`). Read through the filesystem library.

use std::path::Path;

use engine_fs::virtual_fs;

use crate::error::SyncError;
use crate::paths;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProjectDescriptor {
    /// `[project] name`: what the game is called (its executable is named
    /// after it). Without one, the project's folder name.
    pub name: Option<String>,
    /// `[project] version`, a Cargo version; `0.1.0` without one.
    pub version: Option<String>,
    pub plugins: pulsar_plugins::ProjectPlugins,
    /// `[rust.dependencies]`: crates the project's `src/` uses, as in a
    /// `Cargo.toml`; a `path` is relative to the project.
    pub dependencies: toml::Table,
}

/// The `[project]` table: the project's identity. Keys not listed here are
/// read by other parts of the engine, or by nobody.
#[derive(Default, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ProjectTable {
    /// What the game is called (its executable is named after it). Without
    /// one, the project's folder name.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = r"\S")))]
    name: Option<String>,
    /// A Cargo version; `0.1.0` without one.
    #[cfg_attr(
        feature = "schema",
        schemars(regex(pattern = r"^[0-9]+\.[0-9]+\.[0-9]+([-+].*)?$"))
    )]
    version: Option<String>,
}

impl ProjectDescriptor {
    pub fn read(project_root: &Path) -> Result<Self, SyncError> {
        let path = paths::join(project_root, paths::DESCRIPTOR);
        if !virtual_fs::is_file(&path) {
            return Err(SyncError::NotAProject(project_root.to_path_buf()));
        }
        let text = virtual_fs::read_to_string(&path).map_err(|e| SyncError::io(&path, e))?;
        Self::parse(&text)
    }

    pub fn parse(text: &str) -> Result<Self, SyncError> {
        let doc: toml::Table =
            toml::from_str(text).map_err(|e| SyncError::Descriptor(e.to_string()))?;
        let project: ProjectTable = match doc.get("project") {
            None => ProjectTable::default(),
            Some(table @ toml::Value::Table(_)) => table.clone().try_into().map_err(|e| {
                SyncError::Descriptor(format!("`project`: {}", e.to_string().trim_end()))
            })?,
            Some(_) => return Err(SyncError::Descriptor("`project` must be a table".into())),
        };
        let dependencies = match doc.get("rust").and_then(|rust| rust.get("dependencies")) {
            None => toml::Table::new(),
            Some(toml::Value::Table(table)) => table.clone(),
            Some(_) => {
                return Err(SyncError::Descriptor(
                    "`rust.dependencies` must be a table".into(),
                ));
            }
        };
        let filled = |key: &str, value: Option<String>| match value {
            Some(s) if s.trim().is_empty() => Err(SyncError::Descriptor(format!(
                "`project.{key}` must be a non-empty string"
            ))),
            value => Ok(value.map(|s| s.trim().to_owned())),
        };
        Ok(Self {
            name: filled("name", project.name)?,
            version: filled("version", project.version)?,
            plugins: pulsar_plugins::ProjectPlugins::parse(text)
                .map_err(|error| SyncError::Descriptor(error.to_string()))?,
            dependencies,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_and_plugins_are_read() {
        let d = ProjectDescriptor::parse(
            "[project]\nname = \"Star Fall\"\nversion = \"1.2.0\"\n\n[plugins]\n\"pulsar.voxel\" = false\n",
        )
        .unwrap();
        assert_eq!(d.name.as_deref(), Some("Star Fall"));
        assert_eq!(d.version.as_deref(), Some("1.2.0"));
        assert_eq!(d.plugins.listed.get("pulsar.voxel"), Some(&false));
        assert_eq!(
            ProjectDescriptor::parse("").unwrap(),
            ProjectDescriptor::default()
        );
        assert!(ProjectDescriptor::parse("[project]\nname = 3\n").is_err());
    }
}
