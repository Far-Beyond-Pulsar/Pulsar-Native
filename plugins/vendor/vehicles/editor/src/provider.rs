//! What the editor knows of the plugin's files: their type, the editor they
//! open in, and what a packaged game needs with them.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{App, AppContext as _, Window};
use plugin_editor_api::file_types::copy_file_for_cook;
use plugin_editor_api::{EditorId, EditorMetadata, FileStructure, FileTypeDefinition, FileTypeId};
use plugin_manager::{BuiltinEditorProvider, EditorContext};
use rust_i18n::t;
use ui::IconName;
use ui::dock::PanelView;
use vehicles_assets::{WHEEL_EXTENSION, WheelFile};

use crate::wheel::{EDITOR, WheelEditor};

pub const PROVIDER: &str = "vehicle-files";

const WHEEL_FILE: &str = "vehicle_wheel";
pub(crate) const WHEEL_ICON: IconName = IconName::Circle;

/// Opens the plugin's files. The root crate registers it.
pub struct VehicleFilesProvider {
    /// The package that registers it: it owns the 3D views' renderers.
    pub origin: &'static str,
}

impl BuiltinEditorProvider for VehicleFilesProvider {
    fn provider_id(&self) -> &str {
        PROVIDER
    }

    fn file_types(&self) -> Vec<FileTypeDefinition> {
        vec![FileTypeDefinition {
            id: FileTypeId::new(WHEEL_FILE),
            extension: WHEEL_EXTENSION.to_owned(),
            display_name: t!("Vehicles.Wheel.FileType").to_string(),
            icon: WHEEL_ICON,
            color: gpui::rgb(0x4A_DE80).into(),
            structure: FileStructure::Standalone,
            default_content: serde_json::to_value(WheelFile::default()).unwrap_or_default(),
            creation_directory: None,
            // Its references are found by the plugin's `AssetIdReader`.
            cook: copy_file_for_cook,
            categories: vec![t!("Vehicles.Category").to_string()],
        }]
    }

    fn editors(&self) -> Vec<EditorMetadata> {
        vec![EditorMetadata {
            id: EditorId::new(EDITOR),
            display_name: t!("Vehicles.Wheel.Editor").to_string(),
            supported_file_types: vec![FileTypeId::new(WHEEL_FILE)],
        }]
    }

    fn can_handle(&self, editor_id: &EditorId) -> bool {
        editor_id.as_str() == EDITOR
    }

    fn create_editor(
        &self,
        file: PathBuf,
        context: &EditorContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Arc<dyn PanelView>, plugin_editor_api::PluginError> {
        let (root, undo) = (context.project_root.clone(), &context.services.undo);
        let origin = self.origin;
        let editor = cx.new(|cx| WheelEditor::new(file, root, Some(undo), origin, window, cx));
        Ok(Arc::new(editor))
    }
}
