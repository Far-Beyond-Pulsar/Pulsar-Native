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
use vehicles_assets::{ENGINE_EXTENSION, EngineFile, WHEEL_EXTENSION, WheelFile};

use crate::common::document::Asset;
use crate::engine::{self, EngineEditor};
use crate::wheel::{self, WheelEditor};

pub const PROVIDER: &str = "vehicle-files";

pub(crate) const WHEEL_ICON: IconName = IconName::Circle;
pub(crate) const ENGINE_ICON: IconName = IconName::DashboardSpeed;

/// Opens the plugin's files. The root crate registers it.
pub struct VehicleFilesProvider {
    /// The package that registers it: it owns the 3D views' renderers.
    pub origin: &'static str,
}

/// A file type of the plugin and the editor it opens in.
struct Kind {
    file: &'static str,
    extension: &'static str,
    /// Locale keys.
    file_name: &'static str,
    editor_name: &'static str,
    editor: &'static str,
    icon: IconName,
    color: u32,
    new_file: fn() -> serde_json::Value,
}

fn new_file<A: Asset>() -> serde_json::Value {
    serde_json::to_value(A::default()).unwrap_or_default()
}

const KINDS: [Kind; 2] = [
    Kind {
        file: "vehicle_wheel",
        extension: WHEEL_EXTENSION,
        file_name: "Vehicles.Wheel.FileType",
        editor_name: "Vehicles.Wheel.Editor",
        editor: wheel::EDITOR,
        icon: WHEEL_ICON,
        color: 0x004A_DE80,
        new_file: new_file::<WheelFile>,
    },
    Kind {
        file: "vehicle_engine",
        extension: ENGINE_EXTENSION,
        file_name: "Vehicles.Engine.FileType",
        editor_name: "Vehicles.Engine.Editor",
        editor: engine::EDITOR,
        icon: ENGINE_ICON,
        color: 0x00F9_7316,
        new_file: new_file::<EngineFile>,
    },
];

impl BuiltinEditorProvider for VehicleFilesProvider {
    fn provider_id(&self) -> &str {
        PROVIDER
    }

    fn file_types(&self) -> Vec<FileTypeDefinition> {
        let types = KINDS.into_iter().map(|kind| FileTypeDefinition {
            id: FileTypeId::new(kind.file),
            extension: kind.extension.to_owned(),
            display_name: t!(kind.file_name).to_string(),
            icon: kind.icon,
            color: gpui::rgb(kind.color).into(),
            structure: FileStructure::Standalone,
            default_content: (kind.new_file)(),
            creation_directory: None,
            // Its references are found by the plugin's `AssetIdReader`.
            cook: copy_file_for_cook,
            categories: vec![t!("Vehicles.Category").to_string()],
        });
        types.collect()
    }

    fn editors(&self) -> Vec<EditorMetadata> {
        let editors = KINDS.into_iter().map(|kind| EditorMetadata {
            id: EditorId::new(kind.editor),
            display_name: t!(kind.editor_name).to_string(),
            supported_file_types: vec![FileTypeId::new(kind.file)],
        });
        editors.collect()
    }

    fn can_handle(&self, editor_id: &EditorId) -> bool {
        KINDS.iter().any(|kind| kind.editor == editor_id.as_str())
    }

    fn create_editor(
        &self,
        file: PathBuf,
        context: &EditorContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Arc<dyn PanelView>, plugin_editor_api::PluginError> {
        let (root, undo) = (context.project_root.clone(), &context.services.undo);
        // By the file: a tab is restored with its path.
        let is_engine = file.extension().is_some_and(|e| e == ENGINE_EXTENSION);
        Ok(if is_engine {
            Arc::new(cx.new(|cx| EngineEditor::new(file, root, Some(undo), window, cx)))
        } else {
            let origin = self.origin;
            Arc::new(cx.new(|cx| WheelEditor::new(file, root, Some(undo), origin, window, cx)))
        })
    }
}
