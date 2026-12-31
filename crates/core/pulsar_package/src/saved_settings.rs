//! The project's saved settings, which ship without those that are only the
//! developer's, and the files they name, which ship with them.

use std::path::Path;

use engine_fs::virtual_fs;
use engine_state::settings::{FieldType, NS_PROJECT};
use engine_state::unreadable_settings;
use pulsar_content::ENGINE_SETTINGS_DIR;
use pulsar_settings::project::{localization, TAG_NOT_SHIPPED};

use crate::PackageError;

/// The settings saved from the editor's Project Settings
/// ([`ENGINE_SETTINGS_DIR`]: the renderer's, its features'), content-relative,
/// as the game loads them. What a setting tagged [`TAG_NOT_SHIPPED`] holds is
/// left out. A file that cannot be read stops the build: the game would run on
/// the defaults without a word.
pub fn files(project: &Path) -> Result<Vec<(String, Vec<u8>)>, PackageError> {
    let failed = |rel: &str, e: &dyn std::fmt::Display| {
        PackageError::Cook(format!("project settings {rel}: {e}"))
    };
    let mut files = Vec::new();
    let mut dirs = vec![ENGINE_SETTINGS_DIR.to_owned()];
    while let Some(dir) = dirs.pop() {
        let path = project.join(&dir);
        if !virtual_fs::is_dir(&path) {
            continue;
        }
        for entry in virtual_fs::list_dir(&path).map_err(|e| failed(&dir, &e))? {
            let rel = format!("{dir}/{}", entry.name);
            if entry.is_dir {
                dirs.push(rel);
            } else if entry.name.ends_with(".toml") {
                let bytes =
                    virtual_fs::read_file(&project.join(&rel)).map_err(|e| failed(&rel, &e))?;
                let shipped = without_developers_own(&rel, bytes)?;
                files.push((rel, shipped));
            }
        }
    }
    files.sort_unstable();
    Ok(files)
}

/// The owner whose settings the file `rel` holds.
fn owner_of(rel: &str) -> Option<&str> {
    rel.strip_prefix(ENGINE_SETTINGS_DIR)?
        .trim_start_matches('/')
        .strip_suffix(".toml")
}

/// The settings file `rel` as the game gets it.
fn without_developers_own(rel: &str, bytes: Vec<u8>) -> Result<Vec<u8>, PackageError> {
    let mut saved = unreadable_settings::parse(Path::new(rel), &bytes)
        .map_err(|error| PackageError::Project(error.to_string()))?;
    let config = engine_state::settings::global_config();
    pulsar_settings::register_all_settings(config);
    let own: Vec<String> = owner_of(rel)
        .and_then(|owner| config.list_settings(NS_PROJECT, owner))
        .into_iter()
        .flatten()
        .filter(|setting| setting.tags.iter().any(|tag| tag == TAG_NOT_SHIPPED))
        .map(|setting| setting.key)
        .collect();
    let before = saved.len();
    saved.retain(|key, _| !own.iter().any(|own| own == key));
    Ok(match saved.len() == before {
        true => bytes,
        false => saved.to_string().into_bytes(),
    })
}

/// The language the game's texts are written in, by the saved settings in
/// `files`.
pub fn source_language(files: &[(String, Vec<u8>)]) -> String {
    let rel = format!("{ENGINE_SETTINGS_DIR}/{}.toml", localization::OWNER);
    files
        .iter()
        .find(|(name, _)| *name == rel)
        .and_then(|(_, bytes)| std::str::from_utf8(bytes).ok()?.parse::<toml::Table>().ok())
        .and_then(|saved| Some(saved.get("source_language")?.as_str()?.trim().to_owned()))
        .filter(|code| !code.is_empty())
        .unwrap_or_else(|| localization::DEFAULT_SOURCE_LANGUAGE.to_owned())
}

/// The files the saved settings in `files` name: the value of every project
/// setting declared as a path to a file (the physics' collision layers), as
/// `(setting, value)`.
pub fn named_files(files: &[(String, Vec<u8>)]) -> Vec<(String, String)> {
    let config = engine_state::settings::global_config();
    pulsar_settings::register_all_settings(config);
    let mut named = Vec::new();
    for (rel, bytes) in files {
        let text = std::str::from_utf8(bytes).unwrap_or_default();
        let (Some(owner), Ok(saved)) = (owner_of(rel), text.parse::<toml::Table>()) else {
            continue;
        };
        let declared = config.list_settings(NS_PROJECT, owner);
        for setting in declared.into_iter().flatten() {
            let is_file = matches!(
                setting.field_type,
                Some(FieldType::PathSelector { directory: false })
            );
            let value = saved.get(&setting.key).and_then(toml::Value::as_str);
            if let Some(value) = value.filter(|value| is_file && !value.trim().is_empty()) {
                named.push((format!("{rel} {}", setting.key), value.to_owned()));
            }
        }
    }
    named
}

#[cfg(test)]
mod tests {
    use engine_state::settings::{NamespaceSchema, SchemaEntry};

    use super::*;

    #[test]
    fn the_developers_own_settings_do_not_ship() {
        let config = engine_state::settings::global_config();
        let text = |tag: &str| SchemaEntry::new("", "").tag(tag);
        config
            .register(
                NS_PROJECT,
                "saved_settings_test",
                NamespaceSchema::new("Test", "")
                    .setting("sdk", text(TAG_NOT_SHIPPED))
                    .setting("app", text("other")),
            )
            .unwrap();
        let rel = format!("{ENGINE_SETTINGS_DIR}/saved_settings_test.toml");
        let ship = |text: &str| without_developers_own(&rel, text.as_bytes().to_vec()).unwrap();
        assert_eq!(ship("app = \"1\"\nsdk = \"C:/x\""), b"app = \"1\"\n");
        let kept = "# a note\napp = \"1\"";
        assert_eq!(ship(kept), kept.as_bytes());
    }

    #[test]
    fn a_settings_file_that_cannot_be_read_stops_the_build() {
        let project = tempfile::tempdir().unwrap();
        let dir = project.path().join(ENGINE_SETTINGS_DIR);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("fine.toml"), "a = 1\n").unwrap();
        assert_eq!(files(project.path()).unwrap().len(), 1);
        std::fs::write(dir.join("rendering.toml"), "a = 1\nb = \n").unwrap();
        let error = files(project.path()).unwrap_err().to_string();
        assert!(error.contains("rendering.toml, line 2: "), "{error}");
    }

    #[test]
    fn the_source_language_is_the_saved_one_else_the_default() {
        let file = |text: &str| {
            vec![(
                format!("{ENGINE_SETTINGS_DIR}/localization.toml"),
                text.as_bytes().to_vec(),
            )]
        };
        assert_eq!(source_language(&[]), "en");
        assert_eq!(source_language(&file("source_language = \"ja\"")), "ja");
        assert_eq!(source_language(&file("source_language = \" \"")), "en");
    }
}
