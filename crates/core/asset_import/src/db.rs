//! The import database: which sources are linked to which native assets.

use std::path::Path;

use anyhow::{Context, Result};
use engine_fs::virtual_fs;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

const DIR: &str = ".pulsar";
const FILE: &str = "import_db.json";
const VERSION: u32 = 1;

/// One linked source and the native asset built from it. Paths are relative
/// to the project root, forward-slashed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportRecord {
    pub source: String,
    /// xxh3-128 of the source bytes at the last import, lower-case hex.
    pub source_hash: String,
    pub source_size: u64,
    pub asset: String,
    /// [`crate::Importer::id`] of the importer that produced `asset`.
    pub importer: String,
    /// Importer-specific settings used to build `asset`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Value>,
    /// The other files the import wrote next to `asset`, for sources that make
    /// more than one (a rigged model: skeleton, mesh and animations, linked to
    /// each other by id). Empty for a plain mesh, and absent from records
    /// written before this existed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<ImportOutput>,
    /// Ids of the import companions the user accepted for this source, run
    /// again on every re-import (see [`crate::companion`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub companions: Vec<String>,
}

/// One file of a multi-file import. Re-importing reads these back to give each
/// file the identity it had, so assets that refer to it by id keep working.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportOutput {
    /// Project-relative, forward-slashed.
    pub path: String,
    /// What the file is, in the importer's own words (`skeleton`, `skmesh`,
    /// `animseq`).
    pub kind: String,
    /// The id the file carries, for kinds that have one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The name of the thing in the source this was made from (an animation
    /// name), to pair it with the same thing on the next import.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_name: Option<String>,
    /// Skin table index for skeletal outputs. Absent on legacy single-rig records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_skin: Option<usize>,
}

/// Whether a linked source still matches what was imported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkStatus {
    Current,
    OutOfDate,
    SourceMissing,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportDb {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub records: Vec<ImportRecord>,
    /// Sources the user chose not to import; the scan does not offer them again.
    #[serde(default)]
    pub ignored: Vec<String>,
}

/// The database's file in `project_root`.
pub fn path(project_root: &Path) -> std::path::PathBuf {
    project_root.join(DIR).join(FILE)
}

/// Project-relative, forward-slashed key for `file`.
pub fn relative_key(project_root: &Path, file: &Path) -> String {
    engine_fs::import_options::asset_key(project_root, file)
}

/// Content hash and size of `file`.
pub fn hash_file(file: &Path) -> Result<(String, u64)> {
    let bytes = virtual_fs::read_file(file).with_context(|| format!("read {}", file.display()))?;
    let hash = twox_hash::XxHash3_128::oneshot(&bytes);
    Ok((format!("{hash:032x}"), bytes.len() as u64))
}

impl ImportDb {
    /// The project's database; empty when missing or unreadable (a damaged
    /// database must never block opening a project).
    ///
    /// Read-only: options still in the legacy asset-keyed store are folded
    /// into the records in memory only, so this is safe to call without the
    /// database lock. Writing them back is [`Self::load_with_migration`]'s
    /// caller's job.
    pub fn load(project_root: &Path) -> Self {
        Self::load_with_migration(project_root).0
    }

    /// [`load`](Self::load), also returning the legacy-store trim the
    /// in-memory migration calls for, when it moved anything.
    pub fn load_with_migration(project_root: &Path) -> (Self, Option<LegacyMigration>) {
        let file = path(project_root);
        let mut db = match virtual_fs::exists(&file) {
            Ok(true) => virtual_fs::read_file(&file)
                .and_then(|bytes| Ok(serde_json::from_slice(&bytes)?))
                .unwrap_or_else(|error| {
                    tracing::warn!("{} cannot be read: {error:#}", file.display());
                    Self::default()
                }),
            _ => Self::default(),
        };
        let migration = migrate_legacy_options(project_root, &mut db);
        (db, migration)
    }

    /// Write the database. Refused over one a newer engine wrote, which
    /// [`load`](Self::load) may have read as empty.
    pub fn save(&self, project_root: &Path) -> Result<()> {
        engine_fs::format_version::check_replaced_json(
            &path(project_root),
            "version",
            VERSION.into(),
        )?;
        virtual_fs::create_dir_all(&project_root.join(DIR)).context("create .pulsar dir")?;
        let mut out = self.clone();
        out.version = VERSION;
        let bytes = serde_json::to_vec_pretty(&out).context("serialize import db")?;
        virtual_fs::write_file_atomically(&path(project_root), &bytes).context("write import db")
    }

    pub fn find_source(&self, source: &str) -> Option<&ImportRecord> {
        self.records.iter().find(|r| r.source == source)
    }

    /// The record that produced `asset`, whether it is the primary asset or
    /// one of the other outputs.
    pub fn find_asset(&self, asset: &str) -> Option<&ImportRecord> {
        self.records
            .iter()
            .find(|r| r.asset == asset || r.outputs.iter().any(|o| o.path == asset))
    }

    pub fn is_ignored(&self, source: &str) -> bool {
        self.ignored.iter().any(|s| s == source)
    }

    /// Insert or replace the record for `record.source`; linking clears any
    /// earlier ignore.
    pub fn upsert(&mut self, record: ImportRecord) {
        self.ignored.retain(|s| *s != record.source);
        match self.records.iter_mut().find(|r| r.source == record.source) {
            Some(existing) => *existing = record,
            None => self.records.push(record),
        }
    }

    pub fn remove_source(&mut self, source: &str) {
        self.records.retain(|r| r.source != source);
    }

    /// Give every path that moved its new one: the sources, the assets and the
    /// other outputs, and the ignored sources. `moves` are files or folders,
    /// as (from, to) keys ([`relative_key`]). Returns whether anything
    /// changed.
    pub fn follow_moves(&mut self, moves: &[(String, String)]) -> bool {
        let moved = |path: &str| {
            moves.iter().find_map(|(from, to)| {
                let rest = path.strip_prefix(from.as_str())?;
                (rest.is_empty() || rest.starts_with('/')).then(|| format!("{to}{rest}"))
            })
        };
        // A record left by a source that once was where one moved to, and is
        // gone, would stand before the one that is there now.
        let arrived: std::collections::HashSet<String> = self
            .records
            .iter()
            .filter_map(|record| moved(&record.source))
            .collect();
        let before = self.records.len();
        self.records
            .retain(|record| moved(&record.source).is_some() || !arrived.contains(&record.source));
        let mut changed = self.records.len() != before;
        let paths = self
            .records
            .iter_mut()
            .flat_map(|record| {
                [&mut record.source, &mut record.asset]
                    .into_iter()
                    .chain(record.outputs.iter_mut().map(|output| &mut output.path))
            })
            .chain(&mut self.ignored);
        for path in paths {
            if let Some(new) = moved(path) {
                *path = new;
                changed = true;
            }
        }
        changed
    }

    pub fn ignore(&mut self, source: &str) {
        if !self.is_ignored(source) {
            self.ignored.push(source.to_owned());
        }
    }

    pub fn unignore(&mut self, source: &str) {
        self.ignored.retain(|s| s != source);
    }

    /// Compare a record against its source on disk.
    pub fn status(&self, project_root: &Path, record: &ImportRecord) -> LinkStatus {
        let file = project_root.join(&record.source);
        match virtual_fs::exists(&file) {
            Ok(true) => {}
            _ => return LinkStatus::SourceMissing,
        }
        match hash_file(&file) {
            Ok((hash, size)) if hash == record.source_hash && size == record.source_size => {
                LinkStatus::Current
            }
            Ok(_) => LinkStatus::OutOfDate,
            Err(_) => LinkStatus::SourceMissing,
        }
    }
}

/// Legacy options that [`ImportDb::load`] folded into records in memory. Once
/// a database carrying them is saved, [`commit`](Self::commit) trims them from
/// the legacy store so they are not migrated again.
#[derive(Debug)]
#[must_use = "the legacy store keeps the migrated entries until this is committed"]
pub struct LegacyMigration {
    /// What the legacy store holds once the migrated entries are gone.
    remaining: Map<String, Value>,
}

impl LegacyMigration {
    /// Write the trimmed legacy store. Call only after the database that now
    /// holds the migrated options was saved, under the caller's database lock
    /// (this writes a project file). Best effort: the next load migrates
    /// again if the write fails.
    pub fn commit(self, project_root: &Path) {
        let path = project_root.join(DIR).join("import_options.json");
        let written = if self.remaining.is_empty() {
            virtual_fs::delete_path(&path)
        } else {
            serde_json::to_vec_pretty(&self.remaining)
                .map_err(Into::into)
                .and_then(|bytes| virtual_fs::save_file(&path, &bytes))
        };
        if let Err(error) = written {
            tracing::warn!("{} was not trimmed: {error:#}", path.display());
        }
    }
}

/// Move options for linked assets out of the legacy asset-keyed store, in
/// memory. Keep entries for unlinked assets there: convert-in-place imports
/// intentionally have no `ImportRecord`, so their legacy settings remain a
/// fallback. Returns the legacy-store trim to commit once `db` is saved, or
/// `None` when nothing moved. Writes nothing itself: loads happen without
/// the database lock, and a write here raced the locked read-modify-write.
fn migrate_legacy_options(project_root: &Path, db: &mut ImportDb) -> Option<LegacyMigration> {
    let mut legacy = engine_fs::import_options::read_all(project_root);
    let mut migrated = false;
    for record in &mut db.records {
        if record.options.is_some() {
            continue;
        }
        let asset = record.asset.clone();
        if let Some(options) = legacy.remove(&asset) {
            record.options = Some(options);
            migrated = true;
        }
    }
    migrated.then_some(LegacyMigration { remaining: legacy })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(source: &str, hash: &str) -> ImportRecord {
        ImportRecord {
            source: source.into(),
            source_hash: hash.into(),
            source_size: 3,
            asset: "m/a.mesh".into(),
            importer: "mesh".into(),
            options: None,
            outputs: Vec::new(),
            companions: Vec::new(),
        }
    }

    #[test]
    fn roundtrip_upsert_and_ignore() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = ImportDb::load(dir.path());
        assert!(db.records.is_empty());
        db.ignore("m/a.fbx");
        db.upsert(record("m/a.fbx", "1"));
        assert!(!db.is_ignored("m/a.fbx"), "linking clears the ignore");
        db.upsert(record("m/a.fbx", "2"));
        assert_eq!(db.records.len(), 1);
        db.save(dir.path()).unwrap();
        let loaded = ImportDb::load(dir.path());
        assert_eq!(loaded.find_source("m/a.fbx").unwrap().source_hash, "2");
        assert!(loaded.find_asset("m/a.mesh").is_some());
    }

    #[test]
    fn records_follow_renamed_and_moved_files() {
        let mesh = |path: &str| ImportOutput {
            path: path.into(),
            kind: "mesh".into(),
            id: None,
            source_name: Some("Door".into()),
            source_skin: None,
        };
        let mut db = ImportDb::default();
        db.upsert(ImportRecord {
            asset: "m/a_Door.mesh".into(),
            outputs: vec![mesh("m/a_Door.mesh"), mesh("m/a_Wall.mesh")],
            ..record("m/a.fbx", "1")
        });
        // Left by a source that is gone, where `a.fbx` is about to move.
        db.upsert(record("n/a.fbx", "2"));
        db.ignore("m/c.fbx");
        let to = |from: &str, to: &str| (from.to_owned(), to.to_owned());

        assert!(!db.follow_moves(&[to("m/a", "x"), to("m/other.mesh", "x")]));
        assert!(db.follow_moves(&[to("m/a_Door.mesh", "m/Front.mesh")]));
        assert_eq!(db.find_asset("m/Front.mesh").unwrap().asset, "m/Front.mesh");
        assert!(db.find_asset("m/a_Door.mesh").is_none());

        assert!(db.follow_moves(&[to("m", "n")]));
        assert_eq!(db.records.len(), 1);
        let moved = db.find_source("n/a.fbx").unwrap();
        assert_eq!(moved.source_hash, "1");
        assert_eq!(moved.asset, "n/Front.mesh");
        let outputs: Vec<&str> = moved.outputs.iter().map(|o| o.path.as_str()).collect();
        assert_eq!(outputs, ["n/Front.mesh", "n/a_Wall.mesh"]);
        assert!(db.is_ignored("n/c.fbx"));
    }

    #[test]
    fn outputs_are_optional_in_the_file_and_found_by_path() {
        // A record written before `outputs` existed.
        let old = r#"{ "version": 1, "records": [ {
            "source": "m/a.fbx", "source_hash": "1", "source_size": 3,
            "asset": "m/a.mesh", "importer": "mesh" } ] }"#;
        let db: ImportDb = serde_json::from_str(old).unwrap();
        assert!(db.records[0].outputs.is_empty());
        assert!(
            !serde_json::to_string(&db).unwrap().contains("outputs"),
            "a plain mesh adds nothing to the file"
        );

        let mut rec = record("m/rig.fbx", "1");
        rec.asset = "m/rig.skmesh".into();
        rec.outputs = vec![ImportOutput {
            path: "m/rig.skeleton".into(),
            kind: "skeleton".into(),
            id: Some("7d1b1d9e-0000-4000-8000-000000000001".into()),
            source_name: None,
            source_skin: None,
        }];
        let mut db = ImportDb::default();
        db.upsert(rec.clone());
        let back: ImportDb = serde_json::from_str(&serde_json::to_string(&db).unwrap()).unwrap();
        assert_eq!(back.records[0], rec);
        assert!(back.find_asset("m/rig.skmesh").is_some());
        assert!(
            back.find_asset("m/rig.skeleton").is_some(),
            "found through an output"
        );
        assert!(back.find_asset("m/other.skeleton").is_none());
    }

    #[test]
    fn status_follows_the_source_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.fbx");
        std::fs::write(&file, b"abc").unwrap();
        let (hash, size) = hash_file(&file).unwrap();
        let rec = ImportRecord {
            source_hash: hash,
            source_size: size,
            ..record("a.fbx", "")
        };
        let db = ImportDb::default();
        assert_eq!(db.status(dir.path(), &rec), LinkStatus::Current);
        std::fs::write(&file, b"abd").unwrap();
        assert_eq!(db.status(dir.path(), &rec), LinkStatus::OutOfDate);
        std::fs::remove_file(&file).unwrap();
        assert_eq!(db.status(dir.path(), &rec), LinkStatus::SourceMissing);
    }

    #[test]
    fn load_migrates_linked_legacy_options_and_keeps_unlinked_options() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut db = ImportDb::default();
        db.upsert(record("m/a.fbx", "hash"));
        db.save(root).unwrap();
        engine_fs::import_options::set(root, "m/a.mesh", serde_json::json!({"scale": 0.25}))
            .unwrap();
        engine_fs::import_options::set(root, "m/converted.mesh", serde_json::json!({"scale": 2.0}))
            .unwrap();

        let loaded = ImportDb::load(root);
        assert_eq!(
            loaded.find_source("m/a.fbx").unwrap().options,
            Some(serde_json::json!({"scale": 0.25}))
        );
        // `load` writes nothing: the legacy store still holds the entry.
        assert_eq!(
            engine_fs::import_options::get(root, "m/a.mesh"),
            Some(serde_json::json!({"scale": 0.25}))
        );

        let (db, migration) = ImportDb::load_with_migration(root);
        assert_eq!(db, loaded);
        db.save(root).unwrap();
        migration
            .expect("a linked legacy entry calls for a migration")
            .commit(root);
        assert_eq!(
            engine_fs::import_options::get(root, "m/converted.mesh"),
            Some(serde_json::json!({"scale": 2.0}))
        );
        assert_eq!(engine_fs::import_options::get(root, "m/a.mesh"), None);

        let (reloaded, migration) = ImportDb::load_with_migration(root);
        assert_eq!(reloaded, loaded);
        assert!(migration.is_none(), "migrated once");
    }

    #[test]
    fn a_database_from_a_newer_engine_is_not_saved_over() {
        let dir = tempfile::tempdir().unwrap();
        let file = path(dir.path());
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let newer = r#"{"version":2,"records":"another shape"}"#;
        std::fs::write(&file, newer).unwrap();
        assert!(ImportDb::load(dir.path()).save(dir.path()).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), newer);
    }
}
