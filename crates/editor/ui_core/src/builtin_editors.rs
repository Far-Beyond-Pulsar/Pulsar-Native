//! Registration of the editors: the Level Editor, which is the editor's own,
//! and every linked one. Each plugin's editors (the code editor, the asset
//! viewer, animation, physics, input, widgets, tables, Matter, Blueprints,
//! render graphs, materials) are its own provider, submitted from its crate
//! (`plugin_manager::PluginEditorProvider`, gated by the plugin's
//! enablement); nothing here names a plugin.

use gpui::AppContext;
use gpui::{App, Window};
use plugin_editor_api::*;
use plugin_manager::{BuiltinEditorProvider, BuiltinEditorRegistry, EditorContext};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use ui::dock::PanelView;
use ui_level_editor::world_settings_data::settings_of_new_level;

// ---------------------------------------------------------------------------
// Level Editor — built-in provider
// ---------------------------------------------------------------------------

/// Opens `.level` and `.level.json` files in the Level Editor panel.
pub struct LevelEditorBuiltinProvider;

// The engine's own editor, linked like a plugin's (and listed in the
// catalog as the engine's).
plugin_manager::inventory::submit! {
    plugin_manager::PluginEditorProvider {
        origin: pulsar_plugins::engine_origin!(),
        id: "com.pulsar.level-editor",
        create: || Arc::new(LevelEditorBuiltinProvider),
    }
}

impl BuiltinEditorProvider for LevelEditorBuiltinProvider {
    fn provider_id(&self) -> &str {
        "com.pulsar.level-editor"
    }

    fn file_types(&self) -> Vec<FileTypeDefinition> {
        let mut types = vec![
            FileTypeDefinition {
                id: FileTypeId::new("level"),
                extension: "level".to_string(),
                display_name: "Pulsar Level".to_string(),
                icon: ui::IconName::Map,
                color: gpui::rgb(0x4CAF50).into(),
                structure: FileStructure::Standalone,
                default_content: serde_json::json!({
                    "version": "2.0",
                    "objects": [],
                    "metadata": {
                        "created": "",
                        "modified": "",
                        "editor_version": ""
                    },
                    "world_settings": settings_of_new_level()
                }),
                creation_directory: None,
                cook: plugin_editor_api::file_types::copy_file_for_cook,

                categories: vec![LEVELS_CATEGORY.to_string()],
            },
            FileTypeDefinition {
                id: FileTypeId::new("level.json"),
                extension: "level.json".to_string(),
                display_name: "Pulsar Level (JSON)".to_string(),
                icon: ui::IconName::Map,
                color: gpui::rgb(0x4CAF50).into(),
                structure: FileStructure::Standalone,
                default_content: serde_json::json!({
                    "version": "2.0",
                    "objects": [],
                    "metadata": {
                        "created": "",
                        "modified": "",
                        "editor_version": ""
                    },
                    "world_settings": settings_of_new_level()
                }),
                creation_directory: None,
                cook: plugin_editor_api::file_types::copy_file_for_cook,

                categories: vec![LEVELS_CATEGORY.to_string()],
            },
        ];
        // The kinds of level plugins bring: the same file, their extension
        // and the pipeline they run. A kind's new files start with the
        // objects it names (a 2D world: a camera), not empty.
        for kind in ui_level_editor::extend::level_kinds() {
            types.push(FileTypeDefinition {
                id: FileTypeId::new(kind.extension),
                extension: kind.extension.to_string(),
                display_name: (kind.display_name)(),
                icon: (kind.icon)(),
                color: gpui::rgb(kind.color).into(),
                structure: FileStructure::Standalone,
                default_content: serde_json::json!({
                    "version": "2.0",
                    "objects": (kind.default_objects)(),
                    "metadata": {
                        "created": "",
                        "modified": "",
                        "editor_version": ""
                    },
                    "world_settings": {
                        "render_pipeline": (kind.render_pipeline)(),
                        "pipeline_version": engine_backend::subsystems::render::helio_renderer::pipelines::PIPELINE_VERSION,
                    }
                }),
                creation_directory: None,
                cook: plugin_editor_api::file_types::copy_file_for_cook,
                categories: vec![LEVELS_CATEGORY.to_string()],
            });
        }
        types
    }

    fn editors(&self) -> Vec<EditorMetadata> {
        vec![EditorMetadata {
            id: EditorId::new("level-editor"),
            display_name: "Level Editor".into(),
            // The editor's own kinds and every enabled plugin's
            // (`ui_level_editor::extend::LevelKindRegistration`).
            supported_file_types: ["level", "level.json"]
                .into_iter()
                .map(FileTypeId::new)
                .chain(
                    ui_level_editor::extend::level_kinds()
                        .into_iter()
                        .map(|kind| FileTypeId::new(kind.extension)),
                )
                .collect(),
        }]
    }

    fn can_handle(&self, editor_id: &EditorId) -> bool {
        editor_id.as_str() == "level-editor"
    }

    fn ai_tools(&self) -> Vec<AiToolDefinition> {
        ui_level_editor::ai_tools::ai_tools()
    }

    fn capabilities_for_file(&self, file_path: &Path) -> Vec<String> {
        let is_level_file = file_path
            .file_name()
            .and_then(|name| name.to_str())
            .map(ui_level_editor::extend::is_level_file_name)
            .unwrap_or(false);

        if is_level_file {
            ui_level_editor::ai_tools::capabilities_for_file(file_path)
        } else {
            Vec::new()
        }
    }

    fn execute_ai_tool(
        &self,
        file_path: &Path,
        tool_name: &str,
        tool_args: JsonValue,
    ) -> Result<JsonValue, PluginError> {
        ui_level_editor::ai_tools::execute_ai_tool(file_path, tool_name, tool_args)
    }

    fn create_editor(
        &self,
        file_path: PathBuf,
        editor_context: &EditorContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Arc<dyn PanelView>, PluginError> {
        let undo = editor_context.services.undo.clone();
        let panel = cx.new(|cx| {
            let mut panel = match ui_level_editor::LevelEditorPanel::new_with_path(
                file_path.clone(),
                window,
                cx,
            ) {
                Ok(p) => p,
                Err(e) => {
                    tracing::error!("Failed to load level {:?}: {}", file_path, e);
                    ui_level_editor::LevelEditorPanel::new(window, cx)
                }
            };
            panel.set_undo_service(undo);
            panel
        });
        Ok(Arc::new(panel))
    }
}

// ---------------------------------------------------------------------------
// Registration
// ---------------------------------------------------------------------------

/// Register all built-in editors with the registry.
///
/// This should be called during application initialization,
/// before any files are opened.
pub fn register_all_builtin_editors(registry: &mut BuiltinEditorRegistry) {
    tracing::info!("Registering all built-in editors...");

    // The level editor (opens .level and .level.json files) and every
    // enabled plugin's editors, each submitted as a
    // `plugin_manager::PluginEditorProvider`.
    registry.register_linked();

    tracing::info!("Built-in editor registration complete");
}

#[cfg(test)]
mod tests {
    use super::*;
    use ui_level_editor::extend::LevelKindRegistration;

    pulsar_plugins::inventory::submit! {
        LevelKindRegistration {
            origin: pulsar_plugins::engine_origin!(),
            id: "test.world",
            extension: "testworld",
            display_name: || "Test World".to_string(),
            icon: || ui::IconName::Map,
            color: 0,
            camera_mode: || ui_level_editor::CameraMode::Front,
            camera_modes: || &[ui_level_editor::CameraMode::Front],
            default_objects: || serde_json::json!([]),
            render_pipeline: String::new,
            level_components: &[],
            build_panels: |_| Vec::new(),
        }
    }

    /// A build tells levels from assets by this.
    #[test]
    fn every_kind_of_level_is_a_level_to_a_build() {
        let types = LevelEditorBuiltinProvider.file_types();
        assert!(types.iter().any(|it| it.extension == "testworld"));
        for file_type in types {
            assert!(file_type.is_level(), "{}", file_type.extension);
        }
    }
}
