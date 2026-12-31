use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::identifiers::FileTypeId;
use crate::scripting::CookOptimization;

/// Inputs supplied to a file type's cook callback.
pub struct CookContext<'a> {
    pub project_root: &'a Path,
    pub source_path: &'a Path,
    /// Package-relative destination assigned by the host (normally `assets/...`).
    pub content_path: &'a Path,
    pub optimization: CookOptimization,
}

/// One artifact emitted by a file type's cook callback.
#[derive(Clone, Debug)]
pub struct CookedFile {
    pub path: PathBuf,
    pub bytes: Vec<u8>,
}

/// The package-ready files emitted by a cook handler and its direct asset
/// references. Hosts follow those references to a fixed point, so handlers
/// only need to report immediate dependencies.
#[derive(Clone, Debug, Default)]
pub struct CookOutput {
    pub files: Vec<CookedFile>,
    pub dependencies: Vec<String>,
}

impl CookOutput {
    pub fn single(file: CookedFile) -> Self {
        Self {
            files: vec![file],
            dependencies: Vec::new(),
        }
    }

    pub fn new(files: Vec<CookedFile>, dependencies: Vec<String>) -> Self {
        Self {
            files,
            dependencies,
        }
    }
}

/// Converts a file of this type into package-ready artifacts and direct
/// references.
///
/// One build may call it twice for the same asset, to learn what it makes and
/// again to write it: the same files must give the same bytes every time.
pub type CookCallback = for<'a> fn(&CookContext<'a>) -> Result<CookOutput, String>;

/// Copy formats whose authored file is already runtime-ready.
pub fn copy_file_for_cook(context: &CookContext<'_>) -> Result<CookOutput, String> {
    let bytes = engine_fs::virtual_fs::read_file(context.source_path)
        .map_err(|error| format!("{}: {error}", context.source_path.display()))?;
    Ok(CookOutput::single(CookedFile {
        path: context.content_path.to_path_buf(),
        bytes,
    }))
}

/// Copy every file in a folder-based asset while keeping paths relative to
/// the asset root. The dependency callback registered for that file type
/// reports references contained in its files.
pub fn copy_folder_for_cook(context: &CookContext<'_>) -> Result<CookOutput, String> {
    fn visit(
        source_root: &Path,
        current: &Path,
        content_root: &Path,
        files: &mut Vec<CookedFile>,
    ) -> Result<(), String> {
        let entries = engine_fs::virtual_fs::list_dir(current)
            .map_err(|error| format!("{}: {error}", current.display()))?;
        for entry in entries {
            let source = current.join(&entry.name);
            if entry.is_dir {
                visit(source_root, &source, content_root, files)?;
                continue;
            }
            let relative = source
                .strip_prefix(source_root)
                .map_err(|error| format!("{}: {error}", source.display()))?;
            let bytes = engine_fs::virtual_fs::read_file(&source)
                .map_err(|error| format!("{}: {error}", source.display()))?;
            files.push(CookedFile {
                path: content_root.join(relative),
                bytes,
            });
        }
        Ok(())
    }

    let mut files = Vec::new();
    visit(
        context.source_path,
        context.source_path,
        context.content_path,
        &mut files,
    )?;
    if files.is_empty() {
        return Err(format!(
            "{} contains no files to cook",
            context.source_path.display()
        ));
    }
    Ok(CookOutput::new(files, Vec::new()))
}

/// Replaced with one RFC 3339 UTC timestamp when a file type's default content
/// is instantiated by the file manager.
pub const CREATION_TIMESTAMP_PLACEHOLDER: &str = "${creation_timestamp}";

/// Replaced with a UUID made for the new file when a file type's default content
/// is instantiated by the file manager. A UUID in the default content itself
/// would be that of every file made from it.
pub const NEW_ID_PLACEHOLDER: &str = "${new_id}";

// ============================================================================
// File Type Definitions
// ============================================================================

/// Defines the structure of a file type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileStructure {
    /// A single standalone file (e.g., script.rs)
    Standalone,

    /// A folder that appears as a file in the drawer (e.g., MyClass.class/)
    /// Contains the marker file name that identifies this folder as this type
    FolderBased {
        /// The marker file that must exist in the folder
        marker_file: String,
        /// Additional files/folders that should be created in a new instance
        template_structure: Vec<PathTemplate>,
    },
}

/// Template for creating files/folders in a folder-based file type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PathTemplate {
    /// Create a file with default content
    File { path: String, content: String },
    /// Create a folder
    Folder { path: String },
}

/// The category of level files: the editor's own and those of the level kinds
/// that plugins bring.
pub const LEVELS_CATEGORY: &str = "Levels";

/// Complete definition of a file type that a plugin supports.
#[derive(Debug, Clone)]
pub struct FileTypeDefinition {
    /// Unique identifier for this file type
    pub id: FileTypeId,

    /// File extension (without the dot, e.g., "rs" not ".rs")
    /// For folder-based files, this is the folder extension
    pub extension: String,

    /// Human-readable name for this file type
    pub display_name: String,

    /// Icon to show in the file drawer.
    #[cfg(feature = "editor")]
    pub icon: ui::IconName,

    /// Color for the icon.
    #[cfg(feature = "editor")]
    pub color: gpui::Hsla,

    /// Whether this is a standalone file or folder-based
    pub structure: FileStructure,

    /// Default content for new files (as JSON)
    /// For folder-based files, this is the content of the marker file.
    /// `Null` creates an empty file. The empty string marks a type that is
    /// only ever imported or produced, never created from the menu (FBX, PNG,
    /// native meshes); see [`FileTypeDefinition::is_creatable`].
    pub default_content: serde_json::Value,

    /// Optional category path for organizing in the create menu
    /// Examples: vec!["Data"], vec!["Data", "SQLite"], vec!["Scripts", "Web"]
    /// Leave empty for top-level menu items
    pub categories: Vec<String>,

    /// Optional project-relative directory where new assets of this type are
    /// created, regardless of the folder currently selected in the file manager.
    /// This is useful for project assets with a canonical location, such as
    /// type definitions under `types/traits`.
    pub creation_directory: Option<String>,

    /// Plugin-owned cook handler. Choose `copy_file_for_cook` for a runtime
    /// ready format, or provide the transformation owned by this file type.
    pub cook: CookCallback,
}

impl FileTypeDefinition {
    /// Whether the file manager offers to create files of this type. Types
    /// whose files are imported or produced by a tool (FBX, PNG, `.mesh`)
    /// register with an empty-string `default_content`, which would only
    /// write an invalid file.
    pub fn is_creatable(&self) -> bool {
        self.default_content != serde_json::Value::String(String::new())
    }

    /// Whether its files are levels, which a build cooks as such and never as
    /// assets.
    pub fn is_level(&self) -> bool {
        self.categories.iter().any(|name| name == LEVELS_CATEGORY)
    }

    /// Whether its files are text that a person writes, such as code and
    /// notes: a new one starts with a line of text, where that of an asset
    /// has data, or nothing.
    pub fn is_written_text(&self) -> bool {
        self.is_creatable() && self.default_content.is_string()
    }
}

/// What the placeholders in the content of one new asset stand for: it, and
/// not the moment its editor registered.
struct NewAsset {
    created_at: String,
    id: String,
}

impl NewAsset {
    fn new() -> Self {
        Self {
            created_at: chrono::Utc::now().to_rfc3339(),
            id: uuid::Uuid::new_v4().to_string(),
        }
    }

    /// Replace the texts in `value` that are a placeholder.
    fn fill(&self, value: &mut serde_json::Value) {
        match value {
            serde_json::Value::String(text) if text == CREATION_TIMESTAMP_PLACEHOLDER => {
                text.clone_from(&self.created_at);
            }
            serde_json::Value::String(text) if text == NEW_ID_PLACEHOLDER => {
                text.clone_from(&self.id);
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    self.fill(item);
                }
            }
            serde_json::Value::Object(fields) => {
                for field in fields.values_mut() {
                    self.fill(field);
                }
            }
            _ => {}
        }
    }

    /// Replace the placeholders in the text of a template file.
    fn fill_text(&self, text: &str) -> String {
        text.replace(CREATION_TIMESTAMP_PLACEHOLDER, &self.created_at)
            .replace(NEW_ID_PLACEHOLDER, &self.id)
    }
}

impl FileTypeDefinition {
    /// The folder a new asset of this type goes in: the type's
    /// `creation_directory` under `project_root` when it has one, otherwise
    /// `selected_folder`.
    pub fn creation_folder(
        &self,
        project_root: Option<&Path>,
        selected_folder: Option<&Path>,
    ) -> Result<PathBuf, String> {
        use std::path::Component;
        let Some(directory) = self.creation_directory.as_deref() else {
            return selected_folder
                .map(Path::to_path_buf)
                .ok_or_else(|| "no folder given to create the asset in".to_string());
        };
        let relative = PathBuf::from(directory);
        if relative.is_absolute()
            || relative.components().any(|component| {
                matches!(
                    component,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )
            })
        {
            return Err(format!(
                "asset creation directory '{directory}' must be project-relative"
            ));
        }
        let root = project_root
            .ok_or_else(|| "cannot create this asset without an open project".to_string())?;
        Ok(join_path(root, directory))
    }

    /// The `number`th path [`Self::create_asset`] tries in `folder`:
    /// `New<DisplayName>.<ext>`, then numbered; `name` replaces
    /// `New<DisplayName>`. Asks the disk nothing.
    pub fn asset_path(&self, folder: &Path, name: Option<&str>, number: usize) -> PathBuf {
        let stem = match name {
            Some(name) => name.to_string(),
            None => format!("New{}", self.display_name.replace(' ', "")),
        };
        let ext = &self.extension;
        match number {
            0 => join_path(folder, &format!("{stem}.{ext}")),
            number => join_path(folder, &format!("{stem}_{number}.{ext}")),
        }
    }

    /// Create a new asset of this type in `folder`, exactly as the file
    /// manager's New menu does: `New<DisplayName>.<ext>`, numbered when the
    /// name is taken, with the type's default content and, for a folder-based
    /// type, its marker file and template structure. `name` replaces
    /// `New<DisplayName>` as the stem when given (still numbered on a clash).
    /// Returns the path created.
    ///
    /// `taken` says which other paths are not free, though nothing is there.
    pub fn create_asset(
        &self,
        folder: &Path,
        name: Option<&str>,
        mut taken: impl FnMut(&Path) -> bool,
    ) -> Result<PathBuf, String> {
        if !self.is_creatable() {
            return Err(format!(
                "'{}' files are imported or produced by a tool, not created empty",
                self.display_name
            ));
        }
        let new = NewAsset::new();
        let mut default_content = self.default_content.clone();
        new.fill(&mut default_content);

        let mut counter = 0;
        let mut path = self.asset_path(folder, name, counter);
        while engine_fs::virtual_fs::exists(&path).unwrap_or(false) || taken(&path) {
            counter += 1;
            path = self.asset_path(folder, name, counter);
        }

        let content = |value: &serde_json::Value| -> Vec<u8> {
            if value.is_null() {
                Vec::new()
            } else {
                serde_json::to_string_pretty(value)
                    .unwrap_or_default()
                    .into_bytes()
            }
        };
        let fs_error = |error: &dyn std::fmt::Display| error.to_string();
        match &self.structure {
            FileStructure::Standalone => {
                if let Some(parent) = path.parent() {
                    engine_fs::virtual_fs::create_dir_all(parent).map_err(|e| fs_error(&e))?;
                }
                engine_fs::virtual_fs::save_file(&path, &content(&default_content))
                    .map_err(|e| fs_error(&e))?;
            }
            FileStructure::FolderBased {
                marker_file,
                template_structure,
            } => {
                engine_fs::virtual_fs::create_dir_all(&path).map_err(|e| fs_error(&e))?;
                engine_fs::virtual_fs::save_file(
                    &path.join(marker_file),
                    &content(&default_content),
                )
                .map_err(|e| fs_error(&e))?;
                for template in template_structure {
                    match template {
                        PathTemplate::File {
                            path: relative,
                            content,
                        } => {
                            let target = path.join(relative);
                            if let Some(parent) = target.parent() {
                                engine_fs::virtual_fs::create_dir_all(parent)
                                    .map_err(|e| fs_error(&e))?;
                            }
                            let text = new.fill_text(content);
                            engine_fs::virtual_fs::save_file(&target, text.as_bytes())
                                .map_err(|e| fs_error(&e))?;
                        }
                        PathTemplate::Folder { path: relative } => {
                            engine_fs::virtual_fs::create_dir_all(&path.join(relative))
                                .map_err(|e| fs_error(&e))?;
                        }
                    }
                }
            }
        }
        Ok(path)
    }
}

/// Join like the file manager does: a cloud path keeps forward slashes.
fn join_path(base: &Path, component: &str) -> PathBuf {
    if engine_fs::is_cloud_path(base) {
        let text = base.to_string_lossy().replace('\\', "/");
        PathBuf::from(format!("{}/{}", text.trim_end_matches('/'), component))
    } else {
        base.join(component)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_content(default_content: serde_json::Value) -> FileTypeDefinition {
        FileTypeDefinition {
            id: FileTypeId::new("x"),
            extension: "x".into(),
            display_name: "X".into(),
            #[cfg(feature = "editor")]
            icon: ui::IconName::Cube,
            #[cfg(feature = "editor")]
            color: gpui::Hsla::default(),
            structure: FileStructure::Standalone,
            default_content,
            categories: Vec::new(),
            creation_directory: None,
            cook: copy_file_for_cook,
        }
    }

    #[test]
    fn only_import_only_types_are_hidden_from_the_create_menu() {
        assert!(!with_content(serde_json::json!("")).is_creatable());
        assert!(
            with_content(serde_json::Value::Null).is_creatable(),
            "an empty file"
        );
        assert!(with_content(serde_json::json!("# notes\n")).is_creatable());
        assert!(with_content(serde_json::json!({ "nodes": [] })).is_creatable());
    }

    #[test]
    fn each_new_asset_has_one_id_of_its_own_in_all_its_files() {
        let folder = tempfile::tempdir().unwrap();
        let mut definition = with_content(serde_json::json!({
            "id": NEW_ID_PLACEHOLDER,
            "made": [CREATION_TIMESTAMP_PLACEHOLDER],
        }));
        definition.structure = FileStructure::FolderBased {
            marker_file: "x.json".into(),
            template_structure: vec![PathTemplate::File {
                path: "of.txt".into(),
                content: format!("of {NEW_ID_PLACEHOLDER}"),
            }],
        };
        let make = || {
            let path = definition
                .create_asset(folder.path(), None, |_| false)
                .unwrap();
            let text = std::fs::read_to_string(path.join("x.json")).unwrap();
            let marker: serde_json::Value = serde_json::from_str(&text).unwrap();
            let made = marker["made"][0].as_str().unwrap();
            assert!(chrono::DateTime::parse_from_rfc3339(made).is_ok(), "{made}");
            let id = marker["id"].as_str().unwrap().to_owned();
            assert!(uuid::Uuid::parse_str(&id).is_ok(), "{id}");
            let of = std::fs::read_to_string(path.join("of.txt")).unwrap();
            assert_eq!(of, format!("of {id}"));
            id
        };
        assert_ne!(make(), make());
    }

    #[test]
    fn only_a_type_that_starts_with_a_line_of_text_is_written_text() {
        assert!(with_content(serde_json::json!("# notes\n")).is_written_text());
        for content in [
            serde_json::json!(""),
            serde_json::Value::Null,
            serde_json::json!({ "nodes": [] }),
        ] {
            assert!(
                !with_content(content.clone()).is_written_text(),
                "{content}"
            );
        }
    }
}
