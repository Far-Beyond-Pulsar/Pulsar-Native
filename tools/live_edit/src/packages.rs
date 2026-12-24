//! Which of the engine's packages a source file is of, and its text.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use anyhow::{Context as _, Result, bail};
use serde_json::Value;
use source_changes::Sources;

use crate::{cargo, disk};

/// A package with a library.
#[derive(Clone, Debug)]
pub struct Package {
    /// Its folder.
    pub folder: PathBuf,
    /// The folder of its library's root file, with everything the library is of.
    pub source: PathBuf,
}

/// The packages with a library that are built from this checkout, those of other
/// workspaces in it as well, by name.
#[derive(Clone, Debug)]
pub struct Packages(BTreeMap<String, Package>);

impl Packages {
    pub fn read(repository: &Path) -> Result<Self> {
        let output = cargo::outside("cargo")
            .args(["metadata", "--format-version", "1"])
            .current_dir(repository)
            // It can have something to fetch first, and says so.
            .stderr(Stdio::inherit())
            .output()
            .context("cargo metadata")?;
        if !output.status.success() {
            bail!("cargo metadata failed");
        }
        let about: Value = serde_json::from_slice(&output.stdout)?;
        Ok(Self(
            about["packages"]
                .as_array()
                .into_iter()
                .flatten()
                // One from a registry or from git has a source.
                .filter(|package| package["source"].is_null())
                .filter_map(package)
                .collect(),
        ))
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &Package)> {
        self.0.iter().map(|(name, package)| (&**name, package))
    }

    pub fn get(&self, name: &str) -> Option<&Package> {
        self.0.get(name)
    }
}

impl Package {
    /// Its Rust files, by their path below [`source`](Self::source).
    pub fn sources(&self) -> Result<Sources> {
        disk::sources(&self.source)
    }
}

fn package(about: &Value) -> Option<(String, Package)> {
    let library = about["targets"].as_array()?.iter().find(|target| {
        let kinds = target["kind"].as_array().into_iter().flatten();
        kinds
            .filter_map(Value::as_str)
            .any(|kind| matches!(kind, "lib" | "rlib" | "dylib" | "cdylib"))
    })?;
    let root = Path::new(library["src_path"].as_str()?);
    let folder = Path::new(about["manifest_path"].as_str()?).parent()?;
    let package = Package {
        folder: folder.to_owned(),
        source: root.parent()?.to_owned(),
    };
    Some((about["name"].as_str()?.to_owned(), package))
}
