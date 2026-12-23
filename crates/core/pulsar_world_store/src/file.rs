//! A world in one SQLite file.

use std::path::Path;
use std::time::Duration;

use rusqlite::{params, Connection, ErrorCode, OptionalExtension};

use crate::{after, Batch, Store, StoreError, Visit, FORMAT_VERSION};

/// How long a server that is ending may still hold the file.
const PATIENCE: Duration = Duration::from_secs(10);

/// Most the write-ahead log keeps on disk after a large batch.
const LOG_LIMIT: i64 = 64 << 20;

/// See the module doc.
pub struct FileStore {
    connection: Connection,
    place: String,
}

impl FileStore {
    /// Open the world in the file `path`, and make it when there is none.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let place = path.display().to_string();
        let open = || -> rusqlite::Result<(Connection, i64)> {
            let connection = Connection::open(path)?;
            connection.busy_timeout(PATIENCE)?;
            // The file is this server's until the process ends, however it
            // ends: the lock is the operating system's.
            connection.pragma_update(None, "locking_mode", "EXCLUSIVE")?;
            connection.pragma_update(None, "journal_mode", "WAL")?;
            connection.pragma_update(None, "journal_size_limit", LOG_LIMIT)?;
            // Every commit waits for the disk, on macOS for the drive's own
            // cache too.
            connection.pragma_update(None, "synchronous", "FULL")?;
            connection.pragma_update(None, "fullfsync", true)?;
            connection.pragma_update(None, "checkpoint_fullfsync", true)?;
            // A write takes the lock; reads alone would not.
            connection.execute_batch(
                "BEGIN IMMEDIATE;
                 CREATE TABLE IF NOT EXISTS world (key TEXT PRIMARY KEY, value BLOB NOT NULL)
                     WITHOUT ROWID;
                 COMMIT;",
            )?;
            let format = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
            if format == 0 {
                connection.pragma_update(None, "user_version", FORMAT_VERSION)?;
            }
            Ok((connection, format))
        };
        let (connection, format) = open().map_err(|error| failed(&place, &error))?;
        if format > FORMAT_VERSION {
            return Err(StoreError::Newer { place, format });
        }
        Ok(Self { connection, place })
    }
}

fn failed(place: &str, error: &rusqlite::Error) -> StoreError {
    match error.sqlite_error_code() {
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => {
            StoreError::Taken(place.to_owned())
        }
        _ => StoreError::Failed(format!("{place}: {error}")),
    }
}

impl Store for FileStore {
    fn place(&self) -> &str {
        &self.place
    }

    fn get(&mut self, key: &str) -> Result<Option<Vec<u8>>, StoreError> {
        self.connection
            .prepare_cached("SELECT value FROM world WHERE key = ?1")
            .and_then(|mut found| found.query_row([key], |row| row.get(0)).optional())
            .map_err(|error| failed(&self.place, &error))
    }

    fn scan(&mut self, prefix: &str, visit: &mut Visit) -> Result<(), StoreError> {
        let mut read = || -> rusqlite::Result<()> {
            let mut found = self.connection.prepare_cached(
                "SELECT key, value FROM world WHERE key >= ?1 AND key < ?2 ORDER BY key",
            )?;
            let mut rows = found.query([prefix, &after(prefix)])?;
            while let Some(row) = rows.next()? {
                visit(row.get_ref(0)?.as_str()?, row.get(1)?);
            }
            Ok(())
        };
        read().map_err(|error| failed(&self.place, &error))
    }

    fn commit(&mut self, batch: &Batch) -> Result<(), StoreError> {
        let mut write = || -> rusqlite::Result<()> {
            // Rolled back when it is dropped before its end.
            let all = self.connection.transaction()?;
            {
                let mut put = all.prepare_cached(
                    "INSERT INTO world (key, value) VALUES (?1, ?2)
                     ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                )?;
                let mut remove = all.prepare_cached("DELETE FROM world WHERE key = ?1")?;
                for prefix in &batch.clear {
                    all.prepare_cached("DELETE FROM world WHERE key >= ?1 AND key < ?2")?
                        .execute([prefix, &after(prefix)])?;
                }
                for (key, value) in &batch.values {
                    match value {
                        Some(value) => put.execute(params![key, value])?,
                        None => remove.execute([key])?,
                    };
                }
            }
            all.commit()
        };
        write().map_err(|error| failed(&self.place, &error))
    }
}
