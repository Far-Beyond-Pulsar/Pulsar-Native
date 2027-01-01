//! Asset ids a file carries in itself.
//!
//! Levels, classes and assets link each other by id. The editor learns which
//! file carries which id as it opens and saves them (the project file index).
//! Of files nothing has opened (a cloned project's, those a plugin brings) it
//! knows none, and neither does a cook. A plugin whose files carry their id
//! registers an [`AssetIdReader`] per file extension, from its root crate: the
//! editor asks it as it opens a project ([`index_asset_ids`]), the cook as it
//! packs one.

use std::path::{Path, PathBuf};

use rayon::prelude::*;

/// What one file says about itself.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FileAssetId {
    /// The id the file carries.
    pub id: String,
    /// The assets the game needs beside this one. Each entry lists the ways
    /// the file names one asset (an id, a project-relative path); the first
    /// that resolves is taken. Ids the cooked file holds as JSON strings are
    /// found without being listed; list what is not (a binary file's).
    pub references: Vec<Vec<String>>,
    /// Ids the file names that only an editor uses (a preview asset): they do
    /// not make the named asset ship.
    pub editor_only: Vec<String>,
}

/// Reads the id of files with one extension.
pub struct AssetIdReader {
    /// The package that submitted it (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    /// The asset kind the id is looked up under (`AssetKind::KIND`).
    pub kind: &'static str,
    /// The file extension, without the dot.
    pub extension: &'static str,
    /// The file's id and references, from its bytes.
    pub read: fn(&[u8]) -> Result<FileAssetId, String>,
}

impl pulsar_plugins::Contribution for AssetIdReader {
    const CATEGORY: &'static str = "asset.id_reader";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.extension.into()
    }

    fn label(&self) -> String {
        self.kind.into()
    }
}

pulsar_plugins::registration!(AssetIdReader);

/// What the files of one extension name, for the References view, the delete
/// warning and a cook, which ships it: a plugin whose binary files name assets
/// registers one. Unlike an [`AssetIdReader`] it says nothing about ids.
/// What it lists must come from that file alone: it is kept until the file
/// changes.
pub struct AssetReferenceReader {
    /// The package that submitted it (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    /// The file extension, without the dot.
    pub extension: &'static str,
    /// The assets the file at a path names, each by id or project-relative
    /// path; `None` when it cannot be read.
    pub read: fn(&Path) -> Option<Vec<String>>,
}

impl pulsar_plugins::Contribution for AssetReferenceReader {
    const CATEGORY: &'static str = "asset.reference_reader";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.extension.into()
    }
}

pulsar_plugins::registration!(AssetReferenceReader);

/// Files of one extension that a script may name by file name alone, as a
/// call that takes an animation's name does. A cook ships every one of them a
/// script's text matches, which it cannot tell from any other text otherwise.
pub struct ScriptNamedFiles {
    /// The package that submitted it (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    /// The file extension, without the dot.
    pub extension: &'static str,
}

impl pulsar_plugins::Contribution for ScriptNamedFiles {
    const CATEGORY: &'static str = "asset.script_named";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.extension.into()
    }
}

pulsar_plugins::registration!(ScriptNamedFiles);

/// Record in `project`'s file index the id of every file that carries one and
/// that the index has none for, so what links it finds it. It reads those
/// files: call it off the UI thread. Returns how many it recorded.
pub fn index_asset_ids(project: &Path) -> anyhow::Result<usize> {
    let Some(index) = engine_fs::open_project_file_index(project)? else {
        return Ok(0);
    };
    let mut recorded = 0;
    for reader in pulsar_plugins::registered::<AssetIdReader>() {
        let query = engine_fs::FileIndexQuery {
            extension: Some(reader.extension.to_owned()),
            ..Default::default()
        };
        let mut unknown: Vec<PathBuf> = Vec::new();
        for file in index.query(&query)? {
            let path = project.join(file.path.replace('/', std::path::MAIN_SEPARATOR_STR));
            if index
                .asset_ids_for_path_kind(&path, reader.kind)?
                .is_empty()
            {
                unknown.push(path);
            }
        }
        let read = |path: PathBuf| {
            let bytes = engine_fs::virtual_fs::read_file(&path).map_err(|e| e.to_string());
            match bytes.and_then(|bytes| (reader.read)(&bytes)) {
                Ok(file) => Some((path, file.id)),
                // Its editor says what is wrong with it.
                Err(error) => {
                    tracing::debug!(path = %path.display(), %error, "a file whose id cannot be read");
                    None
                }
            }
        };
        let ids: Vec<_> = unknown.into_par_iter().filter_map(read).collect();
        for (path, id) in ids {
            index.record_typed_asset_id(reader.kind, &id, &path)?;
            recorded += 1;
        }
    }
    Ok(recorded)
}
