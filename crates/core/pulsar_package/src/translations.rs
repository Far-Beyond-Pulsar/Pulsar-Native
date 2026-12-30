//! The game's translation files (`localization/<code>.json`) and the fonts of
//! its languages (`localization/fonts/`), which ship whole: no level or script
//! names them.

use std::path::Path;

use engine_fs::virtual_fs;
use pulsar_localization::Files;

use crate::PackageError;

/// Every translation file of `project`, content-relative, as the game reads
/// them. One that cannot be read stops the packaging: a game would show that
/// language's texts untranslated and tell nobody.
pub fn files(project: &Path) -> Result<Vec<(String, Vec<u8>)>, PackageError> {
    let files = Files::of(project);
    files
        .codes()
        .iter()
        .map(|code| {
            files.read(code).map_err(PackageError::Cook)?;
            let rel = format!("{}/{code}.json", pulsar_localization::FOLDER);
            let bytes = virtual_fs::read_file(&files.path(code))
                .map_err(|error| PackageError::Cook(format!("{rel}: {error:#}")))?;
            Ok((rel, bytes))
        })
        .collect()
}

/// The fonts of the languages `project` has, content-relative. `source` is the
/// language its texts are written in.
pub fn fonts(project: &Path, source: &str) -> Result<Vec<(String, Vec<u8>)>, PackageError> {
    let (folder, fonts) = (
        pulsar_localization::FOLDER,
        pulsar_localization::FONT_FOLDER,
    );
    Files::of(project)
        .fonts(source)
        .iter()
        .map(|font| {
            let bytes = font.read().map_err(PackageError::Cook)?;
            let rel = format!("{folder}/{fonts}/{}", font.name());
            tracing::info!(target: "pack", "{rel}: {} bytes", bytes.len());
            Ok((rel, bytes.into_owned()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_translation_ships_and_a_broken_one_stops_the_build() {
        let project = tempfile::tempdir().unwrap();
        assert!(files(project.path()).unwrap().is_empty());
        let folder = project.path().join(pulsar_localization::FOLDER);
        std::fs::create_dir_all(folder.join("fonts")).unwrap();
        std::fs::write(folder.join("de.json"), r#"{"Play": "Spielen"}"#).unwrap();
        std::fs::write(folder.join("notes.txt"), "for the translators").unwrap();
        let shipped = files(project.path()).unwrap();
        assert_eq!(shipped.len(), 1);
        assert_eq!(shipped[0].0, "localization/de.json");
        std::fs::write(folder.join("fonts/de.ttf"), "a font").unwrap();
        std::fs::write(folder.join("fonts/licence.txt"), "free").unwrap();
        let fonts = fonts(project.path(), "en").unwrap();
        assert_eq!(fonts.len(), 1);
        assert_eq!(fonts[0].0, "localization/fonts/de.ttf");
        std::fs::write(folder.join("fr.json"), "{ nope").unwrap();
        let error = files(project.path()).unwrap_err().to_string();
        assert!(error.contains("localization/fr.json"), "{error}");
    }
}
