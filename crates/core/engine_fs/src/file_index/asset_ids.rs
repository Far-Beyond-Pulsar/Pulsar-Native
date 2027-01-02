//! Stable asset ids: the indexed id table, the durable `.pulsar/asset_ids.json`
//! manifest behind it, and lookups by id.
//!
//! **A package has its own table,** `asset_ids.json` in its content
//! (`plugins/<id>/asset_ids.json`), with paths relative to that folder. Ids of
//! its files are read from and written to that table only, never the
//! project's, and it is written only for a writable package.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use anyhow::{Context, Result};
use rusqlite::params;
use std::path::{Path, PathBuf};

use super::*;
use crate::virtual_fs::{self, InPackage};

/// A package's id table, below `plugins/<id>/`.
pub(super) const PACKAGE_ASSET_ID_TABLE: &str = "asset_ids.json";

/// The project's durable id table, project-relative. A packaged game reads the
/// one the cook writes for the files it ships.
pub const ASSET_ID_MANIFEST: &str = ".pulsar/asset_ids.json";
static ASSET_ID_MANIFEST_LOCK: OnceLock<parking_lot::Mutex<()>> = OnceLock::new();

thread_local! {
    /// Set while this thread holds the lock above.
    static HOLDS_ID_TABLES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The lock over every id table, held.
pub(super) struct IdTables {
    _guard: parking_lot::MutexGuard<'static, ()>,
}

impl Drop for IdTables {
    fn drop(&mut self) {
        // Runs before the field unlocks; only this thread reads it.
        HOLDS_ID_TABLES.set(false);
    }
}

/// Take the lock over every id table. Taken before an index's connection, and
/// after the lock over queued index updates (`deferred`), never before it.
pub(super) fn lock_id_tables() -> IdTables {
    let guard = ASSET_ID_MANIFEST_LOCK
        .get_or_init(|| parking_lot::Mutex::new(()))
        .lock();
    HOLDS_ID_TABLES.set(true);
    IdTables { _guard: guard }
}

/// Whether this thread holds [`lock_id_tables`]. Writing a table reports a
/// file event on the writing thread, and its index update must wait until the
/// lock is released: it, or one queued before it, may take the lock.
pub(super) fn holds_id_tables() -> bool {
    HOLDS_ID_TABLES.get()
}

/// Create `live_asset_ids`, the ids every lookup by id reads: `asset_ids`
/// without two kinds of row, which stay in the table.
///
/// - Files under `.pulsar/trash/`. A replaced or deleted file kept there has
///   the id of the asset that replaced it, or of the original it was copied
///   from, and an id two files claim finds neither. An asset moved back out of
///   the trash has its id.
/// - A file under `plugins/` whose id a file of the project's own also has,
///   for the same kind: the project's copy of a plugin's or package's asset
///   stands in for it, so what names the asset gets the one the project can
///   edit. Removing the copy gives the id back.
pub(super) fn create_live_view(connection: &rusqlite::Connection) -> rusqlite::Result<()> {
    connection.execute_batch(&format!(
        "CREATE TEMP VIEW live_asset_ids AS
            SELECT asset_id, kind, path FROM asset_ids AS claim
            WHERE substr(path, 1, 14) != '.pulsar/trash/'
              AND (substr(path, 1, {len}) != '{plugins}'
                   OR NOT EXISTS (
                       SELECT 1 FROM asset_ids AS own
                       WHERE own.asset_id = claim.asset_id
                         AND own.kind = claim.kind
                         AND substr(own.path, 1, {len}) != '{plugins}'
                         AND substr(own.path, 1, 14) != '.pulsar/trash/'))",
        plugins = format_args!("{}/", virtual_fs::PLUGINS_FOLDER),
        len = virtual_fs::PLUGINS_FOLDER.len() + 1,
    ))
}

/// Report an id that resolves to no file because two claim it, once.
fn report_claimed_twice(kind: &str, id: &str, first: &str, second: &str) {
    if first_unresolved(&format!("claimed twice: {kind}"), id, false) {
        tracing::warn!(
            kind,
            id,
            first,
            second,
            "two files claim this asset id, so it resolves to neither; remove one of them or give it another id"
        );
    }
}

/// How many id associations the index holds: a deletion of files cascades to
/// them, which is how it knows whether links went with it.
pub(super) fn count(connection: &rusqlite::Connection) -> rusqlite::Result<i64> {
    connection.query_row("SELECT count(*) FROM asset_ids", [], |row| row.get(0))
}

/// Whether the file at `path`, or one below the folder there, carries an id.
pub(super) fn any_below(connection: &rusqlite::Connection, path: &str) -> rusqlite::Result<bool> {
    connection
        .prepare_cached(
            "SELECT 1 FROM asset_ids WHERE path = ?1 OR substr(path, 1, length(?1) + 1) = ?1 || '/'",
        )?
        .exists([path])
}

/// The manifest format this engine reads and writes.
const MANIFEST_VERSION: u64 = 1;

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct DurableAssetIdManifest {
    version: u32,
    /// Project-relative path -> asset kind -> stable ID.
    assets: BTreeMap<String, BTreeMap<String, String>>,
}

/// An [`ASSET_ID_MANIFEST`] file holding `(path, kind, id)` entries, paths
/// relative to the root the manifest will be read from, `/`-separated.
pub fn asset_id_manifest<'a>(
    entries: impl IntoIterator<Item = (&'a str, &'a str, &'a str)>,
) -> Vec<u8> {
    let mut manifest = DurableAssetIdManifest {
        version: 1,
        ..Default::default()
    };
    for (path, kind, id) in entries {
        manifest
            .assets
            .entry(path.to_owned())
            .or_default()
            .insert(kind.to_owned(), id.to_owned());
    }
    // A map of strings cannot fail to serialize.
    serde_json::to_vec_pretty(&manifest).unwrap_or_default()
}

impl ProjectFileIndex {
    /// Every `(kind, id, path)` the index holds. An id recorded without a kind
    /// has an empty one.
    #[track_caller]
    pub fn all_asset_ids(&self) -> Result<Vec<(String, String, PathBuf)>> {
        editor_task_queue::blocking_call("file_index::all_asset_ids");
        let connection = self.connection.lock();
        let mut statement = connection.prepare(
            "SELECT kind, asset_id, path FROM live_asset_ids ORDER BY path, kind, asset_id",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        rows.map(|row| {
            row.map(|(kind, id, relative)| {
                let path = self
                    .project_root
                    .join(relative.replace('/', std::path::MAIN_SEPARATOR_STR));
                (kind, id, path)
            })
        })
        .collect::<rusqlite::Result<Vec<_>>>()
        .context("query every asset id")
    }

    /// Associate a plugin-defined stable id with an indexed project file.
    /// Recording another id for the same path replaces the previous value.
    #[track_caller]
    pub fn record_asset_id(&self, id: &str, path: &Path) -> Result<()> {
        editor_task_queue::blocking_call("file_index::record_asset_id");
        if let Some(alias) = virtual_fs::package_alias(path) {
            return self.record_asset_id(id, &alias);
        }
        let Some(relative) = self.relative_path(path) else {
            anyhow::bail!("asset id path is outside the indexed project root");
        };
        let connection = self.connection.lock();
        connection.execute(
            "DELETE FROM asset_ids WHERE path = ?1 AND kind = ''",
            [&relative],
        )?;
        connection.execute(
            "INSERT OR IGNORE INTO asset_ids(asset_id, kind, path) VALUES (?1, '', ?2)",
            params![id, relative],
        )?;
        Ok(())
    }

    /// Associate a stable ID and asset kind with an indexed project file.
    /// Recording another ID of the same kind for the path replaces its prior
    /// typed association while preserving IDs recorded for other kinds.
    #[track_caller]
    pub fn record_typed_asset_id(&self, kind: &str, id: &str, path: &Path) -> Result<()> {
        editor_task_queue::blocking_call("file_index::record_typed_asset_id");
        if let Some(alias) = virtual_fs::package_alias(path) {
            return self.record_typed_asset_id(kind, id, &alias);
        }
        let Some(relative) = self.relative_path(path) else {
            anyhow::bail!("asset id path is outside the indexed project root");
        };
        let kind = kind.trim();
        if kind.is_empty() {
            anyhow::bail!("typed asset kind cannot be empty");
        }
        let connection = self.connection.lock();
        // Recording what is recorded already (a picker asking again, an open
        // restoring the manifest) is no change.
        let held: Vec<String> = connection
            .prepare_cached("SELECT asset_id FROM asset_ids WHERE path = ?1 AND kind = ?2")?
            .query_map(params![relative, kind], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        if held.len() == 1 && held[0] == id {
            return Ok(());
        }
        connection.execute(
            "DELETE FROM asset_ids WHERE path = ?1 AND kind = ?2",
            params![relative, kind],
        )?;
        connection.execute(
            "INSERT OR IGNORE INTO asset_ids(asset_id, kind, path) VALUES (?1, ?2, ?3)",
            params![id, kind, relative],
        )?;
        drop(connection);
        asset_links_changed();
        Ok(())
    }

    /// Ensure that a file or folder has a persistent typed ID.
    ///
    /// Embedded asset IDs should use [`record_typed_asset_id`](Self::record_typed_asset_id)
    /// instead. This helper is for file and folder assets that cannot store
    /// metadata in their payload (such as PNG images). IDs are saved in the
    /// project-owned `.pulsar/asset_ids.json` manifest and mirrored into the
    /// disposable file index for fast picker lookup.
    #[track_caller]
    pub fn ensure_typed_asset_id(&self, kind: &str, path: &Path) -> Result<String> {
        editor_task_queue::blocking_call("file_index::ensure_typed_asset_id");
        if let Some(alias) = virtual_fs::package_alias(path) {
            return self.ensure_typed_asset_id(kind, &alias);
        }
        let Some(relative) = self.relative_path(path) else {
            anyhow::bail!("asset id path is outside the indexed project root");
        };
        let kind = kind.trim();
        if kind.is_empty() {
            anyhow::bail!("typed asset kind cannot be empty");
        }
        self.refresh_path(path)?;
        let _guard = lock_id_tables();
        let table = self.table_of(&relative);
        let mut manifest = table.read()?;
        if let Some(id) = manifest
            .assets
            .get(&table.key)
            .and_then(|by_kind| by_kind.get(kind))
            .cloned()
        {
            self.record_typed_asset_id(kind, &id, path)?;
            return Ok(id);
        }
        if !table.writable {
            anyhow::bail!(
                "{relative} has no asset id and its package is read-only: copy the file into the project"
            );
        }
        let id = uuid::Uuid::new_v4().to_string();
        manifest.version = 1;
        manifest
            .assets
            .entry(table.key.clone())
            .or_default()
            .insert(kind.to_owned(), id.clone());
        table.write(&manifest)?;
        self.record_typed_asset_id(kind, &id, path)?;
        Ok(id)
    }

    /// The table that holds the ids of `relative`, and its name there.
    fn table_of(&self, relative: &str) -> IdTable {
        match virtual_fs::in_package(&self.project_root.join(relative)) {
            Some(InPackage {
                id,
                inner,
                writable,
            }) => IdTable {
                path: self
                    .project_root
                    .join(virtual_fs::PLUGINS_FOLDER)
                    .join(id)
                    .join(PACKAGE_ASSET_ID_TABLE),
                key: inner,
                package: true,
                writable,
            },
            None => IdTable {
                path: self.project_root.join(ASSET_ID_MANIFEST),
                key: relative.to_owned(),
                package: false,
                writable: true,
            },
        }
    }

    pub(super) fn remove_durable_asset_ids(&self, relative: &str) -> Result<()> {
        let _guard = lock_id_tables();
        let table = self.table_of(relative);
        // A package's folder itself goes when it is unmounted, which deletes
        // none of its files.
        if table.package && (table.key.is_empty() || !table.writable) {
            return Ok(());
        }
        let mut manifest = table.read()?;
        if manifest.take(&table.key).is_empty() {
            return Ok(());
        }
        table.write(&manifest)
    }

    /// Ids follow a moved file, between the project's table and a package's
    /// when it crosses over.
    pub(super) fn move_durable_asset_ids(
        &self,
        from: &str,
        to: &str,
        _tables: &IdTables,
    ) -> Result<()> {
        let source = self.table_of(from);
        let target = self.table_of(to);
        if !source.writable || !target.writable {
            return Ok(());
        }
        let mut manifest = source.read()?;
        let moved = manifest.take(&source.key);
        if moved.is_empty() {
            return Ok(());
        }
        let mut other = None;
        if source.path != target.path {
            source.write(&manifest)?;
            other = Some(target.read()?);
        }
        let into = other.as_mut().unwrap_or(&mut manifest);
        into.version = 1;
        for (suffix, kinds) in moved {
            into.assets.insert(format!("{}{suffix}", target.key), kinds);
        }
        target.write(into)
    }

    /// Put the ids of the package table of `plugins/<id>` into the index.
    pub(super) fn restore_package_asset_ids(&self, id: &str) -> Result<()> {
        let folder = self.project_root.join(virtual_fs::PLUGINS_FOLDER).join(id);
        let _guard = lock_id_tables();
        // A broken table is the package's problem, not a reason to fail an open.
        let manifest = match read_durable_asset_id_manifest(&folder.join(PACKAGE_ASSET_ID_TABLE)) {
            Ok(manifest) => manifest,
            Err(error) => {
                tracing::warn!("{error:#}");
                return Ok(());
            }
        };
        for (inner, kinds) in manifest.assets {
            // A package names files of its own folder and nothing else.
            if crate::sync::rules::check_path(&inner).is_err() {
                continue;
            }
            let path = folder.join(inner.replace('/', std::path::MAIN_SEPARATOR_STR));
            if !self.lists(&path)? {
                continue;
            }
            for (kind, id) in kinds {
                if kind.is_empty() {
                    self.record_asset_id(&id, &path)?;
                } else {
                    self.record_typed_asset_id(&kind, &id, &path)?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn restore_durable_asset_ids(&self) -> Result<()> {
        self.restore_project_asset_ids(|_| true)?;
        for package in virtual_fs::package_mounts(&self.project_root) {
            self.restore_package_asset_ids(&package.id)?;
        }
        Ok(())
    }

    /// Put into the index the ids the project's table records for the files
    /// `wanted` picks by their project-relative path.
    pub(super) fn restore_project_asset_ids(&self, wanted: impl Fn(&str) -> bool) -> Result<()> {
        let _guard = lock_id_tables();
        let manifest = read_durable_asset_id_manifest(&self.project_root.join(ASSET_ID_MANIFEST))?;
        for (relative, kinds) in manifest.assets {
            if !wanted(&relative) {
                continue;
            }
            if virtual_fs::in_package(&self.project_root.join(&relative)).is_some() {
                continue;
            }
            let path = self
                .project_root
                .join(relative.replace('/', std::path::MAIN_SEPARATOR_STR));
            if !crate::virtual_fs::exists(&path).unwrap_or(false) {
                continue;
            }
            // An id can be given to a file the index does not list (a
            // thumbnail under `.pulsar/`, a file under `target/`): live, the
            // file is refreshed in first, but reconcile drops it again, and
            // `asset_ids.path` references `files.path`. Such an entry has no
            // row to hang from; skip it rather than fail the whole open.
            if !self.lists(&path)? {
                tracing::debug!(path = %path.display(), "durable asset id names a file the index does not list; not restored");
                continue;
            }
            for (kind, id) in kinds {
                if kind.is_empty() {
                    self.record_asset_id(&id, &path)?;
                } else {
                    self.record_typed_asset_id(&kind, &id, &path)?;
                }
            }
        }
        Ok(())
    }

    /// Whether the index has a `files` row for `path`.
    pub(super) fn lists(&self, path: &Path) -> Result<bool> {
        let Some(relative) = self.relative_path(path) else {
            return Ok(false);
        };
        let connection = self.connection.lock();
        let mut statement = connection.prepare_cached("SELECT 1 FROM files WHERE path = ?1")?;
        let listed = statement.exists([&relative])?;
        Ok(listed)
    }

    /// Remove all stable-ID associations for a project file. Call this when a
    /// parsed asset no longer has a valid ID (or can no longer be read).
    #[track_caller]
    pub fn clear_asset_ids(&self, path: &Path) -> Result<()> {
        editor_task_queue::blocking_call("file_index::clear_asset_ids");
        let Some(relative) = self.relative_path(path) else {
            return Ok(());
        };
        let connection = self.connection.lock();
        let cleared = connection.execute("DELETE FROM asset_ids WHERE path = ?1", [&relative])?;
        drop(connection);
        if cleared > 0 {
            asset_links_changed();
        }
        Ok(())
    }

    #[track_caller]
    pub fn clear_asset_id(&self, path: &Path) -> Result<()> {
        editor_task_queue::blocking_call("file_index::clear_asset_id");
        self.clear_asset_ids(path)
    }

    /// Return every path claiming `id`. More than one result indicates a
    /// copied asset whose stable id must be repaired by its owning plugin.
    #[track_caller]
    pub fn paths_for_asset_id(&self, id: &str) -> Result<Vec<PathBuf>> {
        editor_task_queue::blocking_call("file_index::paths_for_asset_id");
        let connection = self.connection.lock();
        let mut statement = connection
            .prepare_cached("SELECT path FROM live_asset_ids WHERE asset_id = ?1 ORDER BY path")?;
        let rows = statement.query_map([id], |row| row.get::<_, String>(0))?;
        rows.map(|row| {
            row.map(|relative| {
                self.project_root
                    .join(relative.replace('/', std::path::MAIN_SEPARATOR_STR))
            })
        })
        .collect::<rusqlite::Result<Vec<_>>>()
        .context("query asset id index")
    }

    /// Return the first project path carrying `id` for `kind`, if indexed.
    #[track_caller]
    pub fn path_for_asset_id_kind(&self, kind: &str, id: &str) -> Result<Option<PathBuf>> {
        editor_task_queue::blocking_call("file_index::path_for_asset_id_kind");
        let connection = self.connection.lock();
        let mut statement = connection.prepare_cached(
            "SELECT path FROM live_asset_ids WHERE kind = ?1 AND asset_id = ?2 ORDER BY path LIMIT 2",
        )?;
        let mut rows = statement.query(params![kind, id])?;
        let Some(first) = rows.next()? else {
            return Ok(None);
        };
        let relative: String = first.get(0)?;
        if let Some(second) = rows.next()? {
            let second: String = second.get(0)?;
            drop(rows);
            drop(statement);
            drop(connection);
            report_claimed_twice(kind, id, &relative, &second);
            return Ok(None);
        }
        Ok(Some(self.project_root.join(
            relative.replace('/', std::path::MAIN_SEPARATOR_STR),
        )))
    }

    /// [`path_for_asset_id_kind`](Self::path_for_asset_id_kind) for many ids
    /// at once: one lock and one prepared statement for the whole batch (a
    /// cold start resolving a large prefab's references, #2018). Each id maps
    /// to its path when exactly one file carries it for `kind`; ids that are
    /// missing or claimed twice are absent from the map.
    #[track_caller]
    pub fn paths_for_asset_ids_kind<'a>(
        &self,
        kind: &str,
        ids: impl IntoIterator<Item = &'a str>,
    ) -> Result<BTreeMap<String, PathBuf>> {
        editor_task_queue::blocking_call("file_index::paths_for_asset_ids_kind");
        let connection = self.connection.lock();
        let mut statement = connection.prepare_cached(
            "SELECT path FROM live_asset_ids WHERE kind = ?1 AND asset_id = ?2 ORDER BY path LIMIT 2",
        )?;
        let mut found = BTreeMap::new();
        let mut contested = Vec::new();
        for id in ids {
            if found.contains_key(id) {
                continue;
            }
            let mut rows = statement.query(params![kind, id])?;
            let Some(first) = rows.next()? else {
                continue;
            };
            let relative: String = first.get(0)?;
            if let Some(second) = rows.next()? {
                contested.push((id.to_owned(), relative, second.get::<_, String>(0)?));
                continue;
            }
            found.insert(
                id.to_string(),
                self.project_root
                    .join(relative.replace('/', std::path::MAIN_SEPARATOR_STR)),
            );
        }
        drop(statement);
        drop(connection);
        for (id, first, second) in &contested {
            report_claimed_twice(kind, id, first, second);
        }
        Ok(found)
    }

    /// Return every project path carrying `id` for `kind`.
    #[track_caller]
    pub fn paths_for_asset_id_kind(&self, kind: &str, id: &str) -> Result<Vec<PathBuf>> {
        editor_task_queue::blocking_call("file_index::paths_for_asset_id_kind");
        let connection = self.connection.lock();
        let mut statement = connection.prepare_cached(
            "SELECT path FROM live_asset_ids WHERE kind = ?1 AND asset_id = ?2 ORDER BY path",
        )?;
        let rows = statement.query_map(params![kind, id], |row| row.get::<_, String>(0))?;
        rows.map(|row| {
            row.map(|relative| {
                self.project_root
                    .join(relative.replace('/', std::path::MAIN_SEPARATOR_STR))
            })
        })
        .collect::<rusqlite::Result<Vec<_>>>()
        .context("query typed asset id paths")
    }

    /// Every indexed `(asset id, path)` of `kind`: the candidate list an asset
    /// picker filters. Ambiguous ids appear once per claiming path.
    #[track_caller]
    pub fn assets_of_kind(&self, kind: &str) -> Result<Vec<(String, PathBuf)>> {
        editor_task_queue::blocking_call("file_index::assets_of_kind");
        let connection = self.connection.lock();
        let mut statement = connection.prepare(
            "SELECT asset_id, path FROM live_asset_ids WHERE kind = ?1 ORDER BY path, asset_id",
        )?;
        let rows = statement.query_map([kind], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        rows.map(|row| {
            row.map(|(id, relative)| {
                (
                    id,
                    self.project_root
                        .join(relative.replace('/', std::path::MAIN_SEPARATOR_STR)),
                )
            })
        })
        .collect::<rusqlite::Result<Vec<_>>>()
        .context("query assets of kind")
    }

    /// Return stable asset IDs associated with one indexed project file.
    #[track_caller]
    pub fn asset_ids_for_path(&self, path: &Path) -> Result<Vec<String>> {
        editor_task_queue::blocking_call("file_index::asset_ids_for_path");
        let Some(relative) = self.relative_path(path) else {
            anyhow::bail!("asset id path is outside the indexed project root");
        };
        let connection = self.connection.lock();
        let mut statement = connection
            .prepare("SELECT asset_id FROM asset_ids WHERE path = ?1 ORDER BY asset_id")?;
        let rows = statement.query_map([relative], |row| row.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("query asset ids for file")
    }

    /// Return stable asset IDs of `kind` associated with one indexed file.
    #[track_caller]
    pub fn asset_ids_for_path_kind(&self, path: &Path, kind: &str) -> Result<Vec<String>> {
        editor_task_queue::blocking_call("file_index::asset_ids_for_path_kind");
        let Some(relative) = self.relative_path(path) else {
            anyhow::bail!("asset id path is outside the indexed project root");
        };
        let connection = self.connection.lock();
        let mut statement = connection.prepare(
            "SELECT asset_id FROM asset_ids WHERE path = ?1 AND kind = ?2 ORDER BY asset_id",
        )?;
        let rows = statement.query_map(params![relative, kind], |row| row.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("query typed asset ids for file")
    }
}

/// One id table and where a path is in it.
struct IdTable {
    path: PathBuf,
    key: String,
    package: bool,
    writable: bool,
}

impl IdTable {
    fn read(&self) -> Result<DurableAssetIdManifest> {
        read_durable_asset_id_manifest(&self.path)
    }

    fn write(&self, manifest: &DurableAssetIdManifest) -> Result<()> {
        if !self.package {
            return write_durable_asset_id_manifest(&self.path, manifest);
        }
        // The provider reports the write on this thread, while the caller
        // holds the tables' lock: see `holds_id_tables`.
        let bytes = serde_json::to_vec_pretty(manifest)?;
        virtual_fs::provider()
            .write_file_atomically(&self.path, &bytes)
            .with_context(|| format!("write asset IDs to {}", self.path.display()))
    }
}

impl DurableAssetIdManifest {
    /// Remove the entries of `key` and of everything below it, returned with
    /// what follows `key` in each.
    fn take(&mut self, key: &str) -> Vec<(String, BTreeMap<String, String>)> {
        let below = format!("{key}/");
        #[expect(
            clippy::needless_collect,
            reason = "the entries are removed from the map the keys borrow"
        )]
        let found: Vec<String> = self
            .assets
            .keys()
            .filter(|path| *path == key || path.starts_with(&below))
            .cloned()
            .collect();
        found
            .into_iter()
            .filter_map(|path| {
                let kinds = self.assets.remove(&path)?;
                Some((path[key.len()..].to_owned(), kinds))
            })
            .collect()
    }
}

fn read_durable_asset_id_manifest(path: &Path) -> Result<DurableAssetIdManifest> {
    if !crate::virtual_fs::exists(path)? {
        return Ok(DurableAssetIdManifest::default());
    }
    let bytes = crate::virtual_fs::read_file(path)
        .with_context(|| format!("read durable asset IDs from {}", path.display()))?;
    crate::format_version::check_json(path, &bytes, "version", MANIFEST_VERSION)?;
    serde_json::from_slice(&bytes)
        .with_context(|| format!("parse durable asset IDs from {}", path.display()))
}

fn write_durable_asset_id_manifest(path: &Path, manifest: &DurableAssetIdManifest) -> Result<()> {
    // The caller holds the tables' lock, and the write's file event reaches the
    // index on this thread: see `holds_id_tables`.
    let bytes = serde_json::to_vec_pretty(manifest)?;
    crate::virtual_fs::save_file(path, &bytes)
        .with_context(|| format!("write durable asset IDs to {}", path.display()))
}
