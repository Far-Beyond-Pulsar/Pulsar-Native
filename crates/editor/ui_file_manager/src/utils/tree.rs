use std::path::{Path, PathBuf};

/// Marker files of the asset kinds that are folders but appear as one file in
/// the tree (a type definition). A language's class markers are added from
/// the language registry, so a class of any enabled language is one file too.
const KIND_MARKERS: &[&str] = &["struct.json", "enum.json", "trait.json", "alias.json"];

/// Whether a folder holding the file `name` is shown as a file, not a folder.
fn is_folder_asset_marker(languages: &pulsar_language::LanguageRegistry, name: &str) -> bool {
    KIND_MARKERS.contains(&name) || languages.language_of_marker(name).is_some()
}

/// Whether the tree leaves the folder `name` out: a hidden one, or the objects
/// of a level that is shown as one file.
fn is_left_out(name: &str) -> bool {
    name.starts_with('.') || level_files::is_objects_folder(name)
}

#[derive(Clone, Debug)]
pub struct FolderNode {
    pub path: PathBuf,
    pub name: String,
    pub children: Vec<FolderNode>,
    pub expanded: bool,
}

impl FolderNode {
    /// Search the loaded tree while retaining the ancestors of every match.
    pub fn filtered(&self, query: &str) -> Option<Self> {
        if self.name.to_lowercase().contains(query) {
            return Some(self.clone());
        }
        let children: Vec<_> = self
            .children
            .iter()
            .filter_map(|node| node.filtered(query))
            .collect();
        if children.is_empty() {
            return None;
        }
        Some(Self {
            path: self.path.clone(),
            name: self.name.clone(),
            children,
            expanded: true,
        })
    }

    pub fn from_path(path: &Path) -> Option<Self> {
        if engine_fs::is_cloud_path(path) {
            return Self::from_cloud_path(path);
        }
        if !engine_fs::virtual_fs::is_dir(path) {
            return None;
        }
        let name = path.file_name()?.to_str()?.to_string();
        let languages = pulsar_language::LanguageRegistry::current();
        if KIND_MARKERS
            .iter()
            .copied()
            .chain(languages.class_markers())
            .any(|m| engine_fs::virtual_fs::exists(&path.join(m)).unwrap_or(false))
        {
            return None;
        }
        let absolute_path =
            engine_fs::virtual_fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if let Some(index) = engine_fs::project_file_index_for_path(&absolute_path) {
            return Self::from_indexed_path(path, &index);
        }
        let children = engine_fs::virtual_fs::list_dir(path)
            .ok()?
            .into_iter()
            .filter_map(|e| {
                if e.is_dir && !is_left_out(&e.name) {
                    FolderNode::from_path(&path.join(&e.name))
                } else {
                    None
                }
            })
            .collect();
        Some(FolderNode {
            path: path.to_path_buf(),
            name,
            children,
            expanded: false,
        })
    }

    fn from_indexed_path(path: &Path, index: &engine_fs::ProjectFileIndex) -> Option<Self> {
        let name = path.file_name()?.to_str()?.to_string();
        let relative = path
            .strip_prefix(index.project_root())
            .ok()?
            .to_string_lossy()
            .replace('\\', "/");
        let entries = index
            .query(&engine_fs::FileIndexQuery {
                direct_children_of: Some(relative),
                include_directories: true,
                ..Default::default()
            })
            .ok()?;
        let languages = pulsar_language::LanguageRegistry::current();
        if entries
            .iter()
            .any(|entry| !entry.is_dir && is_folder_asset_marker(&languages, &entry.name))
        {
            return None;
        }
        let children = entries
            .into_iter()
            .filter(|entry| entry.is_dir && !is_left_out(&entry.name))
            .filter_map(|entry| Self::from_indexed_path(&path.join(entry.name), index))
            .collect();
        Some(Self {
            path: path.to_path_buf(),
            name,
            children,
            expanded: false,
        })
    }

    pub fn from_cloud_path(cloud_root: &Path) -> Option<Self> {
        let entries = engine_fs::virtual_fs::manifest(cloud_root).ok()?;
        let root_s = cloud_root.to_string_lossy().replace('\\', "/");
        let root_name = root_s
            .trim_start_matches("cloud+pulsar://")
            .split('/')
            .nth(1)
            .unwrap_or("Remote Project")
            .to_string();
        let mut root = FolderNode {
            path: cloud_root.to_path_buf(),
            name: root_name,
            children: Vec::new(),
            expanded: true,
        };
        for entry in entries.iter().filter(|e| e.is_dir) {
            if entry.path.split('/').any(level_files::is_objects_folder) {
                continue;
            }
            let child = PathBuf::from(format!(
                "{}/{}",
                root_s.trim_end_matches('/'),
                entry.path.trim_start_matches('/')
            ));
            let name = entry
                .path
                .split('/')
                .next_back()
                .unwrap_or(&entry.path)
                .to_string();
            Self::insert_at_depth(&mut root, &root_s, &entry.path, child, name);
        }
        Some(root)
    }

    fn insert_at_depth(node: &mut FolderNode, root_s: &str, rel: &str, abs: PathBuf, name: String) {
        let parts: Vec<&str> = rel.splitn(2, '/').collect();
        if parts.len() == 1 {
            node.children.push(FolderNode {
                path: abs,
                name,
                children: Vec::new(),
                expanded: false,
            });
        } else {
            let parent_path =
                PathBuf::from(format!("{}/{}", root_s.trim_end_matches('/'), parts[0]));
            let parent_s = format!("{}/{}", root_s.trim_end_matches('/'), parts[0]);
            if let Some(child) = node.children.iter_mut().find(|c| c.path == parent_path) {
                Self::insert_at_depth(child, &parent_s, parts[1], abs, name);
            }
        }
    }

    pub fn toggle_expanded(&mut self, target: &Path) -> bool {
        if self.path == target {
            self.expanded = !self.expanded;
            return true;
        }
        self.children.iter_mut().any(|c| c.toggle_expanded(target))
    }

    pub fn collapse_all(&mut self) {
        self.expanded = false;
        for c in &mut self.children {
            c.collapse_all();
        }
    }
    pub fn expand_all(&mut self) {
        self.expanded = true;
        for c in &mut self.children {
            c.expand_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_objects_of_a_split_level_are_no_folder() {
        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(project.path().join("scene/city.objects/3f")).unwrap();
        std::fs::create_dir_all(project.path().join("scene/props")).unwrap();

        let scene = FolderNode::from_path(&project.path().join("scene")).unwrap();
        let names: Vec<_> = scene.children.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["props"]);
    }
}
