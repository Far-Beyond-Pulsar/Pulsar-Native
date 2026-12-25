//! The editor provider: the `.sprite` file type and the editor that opens it.

use crate::panel::SpriteEditor;
use gpui::{App, AppContext as _, Window};
use plugin_editor_api::*;
use plugin_manager::{BuiltinEditorProvider, EditorContext};
use rust_i18n::t;
use std::path::PathBuf;
use std::sync::Arc;
use ui::dock::PanelView;

/// The provider's id (the registration's).
pub const PROVIDER_ID: &str = "com.pulsar.sprite-editor";
const EDITOR_ID: &str = "sprite-editor";

/// Opens `.sprite` files in the sprite editor.
pub struct SpriteEditorProvider;

impl SpriteEditorProvider {
    /// The registration's factory.
    pub fn create() -> Arc<dyn BuiltinEditorProvider> {
        Arc::new(Self)
    }
}

/// What a newly created `.sprite` file holds: an empty 32x32 sprite.
fn default_content() -> serde_json::Value {
    sprite_format::Sprite::new(32, 32)
        .ok()
        .and_then(|s| sprite_format::io::to_bytes(&s).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_else(|| serde_json::json!({}))
}

impl BuiltinEditorProvider for SpriteEditorProvider {
    fn provider_id(&self) -> &str {
        PROVIDER_ID
    }

    fn file_types(&self) -> Vec<FileTypeDefinition> {
        vec![FileTypeDefinition {
            id: FileTypeId::new(sprite_format::EXTENSION),
            extension: sprite_format::EXTENSION.to_owned(),
            display_name: "Sprite".to_string(),
            icon: ui::IconName::EditPencil,
            color: gpui::rgb(0xF59E0B).into(),
            structure: FileStructure::Standalone,
            default_content: default_content(),
            creation_directory: None,
            cook: plugin_editor_api::file_types::copy_file_for_cook,
            categories: vec!["2D".to_owned(), "Textures".to_owned()],
        }]
    }

    fn editors(&self) -> Vec<EditorMetadata> {
        vec![EditorMetadata {
            id: EditorId::new(EDITOR_ID),
            display_name: "Sprite Editor".to_string(),
            supported_file_types: vec![FileTypeId::new(sprite_format::EXTENSION)],
        }]
    }

    fn can_handle(&self, editor_id: &EditorId) -> bool {
        editor_id.as_str() == EDITOR_ID
    }

    fn create_editor(
        &self,
        file_path: PathBuf,
        editor_context: &EditorContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Arc<dyn PanelView>, PluginError> {
        let bytes = engine_fs::virtual_fs::read_file(&file_path).ok();
        let document =
            sprite_format::document::Document::from_file(Some(&file_path), bytes.as_deref())
                .map_err(|message| PluginError::Other {
                    message: t!(
                        "Sprite.Error.Open",
                        path = format!("{file_path:?}"),
                        error = message
                    )
                    .to_string(),
                })?;
        let undo = editor_context.services.undo.clone();
        let readable = bytes.is_some();
        let panel = cx.new(|cx| {
            let mut editor = SpriteEditor::new(document, undo, window, cx);
            editor.shareable = readable;
            editor
        });
        Ok(Arc::new(panel))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offers_the_sprite_file_type_with_a_valid_default() {
        let types = SpriteEditorProvider.file_types();
        assert_eq!(types.len(), 1);
        assert_eq!(types[0].extension, "sprite");
        let bytes = serde_json::to_vec(&types[0].default_content).unwrap();
        let s = sprite_format::io::from_bytes(&bytes).unwrap();
        assert_eq!((s.width, s.height), (32, 32));
    }
}
