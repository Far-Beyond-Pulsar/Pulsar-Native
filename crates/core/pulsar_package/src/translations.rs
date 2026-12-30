//! The game's translation files (`localization/<code>.json`), which ship
//! whole: no level or script names them.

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
        std::fs::write(folder.join("fr.json"), "{ nope").unwrap();
        let error = files(project.path()).unwrap_err().to_string();
        assert!(error.contains("localization/fr.json"), "{error}");
    }
}
