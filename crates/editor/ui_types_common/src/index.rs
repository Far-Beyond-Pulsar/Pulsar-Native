use crate::{Result, TypeKind};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Metadata for a type in the index
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TypeIndexEntry {
    pub id: String,
    pub name: String,
    #[serde(rename = "displayName")]
    pub display_name: String,
    /// Relative path from project root to type directory
    pub path: String,
    #[serde(rename = "modPath")]
    pub mod_path: String,
    #[serde(rename = "jsonFile")]
    pub json_file: String,
    #[serde(rename = "rsFile")]
    pub rs_file: String,
    #[serde(rename = "lastCompiled")]
    pub last_compiled: String,
    pub version: u32,
}

impl TypeIndexEntry {
    pub fn new(kind: TypeKind, name: String, display_name: String) -> Self {
        let type_dir = format!("types/{}/{}", kind.plural(), name);
        let json_filename = format!("{}.json", kind.as_str());

        Self {
            id: format!("{}:{}", kind.as_str(), name),
            name: name.clone(),
            display_name,
            path: format!("../{}", type_dir),
            mod_path: format!("crate::types::{}::{}::mod", kind.plural(), name),
            json_file: format!("{}/{}", type_dir, json_filename),
            rs_file: format!("{}/mod.rs", type_dir),
            last_compiled: jiff::Timestamp::now()
                .display_with_offset(jiff::tz::Offset::UTC)
                .to_string(),
            version: 1,
        }
    }
}

/// Central type index
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TypeIndex {
    #[serde(rename = "schemaVersion")]
    pub schema_version: u32,
    #[serde(rename = "generatedAt")]
    pub generated_at: String,
    pub types: TypeIndexTypes,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TypeIndexTypes {
    pub aliases: HashMap<String, TypeIndexEntry>,
    pub structs: HashMap<String, TypeIndexEntry>,
    pub enums: HashMap<String, TypeIndexEntry>,
    pub traits: HashMap<String, TypeIndexEntry>,
}

impl Default for TypeIndex {
    fn default() -> Self {
        Self {
            schema_version: 1,
            generated_at: jiff::Timestamp::now()
                .display_with_offset(jiff::tz::Offset::UTC)
                .to_string(),
            types: TypeIndexTypes {
                aliases: HashMap::new(),
                structs: HashMap::new(),
                enums: HashMap::new(),
                traits: HashMap::new(),
            },
        }
    }
}

impl TypeIndex {
    pub fn new() -> Self {
        Self::default()
    }

    /// Parse an index from its JSON text. This crate does no file IO (`engine_fs` depends on
    /// it): read the file through `engine_fs::virtual_fs` and pass the text here.
    pub fn from_json(text: &str) -> Result<Self> {
        Ok(serde_json::from_str(text)?)
    }

    /// Stamp the generation time and serialize the index to the JSON text to write to
    /// [`IndexManager::index_path`] (through `engine_fs::virtual_fs`).
    pub fn to_json(&mut self) -> Result<String> {
        self.generated_at = jiff::Timestamp::now()
            .display_with_offset(jiff::tz::Offset::UTC)
            .to_string();
        Ok(serde_json::to_string_pretty(self)?)
    }

    /// Add or update a type in the index
    pub fn upsert(&mut self, kind: TypeKind, entry: TypeIndexEntry) -> Result<()> {
        let map = self.get_map_mut(kind);
        map.insert(entry.name.clone(), entry);
        Ok(())
    }

    /// Remove a type from the index
    pub fn remove(&mut self, kind: TypeKind, name: &str) -> Result<()> {
        let map = self.get_map_mut(kind);
        map.remove(name);
        Ok(())
    }

    /// Get a type entry
    pub fn get(&self, kind: TypeKind, name: &str) -> Option<&TypeIndexEntry> {
        self.get_map(kind).get(name)
    }

    /// Check if a type exists
    pub fn exists(&self, kind: TypeKind, name: &str) -> bool {
        self.get_map(kind).contains_key(name)
    }

    /// Check for name collisions across all type kinds
    pub fn has_collision(&self, name: &str) -> Option<TypeKind> {
        if self.types.structs.contains_key(name) {
            Some(TypeKind::Struct)
        } else if self.types.enums.contains_key(name) {
            Some(TypeKind::Enum)
        } else if self.types.traits.contains_key(name) {
            Some(TypeKind::Trait)
        } else if self.types.aliases.contains_key(name) {
            Some(TypeKind::Alias)
        } else {
            None
        }
    }

    /// Get all types of a specific kind
    pub fn get_all(&self, kind: TypeKind) -> Vec<&TypeIndexEntry> {
        self.get_map(kind).values().collect()
    }

    fn get_map(&self, kind: TypeKind) -> &HashMap<String, TypeIndexEntry> {
        match kind {
            TypeKind::Struct => &self.types.structs,
            TypeKind::Enum => &self.types.enums,
            TypeKind::Trait => &self.types.traits,
            TypeKind::Alias => &self.types.aliases,
        }
    }

    fn get_map_mut(&mut self, kind: TypeKind) -> &mut HashMap<String, TypeIndexEntry> {
        match kind {
            TypeKind::Struct => &mut self.types.structs,
            TypeKind::Enum => &mut self.types.enums,
            TypeKind::Trait => &mut self.types.traits,
            TypeKind::Alias => &mut self.types.aliases,
        }
    }
}

/// Manager for type index operations
pub struct IndexManager {
    project_root: PathBuf,
    index_path: PathBuf,
}

impl IndexManager {
    pub fn new(project_root: PathBuf) -> Self {
        let index_path = project_root.join("type-index").join("index.json");
        Self {
            project_root,
            index_path,
        }
    }

    /// Where the index file lives (`<project>/type-index/index.json`).
    pub fn index_path(&self) -> &Path {
        &self.index_path
    }

    pub fn get_type_dir(&self, kind: TypeKind, name: &str) -> PathBuf {
        self.project_root
            .join("types")
            .join(kind.plural())
            .join(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Index files on disk hold what `chrono`'s `to_rfc3339` wrote.
    #[test]
    fn a_time_chrono_wrote_is_read_and_written_the_same() {
        let written = "2026-03-04T05:06:07.123456789+00:00";
        let json = format!(
            r#"{{"schemaVersion":1,"generatedAt":"{written}",
                "types":{{"aliases":{{}},"structs":{{}},"enums":{{}},"traits":{{}}}}}}"#
        );
        let index: TypeIndex = serde_json::from_str(&json).unwrap();
        assert_eq!(index.generated_at, written);
        let time: jiff::Timestamp = index.generated_at.parse().unwrap();
        assert_eq!(
            time.display_with_offset(jiff::tz::Offset::UTC).to_string(),
            written
        );
    }
}
