//! What packaging ships with a sprite.

use plugin_editor_api::file_types::{copy_file_for_cook, CookContext, CookOutput};
use sprite_format::document::Document;

/// A sprite needs the sheet saved beside it, which is the picture a game
/// draws. The sprite does not name it: its name is made from the sprite's.
pub fn sprite(context: &CookContext<'_>) -> Result<CookOutput, String> {
    let mut cooked = copy_file_for_cook(context)?;
    let sheet = Document::sheet_path(context.source_path);
    cooked
        .dependencies
        .push(sheet.to_string_lossy().into_owned());
    Ok(cooked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn a_sprite_asks_for_its_sheet() {
        let project = tempfile::tempdir().unwrap();
        let source_path = &project.path().join("hero.sprite");
        std::fs::write(source_path, b"{}").unwrap();
        let cooked = sprite(&CookContext {
            project_root: project.path(),
            source_path,
            content_path: Path::new("assets/hero.sprite"),
            optimization: Default::default(),
        })
        .unwrap();
        assert_eq!(cooked.files.len(), 1);
        let sheet = project.path().join("hero.sheet.png");
        assert_eq!(cooked.dependencies, [sheet.to_string_lossy()]);
    }
}
