use pulsar_project::generated;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::components::FileManagerDrawer;
use crate::utils::cloud_join;
use crate::utils::types::*;
use plugin_editor_api::FileStructure;

/// What a listing leaves out unless "Show hidden files" is on: names that start
/// with a dot, and files an asset preparer makes from an asset beside them
/// (each declares its own: `asset_preparation::AssetPreparer::derived`).
pub(crate) struct HiddenFiles(asset_preparation::DerivedFiles);

impl HiddenFiles {
    /// As the enabled plugins declare them now. Once a listing, not once a file.
    pub(crate) fn current() -> Self {
        Self(asset_preparation::derived_files())
    }

    pub(crate) fn contains(&self, name: &str, is_folder: bool) -> bool {
        // The objects of a split level are its own business.
        name.starts_with('.')
            || (is_folder && level_files::is_objects_folder(name))
            || (!is_folder && self.0.contains(name))
    }
}

impl FileManagerDrawer {
    pub fn start_new_file(&mut self, window: &mut gpui::Window, cx: &mut gpui::Context<Self>) {
        let Some(ref f) = self.selected_folder else {
            return;
        };
        let mut name = "untitled.txt".to_string();
        let mut suffix = 1;
        let mut np = cloud_join(f, &name);
        while crate::utils::open_tabs::is_taken(&np, cx) {
            name = format!("untitled ({suffix}).txt");
            suffix += 1;
            np = cloud_join(f, &name);
        }
        let r = engine_fs::virtual_fs::write_file(&np, b"");
        if let Err(e) = r {
            tracing::error!("Failed to create file: {}", e);
            return;
        }
        crate::utils::start_rename(self, np, window, cx);
        self.mark_directory_cache_dirty();
    }

    pub fn start_new_folder(&mut self, window: &mut gpui::Window, cx: &mut gpui::Context<Self>) {
        let Some(ref f) = self.selected_folder else {
            return;
        };
        let mut name = "New Folder".to_string();
        let mut suffix = 1;
        let mut np = cloud_join(f, &name);
        while engine_fs::virtual_fs::exists(&np).unwrap_or(false) {
            name = format!("New Folder ({suffix})");
            suffix += 1;
            np = cloud_join(f, &name);
        }
        if let Err(e) = engine_fs::virtual_fs::create_dir_all(&np) {
            tracing::error!("Failed to create folder: {}", e);
            return;
        }
        crate::utils::start_rename(self, np, window, cx);
        self.mark_directory_cache_dirty();
    }

    pub fn get_filtered_items(&mut self) -> Vec<FileItem> {
        let Some(f) = self.selected_folder.clone() else {
            return Vec::new();
        };
        let mut items = self.cached_items_for_folder(&f);
        let hidden = HiddenFiles::current();
        items.retain(|i| {
            if !self.show_hidden_files && hidden.contains(&i.name, i.is_folder) {
                return false;
            }
            let other_type = self
                .type_filter
                .as_deref()
                .is_some_and(|kind| !i.is_folder && i.display_name() != kind);
            if other_type {
                return false;
            }
            if self.file_filter_query.is_empty() {
                return true;
            }
            i.name
                .to_lowercase()
                .contains(&self.file_filter_query.to_lowercase())
        });
        items.sort_by(|a, b| {
            let c = match self.sort_by {
                SortBy::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                SortBy::Modified => a.modified.cmp(&b.modified),
                SortBy::Size => a.size.cmp(&b.size),
                SortBy::Type => a.display_name().cmp(b.display_name()),
            };
            match self.sort_order {
                SortOrder::Ascending => c,
                SortOrder::Descending => c.reverse(),
            }
        });
        items.sort_by_key(|i| !i.is_folder);

        // Append ghost (deleted) file items when deleted-files mode is active
        if self.show_deleted_files {
            let project = self.project_path.clone();
            for entry in &self.deleted_files {
                let full_path = project
                    .as_ref()
                    .map(|p| p.join(&entry.path))
                    .unwrap_or_else(|| entry.path.clone());
                let name = full_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_string();
                items.push(FileItem {
                    path: entry.path.clone(),
                    name,
                    file_type_def: None,
                    is_folder: false,
                    class_language: None,
                    size: 0,
                    modified: None,
                    is_ghost: true,
                    restore_commit: Some(entry.commit_hash.clone()),
                    read_only_mount: None,
                });
            }
        }

        items
    }

    pub fn mark_directory_cache_dirty(&mut self) {
        self.directory_cache_dirty = true;
        self.tree_files.invalidate();
        self.content_revision = self.content_revision.wrapping_add(1);
    }

    /// The listing of `f` as last read (empty before the first read arrives);
    /// reading is [`Self::request_folder_listing`]'s, off the UI thread.
    /// The file types the type filter can offer: those of the files in the
    /// selected folder, and the one already chosen.
    pub(crate) fn shown_types(&self) -> Vec<String> {
        let Some(folder) = self.selected_folder.as_deref() else {
            return Vec::new();
        };
        let mut types: std::collections::BTreeSet<String> = self
            .cached_items_for_folder(folder)
            .iter()
            .filter(|item| !item.is_folder)
            .map(|item| item.display_name().to_owned())
            .collect();
        types.extend(self.type_filter.clone());
        types.into_iter().collect()
    }

    pub(crate) fn cached_items_for_folder(&self, f: &Path) -> Vec<FileItem> {
        match &self.directory_cache {
            Some((cached, items)) if cached == f => items.clone(),
            _ => Vec::new(),
        }
    }

    /// What reading a folder needs, owned, so a task can do it.
    pub(crate) fn folder_reader(&self) -> FolderReader {
        FolderReader {
            project_path: self.project_path.clone(),
            registered_file_types: self.registered_file_types.clone(),
        }
    }

    /// Start reading `folder` in a task when its listing is missing or stale
    /// (once: a read in flight for the folder is waited for). The listing
    /// arrives with `cx.notify()`; until then the view shows the last one of
    /// the same folder, or none.
    pub(crate) fn request_folder_listing(&mut self, folder: &Path, cx: &mut gpui::Context<Self>) {
        use ui_common::in_task::InTask as _;
        let cached = self
            .directory_cache
            .as_ref()
            .is_some_and(|(cached, _)| cached == folder);
        if cached && !self.directory_cache_dirty {
            return;
        }
        if self
            .directory_load
            .as_ref()
            .is_some_and(|(loading, _)| loading == folder)
        {
            return;
        }
        // The cache is dirty at the moment of the read: edits during it
        // mark it dirty again and read once more.
        self.directory_cache_dirty = false;
        let reader = self.folder_reader();
        let target = folder.to_path_buf();
        let read = target.clone();
        let task = cx.in_task(
            editor_task_queue::TaskDescription::new(
                "Read folder listing",
                "file manager",
                editor_task_queue::TaskDuration::Short,
            ),
            move |ctx| {
                ctx.set_phase("Reading the folder from the file index");
                reader.read_items_for_folder(&read)
            },
            move |drawer, items, cx| {
                drawer.directory_load = None;
                // The user moved on while it was read: that folder asks again.
                if drawer.selected_folder.as_deref() == Some(target.as_path()) {
                    drawer.directory_cache = Some((target, items));
                    drawer.content_revision = drawer.content_revision.wrapping_add(1);
                    cx.notify();
                }
            },
        );
        self.directory_load = Some((folder.to_path_buf(), task));
    }
}

/// Reads folders for the file manager: everything a listing needs, owned.
#[derive(Clone)]
pub(crate) struct FolderReader {
    project_path: Option<PathBuf>,
    registered_file_types: Vec<plugin_editor_api::FileTypeDefinition>,
}

impl FolderReader {
    /// The folder's entries, without what the engine generates: see
    /// [`pulsar_project::generated`].
    pub(crate) fn read_items_for_folder(&self, f: &Path) -> Vec<FileItem> {
        let mut items = self.read_all_items(f);
        if let Some(project) = &self.project_path {
            items.retain(|item| {
                !generated::is_generated_folder(project, &item.path)
                    && (item.is_folder || !generated::is_generated_source(&item.path))
            });
        }
        items
    }

    fn read_all_items(&self, f: &Path) -> Vec<FileItem> {
        if engine_fs::virtual_fs::is_remote() || engine_fs::is_cloud_path(f) {
            return self.read_remote_items(f);
        }
        if let Some(items) = self.read_indexed_items(f) {
            return items;
        }
        self.read_listed_items(f)
    }

    /// The folder's entries from the virtual file system's listing, for a
    /// remote or cloud project.
    fn read_remote_items(&self, f: &Path) -> Vec<FileItem> {
        let fs = f.to_string_lossy().replace('\\', "/");
        let fs = fs.trim_end_matches('/');
        match engine_fs::virtual_fs::list_dir(f) {
            Ok(entries) => entries
                .into_iter()
                .filter_map(|e| {
                    let name = e.name.trim_start_matches('/');
                    if name.is_empty() {
                        return None;
                    }
                    let path = std::path::PathBuf::from(format!("{}/{}", fs, name));
                    let ft = if e.is_dir {
                        self.registered_file_types
                            .iter()
                            .find(|d| {
                                matches!(d.structure, FileStructure::FolderBased { .. })
                                    && (name.ends_with(&format!(".{}", d.extension))
                                        || path.extension().and_then(|x| x.to_str())
                                            == Some(d.extension.as_str()))
                            })
                            .cloned()
                    } else {
                        self.registered_file_types
                            .iter()
                            .find(|d| {
                                matches!(d.structure, FileStructure::Standalone)
                                    && (name.ends_with(&format!(".{}", d.extension))
                                        || path.extension().and_then(|x| x.to_str())
                                            == Some(d.extension.as_str()))
                            })
                            .cloned()
                    };
                    Some(FileItem {
                        read_only_mount: engine_fs::virtual_fs::mount_of(&path),
                        path,
                        name: name.to_string(),
                        file_type_def: ft.clone(),
                        is_folder: e.is_dir && ft.is_none(),
                        class_language: None,
                        size: e.size,
                        modified: e
                            .modified
                            .map(|s| std::time::UNIX_EPOCH + std::time::Duration::from_secs(s)),
                        is_ghost: false,
                        restore_commit: None,
                    })
                })
                .collect(),
            Err(e) => {
                tracing::error!("Failed to list remote dir: {}", e);
                Vec::new()
            }
        }
    }

    /// The folder's entries from the project's file index. `None` when the
    /// project has no index or it cannot answer.
    fn read_indexed_items(&self, f: &Path) -> Option<Vec<FileItem>> {
        let project_root = self.project_path.as_ref()?;
        let relative_folder = f
            .strip_prefix(project_root)
            .ok()?
            .to_string_lossy()
            .replace('\\', "/");
        let Ok(Some(index)) = engine_fs::open_project_file_index(project_root) else {
            return None;
        };
        let entries = index
            .query(&engine_fs::FileIndexQuery {
                direct_children_of: Some(relative_folder),
                include_directories: true,
                ..Default::default()
            })
            .ok()?;
        let (marker_paths, class_dirs) = self.marker_sets(project_root, &index);
        Some(
            entries
                .into_iter()
                .map(|entry| {
                    self.item_from_index_entry(project_root, entry, &marker_paths, &class_dirs)
                })
                .collect(),
        )
    }

    /// The project-wide marker sets ([`Self::folder_marker_paths`],
    /// [`class_marker_dirs`]) every folder listing needs. They are index
    /// scans over the whole project, and a listing runs per folder opened
    /// (561 calls on the UI thread in one session), so they are kept for a
    /// moment and shared. A marker file created or removed shows within
    /// [`MARKER_CACHE_TTL`].
    fn marker_sets(
        &self,
        project_root: &Path,
        index: &engine_fs::ProjectFileIndex,
    ) -> (Arc<HashSet<String>>, Arc<HashSet<String>>) {
        static CACHE: Mutex<Option<MarkerCache>> = Mutex::new(None);
        let types = self.registered_file_types.len();
        if let Some(cache) = CACHE.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            if cache.root == project_root
                && cache.types == types
                && cache.at.elapsed() < MARKER_CACHE_TTL
            {
                return (cache.marker_paths.clone(), cache.class_dirs.clone());
            }
        }
        let marker_paths = Arc::new(self.folder_marker_paths(index));
        let class_dirs = Arc::new(class_marker_dirs(index));
        *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some(MarkerCache {
            at: Instant::now(),
            root: project_root.to_path_buf(),
            types,
            marker_paths: marker_paths.clone(),
            class_dirs: class_dirs.clone(),
        });
        (marker_paths, class_dirs)
    }

    /// The indexed paths of the marker files of the folder-based file types.
    fn folder_marker_paths(&self, index: &engine_fs::ProjectFileIndex) -> HashSet<String> {
        self.registered_file_types
            .iter()
            .filter_map(|definition| match &definition.structure {
                FileStructure::FolderBased { marker_file, .. } => Some(marker_file.as_str()),
                FileStructure::Standalone => None,
            })
            .flat_map(|marker| {
                index
                    .query(&engine_fs::FileIndexQuery {
                        name_equals: Some(marker.to_owned()),
                        ..Default::default()
                    })
                    .unwrap_or_default()
                    .into_iter()
                    .map(|entry| entry.path)
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// One file item for an index entry of a folder under `project_root`.
    /// `marker_paths` and `class_dirs` are what [`Self::folder_marker_paths`]
    /// and [`class_marker_dirs`] return.
    fn item_from_index_entry(
        &self,
        project_root: &Path,
        entry: engine_fs::IndexedFile,
        marker_paths: &HashSet<String>,
        class_dirs: &HashSet<String>,
    ) -> FileItem {
        let path = project_root.join(&entry.path);
        let file_type_def = if entry.is_dir {
            self.registered_file_types
                .iter()
                .find(|definition| {
                    if let FileStructure::FolderBased { marker_file, .. } = &definition.structure {
                        marker_paths.contains(&format!("{}/{}", entry.path, marker_file))
                            || entry.name.ends_with(&format!(".{}", definition.extension))
                            || Path::new(&entry.name)
                                .extension()
                                .and_then(|extension| extension.to_str())
                                == Some(definition.extension.as_str())
                    } else {
                        false
                    }
                })
                .cloned()
        } else {
            self.registered_file_types
                .iter()
                .find(|definition| {
                    matches!(definition.structure, FileStructure::Standalone)
                        && (entry.name.ends_with(&format!(".{}", definition.extension))
                            || entry.extension.as_deref() == Some(definition.extension.as_str()))
                })
                .cloned()
        };
        let class_language =
            (entry.is_dir && file_type_def.is_none() && class_dirs.contains(&entry.path))
                .then(|| FileItem::class_language_of(&path))
                .flatten();
        FileItem {
            read_only_mount: engine_fs::virtual_fs::mount_of(&path),
            path,
            name: entry.name,
            file_type_def: file_type_def.clone(),
            is_folder: entry.is_dir && file_type_def.is_none() && class_language.is_none(),
            class_language,
            size: entry.size,
            modified: entry.modified.map(|seconds| {
                std::time::UNIX_EPOCH
                    + std::time::Duration::from_secs(u64::try_from(seconds).unwrap_or_default())
            }),
            is_ghost: false,
            restore_commit: None,
        }
    }

    /// The folder's entries read straight from the virtual file system, when
    /// there is no file index to ask.
    fn read_listed_items(&self, f: &Path) -> Vec<FileItem> {
        let Ok(read) = engine_fs::virtual_fs::list_dir(f) else {
            return Vec::new();
        };
        read.into_iter()
            .map(|e| f.join(&e.name))
            .filter_map(|p| FileItem::from_path(&p, &self.registered_file_types))
            .collect()
    }
}

/// The indexed folders that hold a language's class marker: one item each.
fn class_marker_dirs(index: &engine_fs::ProjectFileIndex) -> HashSet<String> {
    pulsar_language::LanguageRegistry::current()
        .class_markers()
        .flat_map(|marker| {
            index
                .query(&engine_fs::FileIndexQuery {
                    name_equals: Some(marker.to_owned()),
                    ..Default::default()
                })
                .unwrap_or_default()
                .into_iter()
                .filter_map(|entry| entry.path.rsplit_once('/').map(|(dir, _)| dir.to_string()))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// How long [`FileManagerDrawer::marker_sets`] reuses its result.
const MARKER_CACHE_TTL: Duration = Duration::from_secs(2);

/// The last marker sets, for the project and file types they were read for.
struct MarkerCache {
    at: Instant,
    root: PathBuf,
    types: usize,
    marker_paths: Arc<HashSet<String>>,
    class_dirs: Arc<HashSet<String>>,
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext as _, TestAppContext};

    use super::HiddenFiles;
    use crate::components::FileManagerDrawer;

    /// This crate links no plugin: a stand-in preparer that writes `.made`
    /// files beside assets.
    fn no_jobs(
        _: &asset_preparation::TaskContext,
        _: &std::path::Path,
        _: &std::path::Path,
    ) -> Result<Vec<asset_preparation::Job>, String> {
        Ok(Vec::new())
    }

    inventory::submit! {
        asset_preparation::AssetPreparer {
            origin: concat!("engine:", env!("CARGO_PKG_NAME")),
            id: "test.made",
            label: "Test",
            jobs: no_jobs,
            placed: None,
            loads_to_ask: &[],
            derived: &["made"],
        }
    }

    #[test]
    fn what_a_preparer_declares_is_hidden_and_folders_are_not() {
        let hidden = HiddenFiles::current();
        assert!(hidden.contains(".git", true) && hidden.contains(".env", false));
        assert!(
            hidden.contains("rock.made", false) && hidden.contains("rock.asset.1f.MADE", false)
        );
        assert!(!hidden.contains("rock.asset", false) && !hidden.contains("made", false));
        assert!(
            !hidden.contains("rock.made", true),
            "a folder of that name is the user's"
        );
    }

    #[gpui::test]
    fn derived_files_are_listed_only_with_the_hidden_ones(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        for name in ["rock.asset", "rock.made", ".secret"] {
            std::fs::write(root.join(name), name).unwrap();
        }
        cx.update(|cx| {
            cx.set_global(window_manager::WindowManager::new());
            cx.set_global(window_manager::WindowRegistry::new());
            ui::init(cx);
            ui::themes::init(cx);
        });
        let mut drawer = None;
        cx.update(|cx| {
            cx.open_window(Default::default(), |window, cx| {
                let view = cx.new(|cx| FileManagerDrawer::new(Some(root.clone()), window, cx));
                drawer = Some(view.clone());
                cx.new(|cx| ui::Root::new(view.into(), window, cx))
            })
            .expect("window")
        });
        let names = cx.update(|cx| {
            drawer.unwrap().update(cx, |drawer, _| {
                drawer.selected_folder = Some(root.clone());
                let items = drawer.folder_reader().read_items_for_folder(&root);
                drawer.directory_cache = Some((root.clone(), items));
                [false, true].map(|shown| {
                    drawer.show_hidden_files = shown;
                    let items = drawer.get_filtered_items();
                    items
                        .into_iter()
                        .map(|i| i.name)
                        .filter(|n| n != ".pulsar")
                        .collect::<Vec<_>>()
                })
            })
        });
        assert_eq!(names[0], ["rock.asset"]);
        assert_eq!(names[1], [".secret", "rock.asset", "rock.made"]);
        assert!(root.join("rock.made").exists(), "hidden, not removed");
    }
}
