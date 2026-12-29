use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const METADATA_FILE: &str = ".pulsar_fs_meta";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ColorOverride {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl From<gpui::Hsla> for ColorOverride {
    fn from(hsla: gpui::Hsla) -> Self {
        let rgba = gpui::Rgba::from(hsla);
        Self {
            r: (rgba.r * 255.0) as u8,
            g: (rgba.g * 255.0) as u8,
            b: (rgba.b * 255.0) as u8,
            a: (rgba.a * 255.0) as u8,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub(crate) struct Metadata {
    colors: HashMap<String, Option<ColorOverride>>,
    #[serde(default)]
    pinned: Vec<String>,
}

pub struct FsMetadataManager {
    metadata: Metadata,
    path: Option<PathBuf>,
    /// The project's file is being read; nothing is written over it until it
    /// is in.
    loading: bool,
}

/// The colours saved for the project at `root`. Reads the disk: call off the
/// UI thread.
pub(crate) fn read(root: &Path) -> Metadata {
    engine_fs::virtual_fs::read_to_string(&root.join(METADATA_FILE))
        .ok()
        .and_then(|content| serde_json::from_str(&content).ok())
        .unwrap_or_default()
}

impl FsMetadataManager {
    pub fn new() -> Self {
        Self {
            metadata: Metadata::default(),
            path: None,
            loading: false,
        }
    }

    /// The manager is for the project at `root`, whose colours are being read.
    pub(crate) fn begin_load(&mut self, root: &Path) {
        self.metadata = Metadata::default();
        self.path = Some(root.to_path_buf());
        self.loading = true;
    }

    /// The colours of `root` arrived. Ignored when another project took over;
    /// changes made meanwhile are kept and saved.
    pub(crate) fn finish_load(&mut self, root: &Path, mut loaded: Metadata) {
        if !self.loading || self.path.as_deref() != Some(root) {
            return;
        }
        let changed = std::mem::take(&mut self.metadata).colors;
        let dirty = !changed.is_empty();
        loaded.colors.extend(changed);
        self.metadata = loaded;
        self.loading = false;
        if dirty {
            self.save();
        }
    }

    fn load_from_parents(&mut self, start_path: &Path) {
        let mut current = Some(start_path);
        while let Some(dir) = current {
            let meta_path = dir.join(METADATA_FILE);
            if let Ok(content) = engine_fs::virtual_fs::read_to_string(&meta_path) {
                if let Ok(meta) = serde_json::from_str::<Metadata>(&content) {
                    self.metadata = meta;
                    self.path = Some(dir.to_path_buf());
                    return;
                }
            }
            current = dir.parent();
        }
    }

    fn save(&self) {
        if self.loading {
            return;
        }
        if let Some(ref path) = self.path {
            let meta_path = path.join(METADATA_FILE);
            if let Ok(content) = serde_json::to_string_pretty(&self.metadata) {
                let _ = engine_fs::virtual_fs::write_file(&meta_path, content.as_bytes());
            }
        }
    }

    pub fn get_color_override(&mut self, file_path: &Path) -> Option<gpui::Hsla> {
        if self.path.is_none() {
            if let Some(parent) = file_path.parent() {
                self.load_from_parents(parent);
            }
        }
        let key = file_path.to_string_lossy().to_string();
        self.metadata
            .colors
            .get(&key)
            .and_then(|c| c.as_ref())
            .map(|c| {
                gpui::Hsla::from(gpui::Rgba {
                    r: c.r as f32 / 255.0,
                    g: c.g as f32 / 255.0,
                    b: c.b as f32 / 255.0,
                    a: c.a as f32 / 255.0,
                })
            })
    }

    pub fn set_color_override(
        &mut self,
        file_path: &Path,
        color: Option<gpui::Hsla>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let key = file_path.to_string_lossy().to_string();
        self.metadata
            .colors
            .insert(key, color.map(ColorOverride::from));
        self.save();
        Ok(())
    }

    pub fn rename_file(
        &mut self,
        old_path: &Path,
        new_path: &Path,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let old_key = old_path.to_string_lossy().to_string();
        let new_key = new_path.to_string_lossy().to_string();
        if let Some(color) = self.metadata.colors.remove(&old_key) {
            self.metadata.colors.insert(new_key, color);
        }
        self.save();
        Ok(())
    }
}

impl Default for FsMetadataManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_colour_set_while_the_file_is_read_keeps_the_saved_ones() {
        let dir = tempfile::tempdir().unwrap();
        let saved = dir.path().join("saved.txt");
        let new = dir.path().join("new.txt");
        let red = gpui::red();
        let mut manager = FsMetadataManager::new();
        manager.begin_load(dir.path());
        manager.finish_load(dir.path(), read(dir.path()));
        manager.set_color_override(&saved, Some(red)).unwrap();

        let mut manager = FsMetadataManager::new();
        manager.begin_load(dir.path());
        manager.set_color_override(&new, Some(red)).unwrap();
        manager.finish_load(dir.path(), read(dir.path()));

        let on_disk = read(dir.path());
        assert!(on_disk.colors.contains_key(&*saved.to_string_lossy()));
        assert!(on_disk.colors.contains_key(&*new.to_string_lossy()));
    }
}
