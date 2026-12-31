use gpui::*;
use schemars::JsonSchema;
use serde::Deserialize;

#[derive(Action, Clone, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager)]
pub struct NewFolder {
    #[serde(default)]
    pub folder_path: String,
}

#[derive(Action, Clone, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager)]
pub struct NewFile {
    #[serde(default)]
    pub folder_path: String,
}

#[derive(Action, Clone, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager)]
pub struct NewClass {
    #[serde(default)]
    pub folder_path: String,
}

/// Show only the files of one type (a `FileItem::display_name`), or all of
/// them when `kind` is empty.
#[derive(Action, Clone, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager)]
pub struct FilterByType {
    #[serde(default)]
    pub kind: String,
}

#[derive(Action, Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[action(namespace = file_manager)]
pub struct CreateAsset {
    #[serde(default)]
    pub file_type_id: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub extension: String,
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub default_content: serde_json::Value,
}

#[derive(Action, Clone, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager)]
pub struct DeleteItem {
    #[serde(default)]
    pub item_path: String,
}

#[derive(Action, Clone, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager)]
pub struct RenameItem {
    #[serde(default)]
    pub item_path: String,
}

#[derive(Action, Clone, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager)]
pub struct DuplicateItem {
    #[serde(default)]
    pub item_path: String,
}

/// Copy a read-only class folder — a plugin's `<Name>.class`, served from its
/// mount — into the project's classes directory as a new, editable class. The
/// copy gets a fresh class id; the plugin's original is untouched. Empty
/// `item_path`: the selection.
#[derive(Action, Clone, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager)]
pub struct CopyClassToProject {
    #[serde(default)]
    pub item_path: String,
}

#[derive(Action, Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager, no_json)]
pub struct CommitRename;

#[derive(Action, Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager, no_json)]
pub struct CancelRename;

#[derive(Action, Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager, no_json)]
pub struct RefreshFileManager;

#[derive(Action, Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager, no_json)]
pub struct CollapseAllFolders;

#[derive(Action, Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager, no_json)]
pub struct ExpandAllFolders;

#[derive(Action, Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager, no_json)]
pub struct ToggleHiddenFiles;

#[derive(Action, Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager, no_json)]
pub struct ToggleViewMode;

#[derive(Action, Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager, no_json)]
pub struct PopoutFileManager;

#[derive(Action, Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager, no_json)]
pub struct DockFileManager;

#[derive(Action, Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager, no_json)]
pub struct Copy;

#[derive(Action, Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager, no_json)]
pub struct Cut;

#[derive(Action, Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager, no_json)]
pub struct Paste;

#[derive(Action, Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager, no_json)]
pub struct SelectAll;

#[derive(Action, Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager, no_json)]
pub struct Delete;

#[derive(Action, Clone, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager)]
pub struct OpenInFileManager {
    #[serde(default)]
    pub item_path: String,
}

#[derive(Action, Clone, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager)]
pub struct OpenTerminalHere {
    #[serde(default)]
    pub folder_path: String,
}

/// Reimport a linked source, given the source or the native asset built from
/// it (empty: the selection).
#[derive(Action, Clone, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager)]
pub struct ReimportSource {
    #[serde(default)]
    pub item_path: String,
}

/// Export an asset as a standard file, through the exporter named (its id).
#[derive(Action, Clone, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager)]
pub struct ExportAsset {
    #[serde(default)]
    pub item_path: String,
    #[serde(default)]
    pub exporter: String,
}

/// Put the assets in a state of a plugin's switch (its id and the state's
/// index).
#[derive(Action, Clone, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager)]
pub struct SetAssetSwitch {
    #[serde(default)]
    pub switch: String,
    #[serde(default)]
    pub choice: usize,
    #[serde(default)]
    pub paths: Vec<String>,
}

/// Import an importable file that has no link, through the import
/// configurator (empty: the selection).
#[derive(Action, Clone, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager)]
pub struct ImportSource {
    #[serde(default)]
    pub item_path: String,
}

/// Drop a source's import link, keeping both files (empty: the selection).
#[derive(Action, Clone, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager)]
pub struct UnlinkSource {
    #[serde(default)]
    pub item_path: String,
}

#[derive(Action, Clone, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager)]
pub struct ValidateAsset {
    #[serde(default)]
    pub item_path: String,
}

#[derive(Action, Clone, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager)]
pub struct ToggleFavorite {
    #[serde(default)]
    pub item_path: String,
}

#[derive(Action, Clone, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager)]
pub struct ToggleGitignore {
    #[serde(default)]
    pub item_path: String,
}

#[derive(Action, Clone, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager)]
pub struct ToggleHidden {
    #[serde(default)]
    pub item_path: String,
}

#[derive(Action, Clone, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager)]
pub struct ShowReferences {
    #[serde(default)]
    pub item_path: String,
}

#[derive(Action, Clone, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager)]
pub struct ShowHistory {
    #[serde(default)]
    pub item_path: String,
}

#[derive(Action, Clone, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager)]
pub struct CheckMultiuserSync {
    #[serde(default)]
    pub item_path: String,
}

#[derive(Action, Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[action(namespace = file_manager)]
pub struct SetColorOverride {
    #[serde(default)]
    pub item_path: String,
    pub color: Option<ColorData>,
}

#[derive(Action, Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager, no_json)]
pub struct ToggleDeletedFiles;

#[derive(Action, Clone, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager)]
pub struct SelectDeletedCommit {
    #[serde(default)]
    pub commit: String,
}

#[derive(Action, Clone, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager)]
pub struct RestoreFile {
    #[serde(default)]
    pub item_path: String,
    #[serde(default)]
    pub commit: String,
}

/// Close the import window; its files are offered again next session.
#[derive(Action, Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager, no_json)]
pub struct CloseImportWindow;

/// Import the files checked in the import window.
#[derive(Action, Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[action(namespace = file_manager, no_json)]
pub struct StartImport;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
pub struct ColorData {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}
