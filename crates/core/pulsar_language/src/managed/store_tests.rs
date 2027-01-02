use std::cell::Cell;

use pulsar_download::sha256_hex;

use super::*;
use crate::managed::testing::source;

const NOW: i64 = 1_798_761_600;
const DAY: i64 = 24 * 60 * 60;

/// An offer of `version`, and the bytes its address serves: a plain program.
fn release(version: &str) -> (Offer, Vec<u8>) {
    let bytes = format!("program {version}").into_bytes();
    let offer = Offer {
        version: version.into(),
        tag: format!("v{version}"),
        asset: "demo".into(),
        url: format!("https://github.com/owner/repo/releases/download/v{version}/demo"),
        size: bytes.len() as u64,
        sha256: sha256_hex(&bytes),
        published: "2026-12-01".into(),
    };
    (offer, bytes)
}

fn install_with(
    store: &Store,
    offer: &Offer,
    bytes: &[u8],
    starts: bool,
    now: i64,
) -> Result<Installed, String> {
    let fetch = |_: &str, received: &mut dyn FnMut(u64)| {
        received(bytes.len() as u64);
        Ok(bytes.to_vec())
    };
    let probe = |_: &Path, _: &BTreeMap<String, String>| {
        starts.then_some(()).ok_or_else(|| "it crashed".to_string())
    };
    let tools = Tools {
        fetch: &fetch,
        probe: &probe,
    };
    store.install(&source("demo"), offer, None, now, &tools, &mut |_, _| {})
}

fn install(store: &Store, version: &str, now: i64) -> Result<Installed, String> {
    let (offer, bytes) = release(version);
    install_with(store, &offer, &bytes, true, now)
}

fn store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path().join("tools"));
    (dir, store)
}

fn versions(store: &Store) -> Vec<String> {
    let mut versions = version_folders(&store.folder(&source("demo")));
    versions.sort();
    versions
}

#[test]
fn an_approved_release_is_installed_and_switched_to() {
    let (_dir, store) = store();
    let first = install(&store, "1.0.0", NOW).unwrap();
    assert_eq!(std::fs::read(&first.program).unwrap(), b"program 1.0.0");
    assert_eq!(store.installed(&source("demo")), Some(first));
    let second = install(&store, "1.1.0", NOW).unwrap();
    let state = store.state(&source("demo"));
    assert_eq!(state.current.as_deref(), Some("1.1.0"));
    assert_eq!(state.previous.as_deref(), Some("1.0.0"));
    assert_eq!(store.installed(&source("demo")), Some(second));
}

#[test]
fn a_failure_keeps_the_current_version_and_leaves_nothing() {
    let (_dir, store) = store();
    let current = install(&store, "1.0.0", NOW).unwrap();
    let (offer, bytes) = release("1.1.0");

    let wrong = install_with(&store, &offer, b"something else", true, NOW).unwrap_err();
    assert!(wrong.contains("bytes"), "{wrong}");
    let mut same_size = bytes.clone();
    same_size[0] ^= 1;
    let wrong = install_with(&store, &offer, &same_size, true, NOW).unwrap_err();
    assert!(wrong.contains("SHA-256"), "{wrong}");
    let crashed = install_with(&store, &offer, &bytes, false, NOW).unwrap_err();
    assert!(crashed.contains("it crashed"), "{crashed}");
    let mut elsewhere = offer.clone();
    elsewhere.url = "https://example.com/demo".into();
    assert!(install_with(&store, &elsewhere, &bytes, true, NOW).is_err());

    assert_eq!(store.installed(&source("demo")), Some(current));
    assert_eq!(versions(&store), ["1.0.0"]);
    let left: Vec<_> = std::fs::read_dir(store.folder(&source("demo")))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(PARTIAL))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn a_file_that_changed_since_it_was_seen_is_refused() {
    let (_dir, store) = store();
    install(&store, "1.0.0", NOW).unwrap();
    assert_eq!(store.remove_all(&source("demo")), Ok(0));
    let (mut offer, _) = release("1.0.0");
    let changed = b"another program".to_vec();
    offer.size = changed.len() as u64;
    offer.sha256 = sha256_hex(&changed);
    let error = install_with(&store, &offer, &changed, true, NOW).unwrap_err();
    assert!(error.contains("has changed"), "{error}");
    assert!(versions(&store).is_empty());
}

#[test]
fn one_install_runs_at_a_time() {
    let (_dir, store) = store();
    let held = store.lock(&source("demo")).unwrap().unwrap();
    let error = install(&store, "1.0.0", NOW).unwrap_err();
    assert!(error.contains("another install"), "{error}");
    drop(held);
    install(&store, "1.0.0", NOW).unwrap();
}

#[test]
fn a_name_belongs_to_one_repository() {
    let (_dir, store) = store();
    install(&store, "1.0.0", NOW).unwrap();
    let mut other = source("demo");
    other.download.github = "someone/else".into();
    assert_eq!(store.installed(&other), None);
    let (mut offer, bytes) = release("2.0.0");
    offer.url = "https://github.com/someone/else/releases/download/v2.0.0/demo".into();
    let fetch = |_: &str, _: &mut dyn FnMut(u64)| Ok(bytes.clone());
    let probe = |_: &Path, _: &BTreeMap<String, String>| Ok(());
    let tools = Tools {
        fetch: &fetch,
        probe: &probe,
    };
    let error = store
        .install(&other, &offer, None, NOW, &tools, &mut |_, _| {})
        .unwrap_err();
    assert!(error.contains("owner/repo"), "{error}");
}

#[test]
fn a_check_binds_nothing_and_folders_it_does_not_list_stay() {
    let (_dir, store) = store();
    let mut other = source("demo");
    other.download.github = "someone/else".into();
    store
        .record_check(&other, &Err(NoOffer::NoneForPlatform), NOW)
        .unwrap();
    install(&store, "1.0.0", NOW).unwrap();
    let theirs = store.folder(&source("demo")).join("9.9.9");
    std::fs::create_dir_all(&theirs).unwrap();
    assert!(!store.has_versions(&other));
    assert_eq!(store.remove_all(&other), Ok(0));
    assert_eq!(versions(&store), ["1.0.0", "9.9.9"]);
    assert_eq!(store.remove_all(&source("demo")), Ok(0));
    assert_eq!(versions(&store), ["9.9.9"]);
}

#[test]
fn an_installed_version_is_switched_to_without_a_download() {
    let (_dir, store) = store();
    install(&store, "1.0.0", NOW).unwrap();
    install(&store, "1.1.0", NOW).unwrap();
    let (offer, _) = release("1.0.0");
    let fetched = Cell::new(false);
    let fetch = |_: &str, _: &mut dyn FnMut(u64)| {
        fetched.set(true);
        Err(FetchError::Status(500))
    };
    let probe = |_: &Path, _: &BTreeMap<String, String>| Ok(());
    let tools = Tools {
        fetch: &fetch,
        probe: &probe,
    };
    store
        .install(&source("demo"), &offer, None, NOW, &tools, &mut |_, _| {})
        .unwrap();
    assert!(!fetched.get());
    assert_eq!(
        store.state(&source("demo")).current.as_deref(),
        Some("1.0.0")
    );
}

#[test]
fn a_version_unused_for_thirty_days_is_removed() {
    let (_dir, store) = store();
    let first = install(&store, "1.0.0", NOW).unwrap();
    install(&store, "1.1.0", NOW).unwrap();
    // Not current or previous any more: it gets a note and 30 days.
    install(&store, "1.2.0", NOW).unwrap();
    assert_eq!(versions(&store), ["1.0.0", "1.1.0", "1.2.0"]);
    store.note_started(&first.program, NOW + 20 * DAY);
    install(&store, "1.3.0", NOW + 40 * DAY).unwrap();
    assert_eq!(
        versions(&store),
        ["1.0.0", "1.1.0", "1.2.0", "1.3.0"],
        "started from 20 days ago, so kept; 1.1.0 only now got its note"
    );
    install(&store, "1.4.0", NOW + 60 * DAY).unwrap();
    assert!(!versions(&store).contains(&"1.0.0".to_string()));
}

#[test]
fn unfinished_installs_are_removed_and_other_folders_are_not_touched() {
    let (_dir, store) = store();
    install(&store, "1.0.0", NOW).unwrap();
    let ours = store.folder(&source("demo")).join("2.0.0.partial");
    let theirs = store.root.join("typescript").join("x.partial");
    std::fs::create_dir_all(&ours).unwrap();
    std::fs::create_dir_all(&theirs).unwrap();
    store.clean_partials();
    assert!(!ours.exists());
    assert!(theirs.exists());
}

#[test]
fn a_damaged_state_counts_as_nothing_installed() {
    let (_dir, store) = store();
    install(&store, "1.0.0", NOW).unwrap();
    std::fs::write(store.folder(&source("demo")).join(STATE), b"{").unwrap();
    assert_eq!(store.installed(&source("demo")), None);
    install(&store, "1.0.0", NOW).unwrap();
    assert!(store.installed(&source("demo")).is_some());
}

#[test]
fn a_check_is_daily_and_a_failed_one_is_soon_again() {
    let (_dir, store) = store();
    let source = source("demo");
    assert!(store.state(&source).check_due(NOW));
    let (offer, _) = release("1.0.0");
    store
        .record_check(&source, &Ok(offer.clone()), NOW)
        .unwrap();
    let state = store.state(&source);
    assert!(!state.check_due(NOW + DAY - 1));
    assert!(state.check_due(NOW + DAY));
    store
        .record_check(&source, &Err(NoOffer::Fetch("offline".into())), NOW + DAY)
        .unwrap();
    let state = store.state(&source);
    assert_eq!(state.offer, Some(offer), "what was known stays");
    assert_eq!(state.reason.as_deref(), Some("offline"));
    assert!(state.check_due(NOW + DAY + 60 * 60));
}

#[test]
fn a_program_that_cannot_start_says_why() {
    let error = runs_version(Path::new("/no/such/program"), &BTreeMap::new()).unwrap_err();
    assert!(error.contains("does not start"), "{error}");
    runs_version(Path::new("cargo"), &BTreeMap::new()).expect("cargo is on PATH");
}
