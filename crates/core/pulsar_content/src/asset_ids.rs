//! Asset ids a file carries in itself.
//!
//! Levels, classes and assets link each other by id. The editor learns which
//! file carries which id as it opens and saves them (the project file index);
//! a cook of a project nothing has been opened in cannot. A plugin whose files
//! carry their id registers an [`AssetIdReader`] per file extension, from its
//! root crate, and the cook asks it.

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
