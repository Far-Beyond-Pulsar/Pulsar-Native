//! The translation files of a project.

use std::path::{Path, PathBuf};

use engine_fs::virtual_fs;

use crate::Table;

/// The project's folder of translation files, one `<code>.json` a language.
pub const FOLDER: &str = "localization";

/// The languages a project has files for. The files are read when asked for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Files {
    folder: PathBuf,
    codes: Vec<String>,
}

impl Files {
    /// The translation files of the project at `root` (a packaged game's
    /// content folder too). Empty when it has none.
    pub fn of(root: &Path) -> Self {
        let folder = root.join(FOLDER);
        let mut codes: Vec<String> = if virtual_fs::is_dir(&folder) {
            virtual_fs::list_dir(&folder)
                .inspect_err(|error| {
                    tracing::error!("the translations in {FOLDER}/ cannot be listed: {error:#}");
                })
                .unwrap_or_default()
                .into_iter()
                .filter(|entry| !entry.is_dir)
                .filter_map(|entry| Some(entry.name.strip_suffix(".json")?.to_owned()))
                .collect()
        } else {
            Vec::new()
        };
        codes.sort_unstable();
        Self { folder, codes }
    }

    /// The codes of the languages, sorted.
    pub fn codes(&self) -> &[String] {
        &self.codes
    }

    pub fn is_empty(&self) -> bool {
        self.codes.is_empty()
    }

    pub(crate) fn folder(&self) -> &Path {
        &self.folder
    }

    /// The file of the language `code`.
    pub fn path(&self, code: &str) -> PathBuf {
        self.folder.join(format!("{code}.json"))
    }

    /// Read the file of `code`, one of [`codes`](Self::codes).
    pub fn read(&self, code: &str) -> Result<Table, String> {
        virtual_fs::read_to_string(&self.path(code))
            .map_err(|error| format!("{error:#}"))
            .and_then(|text| Table::parse(&text))
            .map_err(|error| format!("{FOLDER}/{code}.json: {error}"))
    }
}
