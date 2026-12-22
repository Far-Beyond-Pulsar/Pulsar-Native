//! The ids the cook resolves: which project file carries each one.
//!
//! Three sources, so that any kind of asset is found: the project's file
//! index (what the editor recorded, and `.pulsar/asset_ids.json`); the
//! plugins' [`AssetIdReader`]s, which read the files themselves; and, for the
//! other file types' JSON files, the top-level `id` they carry. A reader's
//! word beats the index for the kind it handles.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use engine_fs::virtual_fs;
use pulsar_content::AssetIdReader;

use crate::cook::canonical;

/// Which file carries which id.
#[derive(Debug, Default)]
pub struct IdTable {
    /// Id (as [`normalize`]d) -> the files carrying it.
    by_id: BTreeMap<String, BTreeSet<PathBuf>>,
    /// File -> asset kind (`""` for none) -> the id as written.
    by_path: BTreeMap<PathBuf, BTreeMap<String, String>>,
    /// What the files a reader handles say about their references.
    references: BTreeMap<PathBuf, FileReferences>,
}

/// What a file's reader said it names.
#[derive(Debug, Default)]
pub struct FileReferences {
    /// [`FileAssetId::references`](pulsar_content::FileAssetId::references).
    pub needs: Vec<Vec<String>>,
    /// The [`FileAssetId::editor_only`](pulsar_content::FileAssetId::editor_only)
    /// ids, normalized.
    pub editor_only: BTreeSet<String>,
}

/// An id in one spelling: trimmed, braces off, lower case.
pub(crate) fn normalize(id: &str) -> String {
    id.trim()
        .trim_matches(|c| c == '{' || c == '}')
        .to_ascii_lowercase()
}

impl IdTable {
    /// The ids of `project`'s files. Files with an extension of
    /// `file_extensions` that no reader handles are read for a top-level
    /// `id`. A folder counts only when its extension is in
    /// `folder_extensions` (a folder asset the cook can copy). Files
    /// that could not be read are added to `warnings`.
    pub fn collect(
        project: &Path,
        readers: &[&AssetIdReader],
        file_extensions: &BTreeSet<String>,
        folder_extensions: &BTreeSet<String>,
        warnings: &mut Vec<String>,
    ) -> Self {
        let project = canonical(project);
        let mut table = Self::default();
        let read_kinds = table.read_files(&project, readers, file_extensions, warnings);
        match engine_fs::open_project_file_index(&project).and_then(|index| match index {
            Some(index) => index.all_asset_ids(),
            None => Ok(Vec::new()),
        }) {
            Ok(rows) => {
                for (kind, id, path) in rows {
                    let is_asset = virtual_fs::is_file(&path)
                        || (virtual_fs::is_dir(&path)
                            && extension(&path).is_some_and(|e| folder_extensions.contains(&e)));
                    let path = canonical(&path);
                    let superseded = read_kinds
                        .get(&path)
                        .is_some_and(|kinds| kinds.contains(kind.as_str()));
                    if is_asset && !superseded {
                        table.insert(&kind, &id, path);
                    }
                }
            }
            Err(error) => warnings.push(format!(
                "the project file index is unavailable ({error:#}); assets the editor gave an id may not ship"
            )),
        }
        table
    }

    /// Ask the readers about every file of theirs, and the other files for
    /// their `id`; returns the kinds the readers read from each.
    fn read_files(
        &mut self,
        project: &Path,
        readers: &[&AssetIdReader],
        file_extensions: &BTreeSet<String>,
        warnings: &mut Vec<String>,
    ) -> BTreeMap<PathBuf, BTreeSet<&'static str>> {
        let mut read_kinds: BTreeMap<PathBuf, BTreeSet<&'static str>> = BTreeMap::new();
        let entries = match virtual_fs::manifest(project) {
            Ok(entries) => entries,
            Err(error) => {
                warnings.push(format!("cannot list the project: {error:#}"));
                return read_kinds;
            }
        };
        for entry in entries.into_iter().filter(|e| !e.is_dir) {
            let skipped = Path::new(&entry.path).components().any(|c| {
                let name = c.as_os_str().to_string_lossy();
                name == ".pulsar" || engine_fs::is_unindexed_dir(&name)
            });
            if skipped {
                continue;
            }
            let path = project.join(&entry.path);
            let Some(extension) = extension(&path) else {
                continue;
            };
            let mut handled = readers
                .iter()
                .filter(|r| r.extension.eq_ignore_ascii_case(&extension))
                .peekable();
            if handled.peek().is_none() {
                if file_extensions.contains(&extension) {
                    if let Some(id) = json_id(&path) {
                        self.insert("", &id, canonical(&path));
                    }
                }
                continue;
            }
            for reader in handled {
                let read = virtual_fs::read_file(&path)
                    .map_err(|error| format!("{error:#}"))
                    .and_then(|bytes| (reader.read)(&bytes));
                match read {
                    Ok(file) => {
                        let path = canonical(&path);
                        self.insert(reader.kind, &file.id, path.clone());
                        read_kinds
                            .entry(path.clone())
                            .or_default()
                            .insert(reader.kind);
                        let references = self.references.entry(path).or_default();
                        references.needs.extend(file.references);
                        references
                            .editor_only
                            .extend(file.editor_only.iter().map(|id| normalize(id)));
                    }
                    // A plugin's folder is its own to repair, not the
                    // project's to be told about on every cook.
                    Err(_) if Path::new(&entry.path).starts_with(virtual_fs::PLUGINS_FOLDER) => {}
                    Err(error) => warnings.push(format!(
                        "cannot read the asset id of {}: {error}",
                        entry.path
                    )),
                }
            }
        }
        read_kinds
    }

    fn insert(&mut self, kind: &str, id: &str, path: PathBuf) {
        let key = normalize(id);
        // Shorter strings are names, not ids: `root` must not turn every
        // string of that spelling into a reference.
        if key.len() < 32 {
            return;
        }
        self.by_id.entry(key).or_default().insert(path.clone());
        self.by_path
            .entry(path)
            .or_default()
            .insert(kind.to_owned(), id.to_owned());
    }

    /// Whether some file carries `value` as its id.
    pub fn is_id(&self, value: &str) -> bool {
        value.len() >= 32 && self.by_id.contains_key(&normalize(value))
    }

    /// The file carrying `id`. `None` when none does, or several do (as the
    /// editor resolves it). A copy in the project beats the one in a plugin's
    /// folder it was made from.
    pub fn file(&self, project: &Path, id: &str) -> Option<&Path> {
        let paths = self.by_id.get(&normalize(id))?;
        let plugins = project.join(virtual_fs::PLUGINS_FOLDER);
        let mut own = paths.iter().filter(|p| !p.starts_with(&plugins));
        match (own.next(), own.next()) {
            (Some(path), None) => Some(path),
            (Some(_), Some(_)) => None,
            (None, _) => (paths.len() == 1)
                .then(|| paths.iter().next())
                .flatten()
                .map(PathBuf::as_path),
        }
    }

    /// The `(kind, id)`s of the file at `path`.
    pub fn ids_of(&self, path: &Path) -> impl Iterator<Item = (&str, &str)> {
        self.by_path
            .get(path)
            .into_iter()
            .flatten()
            .map(|(kind, id)| (kind.as_str(), id.as_str()))
    }

    /// What the file at `path` names, when a reader read it.
    pub fn references_of(&self, path: &Path) -> Option<&FileReferences> {
        self.references.get(path)
    }
}

/// The top-level `id` of the JSON object in `path`, if it is one. A binary
/// file is told apart by its first bytes and not read further.
fn json_id(path: &Path) -> Option<String> {
    let start = virtual_fs::read_file_prefix(path, 16).ok()?;
    if start.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
        return None;
    }
    let value: serde_json::Value =
        serde_json::from_slice(&virtual_fs::read_file(path).ok()?).ok()?;
    value.get("id")?.as_str().map(str::to_owned)
}

fn extension(path: &Path) -> Option<String> {
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
}
