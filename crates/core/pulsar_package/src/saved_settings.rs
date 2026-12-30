//! The project's saved settings, which ship as they are, and the files they
//! name, which ship with them.

use std::path::Path;

use engine_fs::virtual_fs;
use engine_state::settings::{FieldType, NS_PROJECT};
use pulsar_content::ENGINE_SETTINGS_DIR;
use pulsar_settings::project::localization;

use crate::PackageError;

/// The settings saved from the editor's Project Settings
/// ([`ENGINE_SETTINGS_DIR`]: the renderer's, its features'), content-relative,
/// as the game loads them.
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
                files.push((rel, bytes));
            }
        }
    }
    files.sort_unstable();
    Ok(files)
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
        let owner = rel
            .strip_prefix(ENGINE_SETTINGS_DIR)
            .and_then(|rel| rel.trim_start_matches('/').strip_suffix(".toml"));
        let text = std::str::from_utf8(bytes).unwrap_or_default();
        // A file the game cannot read either, which then runs on the defaults.
        let (Some(owner), Ok(saved)) = (owner, text.parse::<toml::Table>()) else {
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
    use super::*;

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
