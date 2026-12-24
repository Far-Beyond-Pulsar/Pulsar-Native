//! What every store promises. Postgres is tested when `PULSAR_TEST_POSTGRES`
//! is the address of a database that may be written to.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};

use pulsar_world_store::{open, Batch, Store, StoreError};

fn batch(of: &[(&str, Option<&str>)]) -> Batch {
    let values = of.iter();
    let values = values.map(|(key, value)| ((*key).to_owned(), value.map(|v| v.as_bytes().into())));
    Batch {
        values: values.collect(),
        ..Batch::default()
    }
}

fn read(store: &mut dyn Store, prefix: &str) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    store
        .scan(prefix, &mut |key, value| {
            found.insert(key.to_owned(), String::from_utf8(value).unwrap());
        })
        .unwrap();
    found
}

/// The places to test, each empty.
fn places(dir: &tempfile::TempDir) -> Vec<String> {
    static WORLDS: AtomicU32 = AtomicU32::new(0);
    let mut places = vec![dir.path().join("world.db").display().to_string()];
    if let Ok(database) = std::env::var("PULSAR_TEST_POSTGRES") {
        let number = WORLDS.fetch_add(1, Ordering::Relaxed);
        places.push(format!("{database}#test-{}-{number}", std::process::id()));
    }
    places
}

#[test]
fn what_is_committed_is_there_after_opening_again() {
    let dir = tempfile::tempdir().unwrap();
    for place in places(&dir) {
        let mut store = open(&place).unwrap();
        assert_eq!(store.get("level/1/object/a").unwrap(), None);
        store
            .commit(&batch(&[
                ("level/1/object/a", Some("one")),
                ("level/1/object/é", Some("two")),
                ("level/10/object/a", Some("ten")),
                ("level/1", Some("outside")),
            ]))
            .unwrap();
        store
            .commit(&batch(&[
                ("level/1/object/a", Some("three")),
                ("level/1/object/é", None),
                ("level/1/object/b", Some("")),
                ("level/1/object/never", None),
            ]))
            .unwrap();
        drop(store);

        let mut store = open(&place).unwrap();
        let found = read(store.as_mut(), "level/1/");
        let expected = [("level/1/object/a", "three"), ("level/1/object/b", "")];
        let expected = expected.map(|(key, value)| (key.to_owned(), value.to_owned()));
        assert_eq!(found, BTreeMap::from(expected), "{place}");
        assert_eq!(
            store.get("level/10/object/a").unwrap().as_deref(),
            Some(&b"ten"[..])
        );

        // What is cleared goes before the new values are written.
        let mut again = batch(&[("level/1/object/c", Some("new"))]);
        again.clear.push("level/1/".into());
        store.commit(&again).unwrap();
        assert_eq!(read(store.as_mut(), "level/1/").len(), 1);
        assert!(store.get("level/10/object/a").unwrap().is_some());
        assert!(store.get("level/1").unwrap().is_some());
    }
}

#[test]
fn a_large_batch_is_written_whole() {
    let dir = tempfile::tempdir().unwrap();
    for place in places(&dir) {
        let mut store = open(&place).unwrap();
        let value = "x".repeat(100_000);
        let large = (0..300)
            .map(|n| {
                (
                    format!("object/{n}"),
                    Some(format!("{n} {value}").into_bytes()),
                )
            })
            .collect();
        let large = Batch {
            values: large,
            ..Batch::default()
        };
        store.commit(&large).unwrap();
        let found = read(store.as_mut(), "object/");
        assert_eq!(found.len(), 300);
        assert!(found["object/299"].starts_with("299 x"));
    }
}

#[test]
fn a_world_has_one_writer() {
    let dir = tempfile::tempdir().unwrap();
    // The other store waits a while before it gives up.
    let place = &places(&dir)[0];
    let mut first = open(place).unwrap();
    assert!(matches!(open(place), Err(StoreError::Taken(_))));
    first.commit(&batch(&[("a", Some("1"))])).unwrap();
    drop(first);
    assert!(open(place).unwrap().get("a").unwrap().is_some());
}

#[test]
fn a_newer_format_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("world.db");
    let file = rusqlite::Connection::open(&path).unwrap();
    file.pragma_update(None, "user_version", 99).unwrap();
    drop(file);
    let refused = open(&path.display().to_string());
    assert!(matches!(refused, Err(StoreError::Newer { format: 99, .. })));
}

#[cfg(feature = "postgres")]
mod postgres {
    use super::*;
    use pulsar_world_store::postgres::PostgresStore;
    use sqlx::Connection as _;

    fn tell(database: &str, sql: &'static str, world: &str) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let mut connection = sqlx::PgConnection::connect(database).await.unwrap();
                sqlx::query(sql)
                    .bind(world)
                    .execute(&mut connection)
                    .await
                    .unwrap();
            });
    }

    const CUT: &str = "SELECT pg_terminate_backend(pid) FROM pg_stat_activity
        WHERE application_name = 'pulsar-server' AND pid IN (
            SELECT pid FROM pg_locks WHERE locktype = 'advisory' AND objid::BIGINT =
                hashtextextended('pulsar/' || $1, 0) & 4294967295)";

    #[test]
    fn a_lost_connection_is_made_again_and_a_world_taken_over_is_not_written() {
        let Ok(database) = std::env::var("PULSAR_TEST_POSTGRES") else {
            return;
        };
        let world = format!("test-cut-{}", std::process::id());
        let place = format!("{database}#{world}");
        let mut store = PostgresStore::open(&place).unwrap();
        store.commit(&batch(&[("a", Some("1"))])).unwrap();

        tell(&database, CUT, &world);
        assert!(matches!(
            store.commit(&batch(&[("a", Some("2"))])),
            Err(StoreError::Failed(_))
        ));
        assert_eq!(store.get("a").unwrap().as_deref(), Some(&b"1"[..]));
        store.commit(&batch(&[("a", Some("2"))])).unwrap();

        // Cut off, and another server takes the world.
        tell(&database, CUT, &world);
        let mut other = PostgresStore::open(&place).unwrap();
        assert!(store.commit(&batch(&[("a", Some("3"))])).is_err());
        assert!(matches!(
            store.commit(&batch(&[("a", Some("3"))])),
            Err(StoreError::Taken(_))
        ));
        assert_eq!(other.get("a").unwrap().as_deref(), Some(&b"2"[..]));
    }
}
