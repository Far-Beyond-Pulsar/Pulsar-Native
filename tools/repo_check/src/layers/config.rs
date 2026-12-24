//! `architecture/layers.toml`.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;

use crate::{disk, Result};

pub const LAYERS: &str = "architecture/layers.toml";

#[derive(Deserialize)]
pub struct Config {
    #[serde(default)]
    pub check: Check,
    #[serde(default)]
    pub scan: Scan,
    pub layers: BTreeMap<String, Layer>,
    #[serde(default)]
    paths: BTreeMap<String, Entry>,
    #[serde(default)]
    crates: BTreeMap<String, Entry>,
    #[serde(default)]
    pub kinds: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub budgets: BTreeMap<String, usize>,
}

#[derive(Default, Deserialize)]
pub struct Check {
    #[serde(default)]
    pub dev_dependencies: bool,
}

#[derive(Deserialize)]
pub struct Scan {
    pub dirs: Vec<String>,
    /// Terms that have a kind's word in them and name no kind.
    #[serde(default)]
    pub idioms: Vec<String>,
}

impl Default for Scan {
    fn default() -> Self {
        Self {
            dirs: vec!["crates".into(), "src".into()],
            idioms: Vec::new(),
        }
    }
}

#[derive(Deserialize)]
pub struct Layer {
    may_use: Vec<String>,
    #[serde(default)]
    names_kinds: bool,
}

/// What a `[crates]` or `[paths]` line says of a crate.
#[derive(Deserialize)]
pub struct Entry {
    pub layer: String,
    pub group: Option<String>,
    #[serde(default)]
    test_host: bool,
}

impl Config {
    pub fn parse(text: &str) -> Result<Self> {
        let config: Self = toml::from_str(text).map_err(|e| format!("{LAYERS}: {e}"))?;
        for entry in config.paths.values().chain(config.crates.values()) {
            if !config.layers.contains_key(&entry.layer) {
                return Err(format!("{LAYERS}: unknown layer {}", entry.layer).into());
            }
        }
        Ok(config)
    }

    pub fn read(root: &Path) -> Result<Self> {
        Self::parse(&disk::read(&root.join(LAYERS))?)
    }

    /// A crate's entry: `[crates]` by name, else the longest `[paths]` prefix holding its directory.
    pub fn entry(&self, root: &Path, name: &str, directory: &Path) -> Option<&Entry> {
        if let Some(entry) = self.crates.get(name) {
            return Some(entry);
        }
        let relative = disk::relative(directory, root)?;
        self.paths
            .iter()
            .map(|(prefix, entry)| (prefix.trim_end_matches('/'), entry))
            .filter(|(prefix, _)| {
                relative
                    .strip_prefix(prefix)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            })
            .max_by_key(|(prefix, _)| prefix.len())
            .map(|(_, entry)| entry)
    }

    pub fn may_use(&self, from: &str, to: &str) -> bool {
        self.layers
            .get(from)
            .is_some_and(|l| l.may_use.iter().any(|m| m == to))
    }

    /// The test host: a crate marked `test_host`, or one in a layer whose crates may name kinds.
    pub fn may_name_kinds(&self, entry: &Entry) -> bool {
        entry.test_host || self.layers.get(&entry.layer).is_some_and(|l| l.names_kinds)
    }
}
