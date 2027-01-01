//! Bringing the index in line with the VFS: whole-manifest reconcile and
//! single-path refresh.

use anyhow::Result;
use rusqlite::params;
use std::path::Path;

use super::*;

/// Inserts an entry, or updates its row only when something in it changed: an
/// unchanged row is not written, so a rescan of an unchanged folder adds nothing
/// to the write-ahead log.
const UPSERT_CHANGED_ENTRY: &str =
    "INSERT INTO files(path, name, extension, file_type_id, is_dir, size, created, modified)
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7)
     ON CONFLICT(path) DO UPDATE SET
        name=excluded.name, extension=excluded.extension,
        file_type_id=COALESCE(excluded.file_type_id, files.file_type_id),
        is_dir=excluded.is_dir, size=excluded.size, modified=excluded.modified
     WHERE files.name != excluded.name
        OR files.extension IS NOT excluded.extension
        OR (excluded.file_type_id IS NOT NULL AND files.file_type_id IS NOT excluded.file_type_id)
        OR files.is_dir != excluded.is_dir
        OR files.size != excluded.size
        OR files.modified IS NOT excluded.modified";

/// The `files` row a manifest entry becomes.
struct FileRow {
    path: String,
    name: String,
    extension: Option<String>,
    file_type_id: Option<String>,
    is_dir: bool,
    size: i64,
    modified: Option<i64>,
}

impl FileRow {
    fn upsert(&self, statement: &mut rusqlite::Statement<'_>) -> rusqlite::Result<usize> {
        statement.execute(params![
            self.path,
            self.name,
            self.extension,
            self.file_type_id,
            self.is_dir,
            self.size,
            self.modified,
        ])
    }
}

impl ProjectFileIndex {
    fn file_row(&self, entry: &ManifestEntry) -> FileRow {
        let path = normalize_relative_path(&entry.path);
        let name = Path::new(&path)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(&path)
            .to_owned();
        let extension = if entry.is_dir {
            None
        } else {
            Path::new(&path)
                .extension()
                .and_then(|extension| extension.to_str())
                .map(str::to_ascii_lowercase)
        };
        let file_type_id = if entry.is_dir {
            None
        } else {
            registered_file_type(
                &self
                    .project_root
                    .join(path.replace('/', std::path::MAIN_SEPARATOR_STR)),
            )
        };
        FileRow {
            path,
            name,
            extension,
            file_type_id,
            is_dir: entry.is_dir,
            size: i64::try_from(entry.size).unwrap_or(i64::MAX),
            modified: entry
                .modified
                .and_then(|seconds| i64::try_from(seconds).ok()),
        }
    }

    /// Reconcile the index against a fresh VFS manifest. Paths whose metadata
    /// is unchanged are not rewritten; entries absent from the manifest are
    /// removed in the same transaction.
    #[track_caller]
    pub fn reconcile(&self, manifest: &[ManifestEntry]) -> Result<()> {
        editor_task_queue::blocking_call("file_index::reconcile");
        let mut connection = self.connection.lock();
        let tx = connection.transaction()?;
        let linked = asset_ids::count(&tx)?;
        tx.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS incoming_files (
                path TEXT PRIMARY KEY NOT NULL
             );
             DELETE FROM incoming_files;",
        )?;
        {
            let mut insert_seen =
                tx.prepare("INSERT OR IGNORE INTO incoming_files(path) VALUES (?1)")?;
            let mut upsert = tx.prepare(UPSERT_CHANGED_ENTRY)?;
            for entry in manifest {
                let path = normalize_relative_path(&entry.path);
                if path.is_empty() || is_cache_entry(&path) {
                    continue;
                }
                let row = self.file_row(entry);
                insert_seen.execute([&row.path])?;
                row.upsert(&mut upsert)?;
            }
        }
        tx.execute(
            "DELETE FROM files WHERE path NOT IN (SELECT path FROM incoming_files)",
            [],
        )?;
        let unlinked = asset_ids::count(&tx)? != linked;
        tx.commit()?;
        if unlinked {
            asset_links_changed();
        }
        Ok(())
    }

    /// Whether the file or folder at `on_disk` is what the index recorded at
    /// `indexed`: a moved file keeps its size and time of writing, a moved
    /// folder every indexed file below it. An empty file alone is never taken
    /// for another: every empty file written in the same second is alike.
    #[track_caller]
    pub fn holds_same_content(&self, indexed: &Path, on_disk: &Path) -> bool {
        let Some(relative) = self.relative_path(indexed) else {
            return false;
        };
        let same = |size: u64, modified: Option<i64>, path: &Path| {
            crate::virtual_fs::metadata(path).is_ok_and(|metadata| {
                !metadata.is_dir
                    && metadata.size == size
                    && metadata.modified.and_then(|secs| i64::try_from(secs).ok()) == modified
            })
        };
        let row = self.connection.lock().query_row(
            "SELECT is_dir, size, modified FROM files WHERE path = ?1",
            [&relative],
            |row| {
                Ok((
                    row.get::<_, bool>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                ))
            },
        );
        let Ok((is_dir, size, modified)) = row else {
            return false;
        };
        if !is_dir {
            return size > 0 && same(u64::try_from(size).unwrap_or_default(), modified, on_disk);
        }
        let Ok(files) = self.query(&FileIndexQuery {
            folder: Some(relative.clone()),
            ..Default::default()
        }) else {
            return false;
        };
        !files.is_empty()
            && files.iter().all(|file| {
                file.path
                    .strip_prefix(&format!("{relative}/"))
                    .is_some_and(|below| same(file.size, file.modified, &on_disk.join(below)))
            })
    }

    /// Files a session's sync put in place: list them, and take the ids the
    /// project's manifest records for them (all of them when the manifest is
    /// one of the files; it can arrive before or after what it names).
    pub(crate) fn adopt_synced(&self, files: &[std::path::PathBuf]) {
        let mut arrived = std::collections::HashSet::new();
        for file in files {
            if let Err(error) = self.refresh_path(file) {
                tracing::warn!(%error, path = %file.display(), "Could not index a synced file");
            }
            arrived.extend(self.relative_path(file));
        }
        let all = arrived.contains(super::ASSET_ID_MANIFEST);
        if let Err(error) =
            self.restore_project_asset_ids(|relative| all || arrived.contains(relative))
        {
            tracing::warn!(%error, "Could not take the asset ids of synced files");
        }
    }

    /// Refresh one local file or directory from the active VFS metadata.
    #[track_caller]
    pub fn refresh_path(&self, path: &Path) -> Result<()> {
        editor_task_queue::blocking_call("file_index::refresh_path");
        self.refresh(path, true)
    }

    /// [`Self::refresh_path`] for a path that had something at it a moment ago.
    /// If that is gone by now, its row and its ids stay for whatever tells how it
    /// went: a rename that is still to be reported takes them along.
    #[track_caller]
    pub(crate) fn refresh_if_there(&self, path: &Path) -> Result<()> {
        editor_task_queue::blocking_call("file_index::refresh_if_there");
        self.refresh(path, false)
    }

    fn refresh(&self, path: &Path, remove_if_gone: bool) -> Result<()> {
        // A writable package's file is listed once, under `plugins/`.
        if let Some(alias) = crate::virtual_fs::package_alias(path) {
            return self.refresh(&alias, remove_if_gone);
        }
        let Some(relative) = self.relative_path(path) else {
            return Ok(());
        };
        if relative.is_empty() || is_cache_entry(&relative) {
            return Ok(());
        }
        let metadata = match crate::virtual_fs::metadata(path) {
            Ok(metadata) => metadata,
            Err(_) if remove_if_gone => return self.remove_path(path),
            Err(_) => return Ok(()),
        };
        let entry = ManifestEntry {
            path: relative,
            is_dir: metadata.is_dir,
            size: metadata.size,
            modified: metadata.modified,
        };
        // The package whose ids may have changed with this path: it appeared,
        // or its table did.
        let table_of = crate::virtual_fs::in_package(path)
            .filter(|at| at.inner.is_empty() || at.inner == asset_ids::PACKAGE_ASSET_ID_TABLE)
            .map(|at| at.id);
        if !metadata.is_dir {
            self.reconcile_one(&entry)?;
            return match table_of {
                Some(id) => self.restore_package_asset_ids(&id),
                None => Ok(()),
            };
        }

        // Before the folder is listed: a file made and indexed meanwhile is in
        // the rows but not in the listing, and is not gone.
        let known = self.query(&FileIndexQuery {
            folder: Some(entry.path.clone()),
            include_directories: true,
            ..Default::default()
        })?;
        let mut children = Vec::new();
        for mut child in crate::virtual_fs::manifest(path)? {
            child.path = format!("{}/{}", entry.path, normalize_relative_path(&child.path));
            if !is_cache_entry(&child.path) {
                children.push(child);
            }
        }
        self.reconcile_subtree(&entry, &children, &known)?;
        match table_of {
            Some(id) => self.restore_package_asset_ids(&id),
            None => Ok(()),
        }
    }

    /// Bring a folder's rows in line with `children`, in one transaction.
    /// Rows of unchanged files are left as they are, with their stable IDs;
    /// descendants that disappeared are removed: those of `known`, the rows from
    /// before the folder was listed, that `children` leaves out.
    fn reconcile_subtree(
        &self,
        folder: &ManifestEntry,
        children: &[ManifestEntry],
        known: &[IndexedFile],
    ) -> Result<()> {
        // Classified before the connection is locked.
        let rows: Vec<FileRow> = std::iter::once(folder)
            .chain(children)
            .map(|entry| self.file_row(entry))
            .collect();
        let seen: std::collections::HashSet<&str> =
            rows.iter().map(|row| row.path.as_str()).collect();
        let stale: Vec<&str> = known
            .iter()
            .map(|file| file.path.as_str())
            .filter(|path| !seen.contains(path))
            .collect();

        let mut connection = self.connection.lock();
        let tx = connection.transaction()?;
        let linked = asset_ids::count(&tx)?;
        {
            let mut delete = tx.prepare("DELETE FROM files WHERE path = ?1")?;
            for path in &stale {
                delete.execute([path])?;
            }
            let mut upsert = tx.prepare_cached(UPSERT_CHANGED_ENTRY)?;
            for row in &rows {
                row.upsert(&mut upsert)?;
            }
        }
        let unlinked = asset_ids::count(&tx)? != linked;
        tx.commit()?;
        // Lock order is manifest, then connection: see `move_path`.
        drop(connection);
        for path in stale {
            // Gone from this listing because a package shows it now: the file
            // is still there, and so is the id the project recorded for it.
            if crate::virtual_fs::package_alias(&self.project_root.join(path)).is_some() {
                continue;
            }
            self.remove_durable_asset_ids(path)?;
        }
        if unlinked {
            asset_links_changed();
        }
        Ok(())
    }

    fn reconcile_one(&self, entry: &ManifestEntry) -> Result<()> {
        let row = self.file_row(entry);
        let connection = self.connection.lock();
        let mut upsert = connection.prepare_cached(UPSERT_CHANGED_ENTRY)?;
        row.upsert(&mut upsert)?;
        Ok(())
    }
}
