//! Per-format source conversion, selected by file extension: each format's
//! importer is a plugin's ([`ImporterRegistration`]: the meshes' model
//! importer), so the import service names no asset kind.

use std::any::Any;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

use plugin_editor_api::{ModelComponent, SourceLamp, SourceSurface};

use crate::db::ImportOutput;
use crate::options::OptionsSchema;

/// Import option values by field key, as the configurator produces them.
pub type OptionValues = HashMap<String, Box<dyn Any + Send>>;

/// What an earlier import of the same source wrote, so a re-import can give
/// each file the identity it had.
pub struct Previous<'a> {
    pub project_root: &'a Path,
    pub outputs: &'a [ImportOutput],
}

/// What an import wrote.
#[derive(Debug, Default)]
pub struct Imported {
    /// The primary native asset: what [`crate::ImportRecord::asset`] records.
    /// The path asked for, unless the source turned out to need another kind
    /// of asset (a rigged model's is its skeletal mesh).
    pub asset: PathBuf,
    /// The other files written, or still belonging to this source. Empty for a
    /// plain mesh.
    pub outputs: Vec<ImportOutput>,
    /// The surfaces (materials) the source has and the image files found for
    /// each, for import companions. Empty when the importer has none.
    pub surfaces: Vec<SourceSurface>,
    /// One entry per mesh file when the source held several meshes and each
    /// got its own file; empty for a source that became one. `asset` is the
    /// first of them.
    pub parts: Vec<ImportedPart>,
    /// The components that show the model, for the class the import writes when
    /// a companion makes something of [`Self::lamps`] ([`crate::model_class`]).
    /// Empty where the importer has none; the class then holds the companions'
    /// alone.
    pub model: Vec<ModelComponent>,
    /// The source's lamps, for import companions.
    pub lamps: Vec<SourceLamp>,
    /// What the source has or names that the import did without, for the user to
    /// read: a texture that is not there, a layer the engine does not have.
    pub missing: Vec<String>,
}

/// One mesh file of a source that held several meshes.
#[derive(Debug)]
pub struct ImportedPart {
    pub asset: PathBuf,
    /// For each of the mesh's own slots, the [`SourceSurface::slot`] of the
    /// [`Imported::surfaces`] entry it draws, or `None` for a slot the source
    /// gave no material. Meshes that share a source material share what a
    /// companion makes for it.
    pub slots: Vec<Option<u32>>,
}

/// A file already there that importing into `asset` could write over: `asset`
/// itself, or one [`Importer::may_write`] names. Reads the disk. A folder that
/// cannot be listed counts `asset` as taken unless it is known to be missing.
pub fn replaced_file(importer: &dyn Importer, asset: &Path) -> Option<PathBuf> {
    use engine_fs::virtual_fs;
    if !matches!(virtual_fs::exists(asset), Ok(false)) {
        return Some(asset.to_path_buf());
    }
    let folder = asset.parent()?;
    let entries = virtual_fs::list_dir(folder).ok()?;
    entries
        .into_iter()
        .map(|entry| folder.join(entry.name))
        .find(|file| importer.may_write(asset, file))
}

pub trait Importer: Send + Sync {
    /// Stable id stored in [`crate::ImportRecord::importer`].
    fn id(&self) -> &'static str;
    /// Whether this importer converts sources with extension `ext` (no dot).
    fn handles(&self, ext: &str) -> bool;
    /// The options a configurator should offer for `ext`.
    fn options_schema(&self, ext: &str) -> Option<OptionsSchema>;
    /// Where the native asset for `source` goes, in directory `dir`.
    fn asset_path(&self, dir: &Path, source: &Path) -> PathBuf;
    /// Whether an import into `asset` could write over `file`, which is in the
    /// same folder. An importer that writes more than `asset` (a file per
    /// part of the source) says which other names it can take.
    fn may_write(&self, asset: &Path, file: &Path) -> bool {
        file == asset
    }
    /// Decode saved options (falling back to legacy storage or schema defaults).
    fn stored_options(&self, asset: &Path, ext: &str, saved: Option<&Value>) -> OptionValues;
    /// Serialize runtime options for the import database.
    fn serialize_options(&self, options: &OptionValues) -> Value;
    /// Convert `source` into the native asset at `asset`, overwriting it.
    /// `previous` is what the last import of this source wrote, if any.
    fn import(
        &self,
        source: &Path,
        asset: &Path,
        options: &OptionValues,
        previous: &Previous,
    ) -> Result<Imported, String>;
    /// Fix, ahead of an import into `asset`, the options that depend on how
    /// this source was imported before (`earlier`). The result is what the
    /// import runs with and what is recorded.
    fn settle_options(
        &self,
        _options: &mut OptionValues,
        _asset: &Path,
        _earlier: Option<&crate::ImportRecord>,
    ) {
    }
    /// Whether [`Self::preview`] says anything.
    fn previews(&self) -> bool {
        false
    }
    /// What importing `source` with `options` would make, as label and value
    /// pairs for the import window. Reads and converts the source and writes
    /// nothing, so call it off the UI thread.
    fn preview(
        &self,
        _source: &Path,
        _options: &OptionValues,
    ) -> Result<Vec<(String, String)>, String> {
        Ok(Vec::new())
    }
    /// What the user can do about `problem`, an error of [`Self::import`].
    /// `None` where this importer has nothing more to say than any has.
    fn remedy(&self, _problem: &str) -> Option<String> {
        None
    }
    /// Make each `(slot, material)` the native asset's default material for
    /// that slot where it has none (what the user assigned stays): import
    /// companions' outputs. An importer whose assets have no material slots
    /// keeps the default (nothing to assign).
    fn assign_default_materials(
        &self,
        _asset: &Path,
        _assignments: &[(u32, String)],
    ) -> Result<(), String> {
        Ok(())
    }
}

/// A plugin's importer, submitted by its component crate with
/// `inventory::submit!`.
pub struct ImporterRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    pub importer: &'static dyn Importer,
}

impl pulsar_plugins::Contribution for ImporterRegistration {
    const CATEGORY: &'static str = "asset.importer";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.importer.id().to_string()
    }
}

pulsar_plugins::registration!(ImporterRegistration);

fn importers() -> impl Iterator<Item = &'static dyn Importer> {
    pulsar_plugins::registered::<ImporterRegistration>().map(|registration| registration.importer)
}

/// The importer for sources with extension `ext` (no dot, any case).
pub fn importer_for(ext: &str) -> Option<&'static dyn Importer> {
    let ext = ext.to_ascii_lowercase();
    importers().find(|i| i.handles(&ext))
}

/// Look an importer up by its stored [`Importer::id`].
pub fn importer_by_id(id: &str) -> Option<&'static dyn Importer> {
    importers().find(|i| i.id() == id)
}

/// A stand-in model importer for this crate's own tests (no plugin is
/// linked into them): claims `.fbx` and `.obj` sources, writes a placeholder
/// `.mesh`.
#[cfg(test)]
mod test_importer {
    use super::*;

    struct TestModelImporter;

    impl Importer for TestModelImporter {
        fn id(&self) -> &'static str {
            "mesh"
        }
        fn handles(&self, ext: &str) -> bool {
            matches!(ext, "fbx" | "obj")
        }
        fn options_schema(&self, _ext: &str) -> Option<OptionsSchema> {
            None
        }
        fn asset_path(&self, dir: &Path, source: &Path) -> PathBuf {
            dir.join(source.file_stem().unwrap_or_default())
                .with_extension("mesh")
        }
        /// Like a source with several meshes: `<stem>_<part>.mesh` too.
        fn may_write(&self, asset: &Path, file: &Path) -> bool {
            let part = format!(
                "{}_",
                asset.file_stem().unwrap_or_default().to_string_lossy()
            );
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            file == asset || (name.starts_with(&part) && name.ends_with(".mesh"))
        }
        fn stored_options(
            &self,
            _asset: &Path,
            _ext: &str,
            _saved: Option<&Value>,
        ) -> OptionValues {
            OptionValues::new()
        }
        fn serialize_options(&self, _options: &OptionValues) -> Value {
            Value::Null
        }
        fn import(
            &self,
            _source: &Path,
            asset: &Path,
            _options: &OptionValues,
            _previous: &Previous,
        ) -> Result<Imported, String> {
            std::fs::write(asset, b"test mesh").map_err(|error| error.to_string())?;
            Ok(Imported {
                asset: asset.to_path_buf(),
                outputs: Vec::new(),
                surfaces: Vec::new(),
                parts: Vec::new(),
                model: Vec::new(),
                lamps: Vec::new(),
                missing: Vec::new(),
            })
        }
    }

    inventory::submit! {
        ImporterRegistration {
            origin: pulsar_plugins::engine_origin!(),
            importer: &TestModelImporter,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_the_importer_may_write_counts_as_replaced() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let importer = importer_for("fbx").unwrap();
        let asset = root.join("chair.mesh");
        assert_eq!(replaced_file(importer, &asset), None);
        std::fs::write(root.join("chair_leg.png"), b"texture").unwrap();
        assert_eq!(replaced_file(importer, &asset), None);
        std::fs::write(root.join("chair_leg.mesh"), b"mesh").unwrap();
        assert_eq!(
            replaced_file(importer, &asset),
            Some(root.join("chair_leg.mesh"))
        );
        std::fs::write(&asset, b"mesh").unwrap();
        assert_eq!(replaced_file(importer, &asset), Some(asset));
    }
}
