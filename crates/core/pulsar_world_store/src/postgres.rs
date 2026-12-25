//! Worlds in a Postgres database, many in one when they have names:
//! `postgres://user@host/database#name`.
//!
//! **One writer.** A server holds the world with an advisory lock, which the
//! database frees when the connection ends. That is not enough: a server cut
//! off from the database does not know that its lock is gone. Each server that
//! opens a world therefore gets the next number of it (its epoch), and every
//! batch checks, in its own transaction, that the number is still its own.
//!
//! **A lost connection** may have carried the commit or not. A batch says what
//! each key is, not how it changes, so writing it again is right either way.

use std::future::Future;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use editor_task_queue::pools;
use futures_util::TryStreamExt as _;
use sqlx::postgres::{PgConnectOptions, PgConnection};
use sqlx::{ConnectOptions as _, Connection as _, Row as _};
use tokio::runtime::{Handle, Runtime};

use crate::{after, Batch, Store, StoreError, Visit, FORMAT_VERSION};

/// Longest the database may take for one thing before the connection counts as
/// lost.
const PATIENCE: Duration = Duration::from_secs(30);

/// How long the database may take to notice that the server before this one is
/// gone; it asks a silent connection after 10 s, then 3 times 5 s apart.
const TAKEOVER: Duration = Duration::from_secs(40);

/// Most bytes of values in one statement.
const STATEMENT: usize = 8 << 20;

const SESSION: &str = "
    SET synchronous_commit = on;
    SET statement_timeout = '25s';
    SET tcp_keepalives_idle = 10;
    SET tcp_keepalives_interval = 5;
    SET tcp_keepalives_count = 3;
    SET client_min_messages = warning;
";

const TABLES: &str = "
    CREATE TABLE IF NOT EXISTS pulsar_worlds (
        world TEXT PRIMARY KEY,
        format BIGINT NOT NULL,
        epoch BIGINT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS pulsar_world_values (
        world TEXT NOT NULL,
        key BYTEA NOT NULL,
        value BYTEA NOT NULL,
        PRIMARY KEY (world, key)
    );
";

/// See the module doc.
pub struct PostgresStore {
    runtime: Handle,
    options: PgConnectOptions,
    connection: Option<PgConnection>,
    world: String,
    /// The number this server writes under; `None` until it has one.
    epoch: Option<i64>,
    place: String,
}

/// Why something did not work.
enum Fault {
    Database(sqlx::Error),
    Slow,
    Taken,
    Newer(i64),
}

impl From<sqlx::Error> for Fault {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

impl PostgresStore {
    /// Open the world at `address`, and make it when there is none.
    pub fn open(address: &str) -> Result<Self, StoreError> {
        let failed = |error: &dyn std::fmt::Display| StoreError::Failed(error.to_string());
        let (address, world) = match address.split_once('#') {
            Some((address, world)) if !world.is_empty() => (address, world),
            Some((address, _)) => (address, "world"),
            None => (address, "world"),
        };
        // The error could repeat the address, and the password in it.
        let options: PgConnectOptions = address
            .parse()
            .map_err(|_| failed(&"the address of the database cannot be read"))?;
        let options = options
            .application_name("pulsar-server")
            .disable_statement_logging();
        let place = format!(
            "postgres://{}:{}/{}#{world}",
            options.get_host(),
            options.get_port(),
            options.get_database().unwrap_or_default(),
        );
        let runtime = runtime().map_err(|error| failed(&error))?;
        let mut store = Self {
            runtime,
            options,
            connection: None,
            world: world.to_owned(),
            epoch: None,
            place,
        };
        store.with_connection(async |_, _, _| Ok(()))?;
        Ok(store)
    }

    /// Run `work` on the connection, a new one when the last was lost, as the
    /// one server of the world. After a fault the connection is not used again.
    fn with_connection<R>(
        &mut self,
        work: impl AsyncFnOnce(&mut PgConnection, &str, i64) -> Result<R, Fault>,
    ) -> Result<R, StoreError> {
        let done = match self.connection.take() {
            Some(connection) => Ok(connection),
            None => self.connect(),
        };
        let done = done.and_then(|mut connection| {
            let epoch = self.epoch.unwrap_or_default();
            let working = work(&mut connection, &self.world, epoch);
            let result = within(&self.runtime, PATIENCE, working)?;
            self.connection = Some(connection);
            Ok(result)
        });
        done.map_err(|fault| match fault {
            Fault::Database(error) => StoreError::Failed(format!("{}: {error}", self.place)),
            Fault::Slow => StoreError::Failed(format!("{}: no answer", self.place)),
            Fault::Taken => StoreError::Taken(self.place.clone()),
            Fault::Newer(format) => StoreError::Newer {
                place: self.place.clone(),
                format,
            },
        })
    }

    fn connect(&mut self) -> Result<PgConnection, Fault> {
        let mut connection = within(&self.runtime, PATIENCE, async {
            let mut connection = self.options.connect().await?;
            sqlx::raw_sql(SESSION).execute(&mut connection).await?;
            Ok(connection)
        })?;
        let (world, epoch) = (self.world.as_str(), self.epoch);
        let taken = hold(&mut connection, world, epoch);
        self.epoch = Some(within(&self.runtime, TAKEOVER + PATIENCE, taken)?);
        Ok(connection)
    }
}

/// The runtime the stores block on: the engine's, where the process has one,
/// else one of one worker built the same way, so its thread is registered.
fn runtime() -> std::io::Result<Handle> {
    // Held while building: a second runtime built at the same time and then
    // dropped could be the one `tokio_handle` kept.
    static OWN: Mutex<Option<Runtime>> = Mutex::new(None);
    let mut own = OWN.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(handle) = pools::tokio_handle() {
        return Ok(handle);
    }
    let built = pools::build_tokio_runtime(1, None)?;
    Ok(own.insert(built).handle().clone())
}

fn within<R>(
    runtime: &Handle,
    patience: Duration,
    work: impl Future<Output = Result<R, Fault>>,
) -> Result<R, Fault> {
    runtime
        .block_on(async { tokio::time::timeout(patience, work).await })
        .unwrap_or(Err(Fault::Slow))
}

/// Take the world for this connection. `epoch`: the number this server has
/// already, which must still be the last one given.
async fn hold(
    connection: &mut PgConnection,
    world: &str,
    epoch: Option<i64>,
) -> Result<i64, Fault> {
    if epoch.is_some() && last_epoch(connection, world).await? != epoch {
        return Err(Fault::Taken);
    }
    let give_up = tokio::time::Instant::now() + TAKEOVER;
    let query = "SELECT pg_try_advisory_lock(hashtextextended('pulsar/' || $1, 0))";
    while !sqlx::query_scalar::<_, bool>(query)
        .bind(world)
        .fetch_one(&mut *connection)
        .await?
    {
        if tokio::time::Instant::now() >= give_up {
            // With a number, it may be this server's own lost connection.
            return Err(epoch.map_or(Fault::Taken, |_| Fault::Slow));
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    if let Some(epoch) = epoch {
        return Ok(epoch);
    }
    // Two servers of two worlds may both make the tables.
    let mut all = connection.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('pulsar tables', 0))")
        .execute(&mut *all)
        .await?;
    sqlx::raw_sql(TABLES).execute(&mut *all).await?;
    let (epoch, format): (i64, i64) = sqlx::query_as(
        "INSERT INTO pulsar_worlds (world, format, epoch) VALUES ($1, $2, 1)
         ON CONFLICT (world) DO UPDATE SET epoch = pulsar_worlds.epoch + 1
         RETURNING epoch, format",
    )
    .bind(world)
    .bind(FORMAT_VERSION)
    .fetch_one(&mut *all)
    .await?;
    if format > FORMAT_VERSION {
        return Err(Fault::Newer(format));
    }
    all.commit().await?;
    Ok(epoch)
}

/// The last number given for `world`. In a transaction, no other is given
/// until its end.
async fn last_epoch(connection: &mut PgConnection, world: &str) -> Result<Option<i64>, Fault> {
    let query = "SELECT epoch FROM pulsar_worlds WHERE world = $1 FOR UPDATE";
    Ok(sqlx::query_scalar(query)
        .bind(world)
        .fetch_optional(connection)
        .await?)
}

async fn write(
    connection: &mut PgConnection,
    world: &str,
    epoch: i64,
    batch: &Batch,
) -> Result<(), Fault> {
    // Rolled back when it is dropped before its end.
    let mut all = connection.begin().await?;
    // The row stays locked until the end: no other server takes the world
    // while this batch is written.
    if last_epoch(&mut all, world).await? != Some(epoch) {
        return Err(Fault::Taken);
    }
    for prefix in &batch.clear {
        sqlx::query("DELETE FROM pulsar_world_values WHERE world = $1 AND key >= $2 AND key < $3")
            .bind(world)
            .bind(prefix.as_bytes())
            .bind(after(prefix).as_bytes())
            .execute(&mut *all)
            .await?;
    }
    let (mut keys, mut values, mut bytes) = (Vec::new(), Vec::new(), 0);
    let mut removed = Vec::new();
    for (key, value) in &batch.values {
        let Some(value) = value else {
            removed.push(key.as_bytes());
            continue;
        };
        if bytes > 0 && bytes + value.len() > STATEMENT {
            put(&mut all, world, &keys, &values).await?;
            keys.clear();
            values.clear();
            bytes = 0;
        }
        bytes += value.len();
        keys.push(key.as_bytes());
        values.push(value.as_slice());
    }
    if !keys.is_empty() {
        put(&mut all, world, &keys, &values).await?;
    }
    if !removed.is_empty() {
        sqlx::query("DELETE FROM pulsar_world_values WHERE world = $1 AND key = ANY($2)")
            .bind(world)
            .bind(&removed)
            .execute(&mut *all)
            .await?;
    }
    all.commit().await?;
    Ok(())
}

async fn put(
    connection: &mut PgConnection,
    world: &str,
    keys: &[&[u8]],
    values: &[&[u8]],
) -> Result<(), Fault> {
    sqlx::query(
        "INSERT INTO pulsar_world_values (world, key, value)
         SELECT $1, * FROM UNNEST($2::BYTEA[], $3::BYTEA[])
         ON CONFLICT (world, key) DO UPDATE SET value = excluded.value",
    )
    .bind(world)
    .bind(keys)
    .bind(values)
    .execute(connection)
    .await?;
    Ok(())
}

impl Store for PostgresStore {
    fn place(&self) -> &str {
        &self.place
    }

    fn get(&mut self, key: &str) -> Result<Option<Vec<u8>>, StoreError> {
        self.with_connection(async |connection, world, _| {
            let query = "SELECT value FROM pulsar_world_values WHERE world = $1 AND key = $2";
            Ok(sqlx::query_scalar(query)
                .bind(world)
                .bind(key.as_bytes())
                .fetch_optional(connection)
                .await?)
        })
    }

    fn scan(&mut self, prefix: &str, visit: &mut Visit) -> Result<(), StoreError> {
        let to = after(prefix);
        let found = self.with_connection(async |connection, world, _| {
            let mut rows = sqlx::query(
                "SELECT key, value FROM pulsar_world_values
                 WHERE world = $1 AND key >= $2 AND key < $3 ORDER BY key",
            )
            .bind(world)
            .bind(prefix.as_bytes())
            .bind(to.as_bytes())
            .fetch(connection);
            let mut found: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
            while let Some(row) = rows.try_next().await? {
                found.push((row.try_get(0)?, row.try_get(1)?));
            }
            Ok(found)
        })?;
        for (key, value) in found {
            match String::from_utf8(key) {
                Ok(key) => visit(&key, value),
                Err(_) => tracing::warn!("A key that is no text was left out"),
            }
        }
        Ok(())
    }

    fn commit(&mut self, batch: &Batch) -> Result<(), StoreError> {
        self.with_connection(async |connection, world, epoch| {
            write(connection, world, epoch, batch).await
        })
    }
}
