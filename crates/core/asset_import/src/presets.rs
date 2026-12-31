//! Import settings kept for the next time: named presets per format, the
//! settings of the last import, and those that new files get without asking.
//! Stored in `.pulsar/import_presets.json`.
//!
//! The settings of an import that already ran are in its [`crate::ImportRecord`].
//! Changing or deleting a preset does not touch those.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use engine_fs::virtual_fs;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{ImportField, ImportMode, ImportRequest};

const DIR: &str = ".pulsar";
const FILE: &str = "import_presets.json";
const VERSION: u32 = 1;

/// Serializes read-modify-write of the file.
static LOCK: Mutex<()> = Mutex::new(());

/// How the files of a format are imported.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ImportSettings {
    /// Option values by key. They may be older than the importer:
    /// [`Self::complete`] fits them to the options it has now.
    #[serde(default)]
    pub options: Map<String, Value>,
    /// The import companions that are on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub companions: Vec<String>,
}

impl ImportSettings {
    /// A value for each of `fields`: the kept one, or the default when there
    /// is none or it is no longer allowed.
    pub fn complete(&self, fields: &[ImportField]) -> Map<String, Value> {
        let value = |field: &ImportField| {
            let kept = self.options.get(&field.key);
            kept.and_then(|value| field.check(value).ok())
                .unwrap_or_else(|| field.default.clone())
        };
        fields
            .iter()
            .map(|field| (field.key.clone(), value(field)))
            .collect()
    }
}

/// What is kept for one format.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FormatPresets {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub named: BTreeMap<String, ImportSettings>,
    /// The settings of the last import from the import window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<ImportSettings>,
    /// New files are imported with these, without asking.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automatic: Option<ImportSettings>,
}

/// The presets of a project, by lower-case extension.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ImportPresets {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub formats: BTreeMap<String, FormatPresets>,
}

impl ImportPresets {
    /// The project's presets; none when the file is missing or damaged.
    pub fn load(project_root: &Path) -> Self {
        Self::read(project_root).unwrap_or_else(|error| {
            tracing::warn!("import presets not read: {error:#}");
            Self::default()
        })
    }

    fn read(project_root: &Path) -> Result<Self> {
        let path = project_root.join(DIR).join(FILE);
        if !virtual_fs::exists(&path)? {
            return Ok(Self::default());
        }
        let bytes = virtual_fs::read_file(&path).with_context(|| format!("read {FILE}"))?;
        engine_fs::format_version::check_json(&path, &bytes, "version", VERSION.into())?;
        serde_json::from_slice(&bytes).with_context(|| format!("{FILE} is damaged"))
    }

    /// Change the project's presets. A damaged file is an error and stays as
    /// it is, so that nothing in it is lost.
    pub fn edit(project_root: &Path, edit: impl FnOnce(&mut Self)) -> Result<()> {
        let _guard = LOCK.lock();
        let mut presets = Self::read(project_root)?;
        edit(&mut presets);
        presets.version = VERSION;
        virtual_fs::create_dir_all(&project_root.join(DIR)).context("create .pulsar dir")?;
        let bytes = serde_json::to_vec_pretty(&presets).context("serialize import presets")?;
        virtual_fs::write_file_atomically(&project_root.join(DIR).join(FILE), &bytes)
            .with_context(|| format!("write {FILE}"))
    }

    /// Split `found` (project files by lower-case extension) into imports to
    /// run without asking and files to ask about. Without asking, a source is
    /// always kept, and nothing is replaced: a file whose import could write
    /// over a file that is there ([`crate::replaced_file`]), or over what
    /// another new file writes, is asked about. Reads the disk.
    pub fn split_automatic(
        &self,
        project_root: &Path,
        found: BTreeMap<String, Vec<PathBuf>>,
    ) -> (Vec<ImportRequest>, BTreeMap<String, Vec<PathBuf>>) {
        let asset = |ext: &str, source: &Path| {
            let folder = source.parent().unwrap_or(project_root);
            Some(crate::importer_for(ext)?.asset_path(folder, source))
        };
        // The new files whose imports could write over one another's, by path.
        let new: Vec<_> = found
            .iter()
            .filter_map(|(ext, sources)| Some((crate::importer_for(ext)?, ext, sources)))
            .flat_map(|(importer, ext, sources)| {
                sources
                    .iter()
                    .filter_map(move |source| Some((source, importer, asset(ext, source)?)))
            })
            .collect();
        let mut clashing: HashSet<PathBuf> = HashSet::new();
        for (index, (source, importer, written)) in new.iter().enumerate() {
            for (other_source, _, other) in &new[index + 1..] {
                if written.parent() == other.parent()
                    && (importer.may_write(written, other) || importer.may_write(other, written))
                {
                    clashing.insert((*source).clone());
                    clashing.insert((*other_source).clone());
                }
            }
        }
        drop(new);
        let (mut requests, mut ask) = (Vec::new(), BTreeMap::new());
        for (ext, sources) in found {
            let settings = self.formats.get(&ext).and_then(|f| f.automatic.as_ref());
            let (Some(settings), Some(importer)) = (settings, crate::importer_for(&ext)) else {
                ask.insert(ext, sources);
                continue;
            };
            let (sources, unclear): (Vec<_>, Vec<_>) = sources.into_iter().partition(|source| {
                asset(&ext, source).is_some_and(|asset| {
                    !clashing.contains(source) && crate::replaced_file(importer, &asset).is_none()
                })
            });
            if !sources.is_empty() {
                let schema = importer.options_schema(&ext).unwrap_or_default();
                let companions = crate::offers_for(importer.id(), &sources)
                    .into_iter()
                    .map(|offer| offer.companion_id)
                    .filter(|id| settings.companions.contains(id))
                    .collect();
                requests.push(ImportRequest {
                    project_root: project_root.to_path_buf(),
                    sources,
                    mode: ImportMode::Link,
                    options: settings.complete(&schema.fields).into(),
                    companions,
                });
            }
            if !unclear.is_empty() {
                ask.insert(ext, unclear);
            }
        }
        (requests, ask)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::FieldKind;

    fn settings(options: Value) -> ImportSettings {
        ImportSettings {
            options: options.as_object().cloned().unwrap_or_default(),
            companions: Vec::new(),
        }
    }

    #[test]
    fn kept_values_are_fitted_to_the_options_there_are() {
        let field = |key: &str| ImportField {
            key: key.into(),
            label: String::new(),
            doc: String::new(),
            group: String::new(),
            kind: FieldKind::Float {
                min: Some(0.0),
                max: Some(10.0),
                step: None,
            },
            default: json!(1.0),
        };
        let kept = settings(json!({ "scale": 2, "glow": 50.0, "gone": true }));
        let fields = [field("scale"), field("glow"), field("new")];
        assert_eq!(
            Value::from(kept.complete(&fields)),
            json!({ "scale": 2.0, "glow": 1.0, "new": 1.0 })
        );
    }

    #[test]
    fn nothing_is_imported_over_a_file_without_asking() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let mut presets = ImportPresets::default();
        for ext in ["fbx", "obj"] {
            let format = presets.formats.entry(ext.into()).or_default();
            format.automatic = Some(ImportSettings::default());
        }
        // `chair` has its asset, `table` a part file an import could write,
        // `lamp.fbx` and `lamp.obj` share a name, `box_lid` is a name a part
        // of `box` can take. Only `plant` is free.
        for name in ["chair.mesh", "table_leg.mesh", "table_wood.png"] {
            std::fs::write(root.join(name), b"a").unwrap();
        }
        let paths = |names: &[&str]| names.iter().map(|name| root.join(name)).collect::<Vec<_>>();
        let found = BTreeMap::from([
            (
                "fbx".to_owned(),
                paths(&[
                    "box.fbx",
                    "box_lid.fbx",
                    "chair.fbx",
                    "lamp.fbx",
                    "plant.fbx",
                    "table.fbx",
                ]),
            ),
            ("obj".to_owned(), paths(&["lamp.obj"])),
        ]);
        let (requests, ask) = presets.split_automatic(root, found);
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].sources, paths(&["plant.fbx"]));
        assert_eq!(
            ask["fbx"],
            paths(&[
                "box.fbx",
                "box_lid.fbx",
                "chair.fbx",
                "lamp.fbx",
                "table.fbx"
            ])
        );
        assert_eq!(ask["obj"], paths(&["lamp.obj"]));
    }

    #[test]
    fn presets_are_read_back_and_a_damaged_file_is_left_alone() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        assert_eq!(ImportPresets::load(root), ImportPresets::default());
        ImportPresets::edit(root, |presets| {
            let fbx = presets.formats.entry("fbx".into()).or_default();
            fbx.named
                .insert("Props".into(), settings(json!({ "scale": 0.01 })));
        })
        .unwrap();
        let read = ImportPresets::load(root);
        assert_eq!(
            read.formats["fbx"].named["Props"],
            settings(json!({ "scale": 0.01 }))
        );

        let file = root.join(DIR).join(FILE);
        std::fs::write(&file, "{ not json").unwrap();
        assert!(ImportPresets::edit(root, |_| {}).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ not json");
        assert_eq!(ImportPresets::load(root), ImportPresets::default());
    }

    #[test]
    fn presets_from_a_newer_engine_are_left_as_they_are() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(DIR).join(FILE);
        std::fs::create_dir_all(dir.path().join(DIR)).unwrap();
        std::fs::write(&file, r#"{"version":2}"#).unwrap();
        assert!(ImportPresets::edit(dir.path(), |_| {}).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), r#"{"version":2}"#);
    }
}
