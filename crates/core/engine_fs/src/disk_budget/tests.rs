use super::*;
use std::fs::File;
use std::io::Write;

fn file(path: &Path, bytes: usize, age: Duration) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, vec![0; bytes]).unwrap();
    File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(SystemTime::now() - age)
        .unwrap();
}

fn names(dir: &Path) -> Vec<String> {
    let mut found: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    found.sort();
    found
}

const fn hours(hours: u64) -> Duration {
    Duration::from_secs(hours * 3600)
}

fn budget(max_bytes: u64, max_entries: usize) -> Budget {
    Budget {
        max_bytes,
        max_entries,
        keep_newest: 0,
        min_idle: Duration::ZERO,
    }
}

#[test]
fn the_oldest_go_first_when_over_the_size_or_the_count() {
    let temp = tempfile::tempdir().unwrap();
    for (name, age) in [("a", 4), ("b", 3), ("c", 2), ("d", 1)] {
        file(&temp.path().join(name), 10, hours(age));
    }
    let trimmed = enforce(temp.path(), &budget(25, 100));
    assert_eq!(names(temp.path()), ["c", "d"]);
    assert_eq!(
        trimmed,
        Trimmed {
            removed_entries: 2,
            removed_bytes: 20,
            kept_bytes: 20
        }
    );
    enforce(temp.path(), &budget(u64::MAX, 1));
    assert_eq!(names(temp.path()), ["d"]);
}

#[test]
fn the_newest_and_the_recently_written_are_never_removed() {
    let temp = tempfile::tempdir().unwrap();
    file(&temp.path().join("old"), 10, hours(5));
    file(&temp.path().join("recent"), 10, Duration::ZERO);
    file(&temp.path().join("newest-but-one"), 10, hours(1));
    let rules = Budget {
        keep_newest: 2,
        min_idle: hours(2),
        ..budget(0, 0)
    };
    enforce(temp.path(), &rules);
    assert_eq!(names(temp.path()), ["newest-but-one", "recent"]);
}

#[test]
fn stale_temporaries_are_removed_and_fresh_or_other_files_kept() {
    let temp = tempfile::tempdir().unwrap();
    file(&temp.path().join("derived/.abandoned.tmp"), 8, hours(3));
    file(&temp.path().join("derived/.writing.tmp"), 8, Duration::ZERO);
    file(&temp.path().join("derived/kept.pdd"), 8, hours(3));
    let trimmed = remove_stale_temporaries(temp.path(), hours(1));
    assert_eq!((trimmed.removed_entries, trimmed.removed_bytes), (1, 8));
    assert_eq!(
        names(&temp.path().join("derived")),
        [".writing.tmp", "kept.pdd"]
    );
}

#[test]
fn a_flood_of_lines_stays_within_three_segments() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("engine.log");
    let mut log = CappedLog::open(&path, 1_000).unwrap();
    writeln!(log, "the run started").unwrap();
    for line in 0..5_000 {
        log.write_all(format!("line {line:05}\n").as_bytes())
            .unwrap();
    }
    log.flush().unwrap();
    assert_eq!(
        names(temp.path()),
        ["engine.log", "engine.previous.log", "engine.start.log"]
    );
    for name in names(temp.path()) {
        assert!(fs::metadata(temp.path().join(&name)).unwrap().len() <= 1_000);
    }
    let read = |name: &str| fs::read_to_string(temp.path().join(name)).unwrap();
    assert!(read("engine.start.log").starts_with("the run started"));
    assert!(read("engine.log").ends_with("line 04999\n"));
}

#[test]
fn a_session_sweep_keeps_the_newest_logs() {
    let temp = tempfile::tempdir().unwrap();
    for session in 0..40u64 {
        let log = temp.path().join(format!("logs/{session:02}/engine.log"));
        file(&log, 4, hours(100 - session));
    }
    // The folders themselves were made just now: their files say how old
    // each session is.
    sweep_user(temp.path());
    let left = names(&temp.path().join("logs"));
    assert_eq!(left.len(), 30, "{left:?}");
    assert_eq!(left.first().map(String::as_str), Some("10"));
}

/// Below `.pulsar/` alone, and there each folder within its own limit.
#[test]
fn a_project_sweep_trims_what_the_engine_made() {
    let temp = tempfile::tempdir().unwrap();
    let at = |path: &str| temp.path().join(path);
    for number in 0..70u64 {
        for folder in [".pulsar/cache/level_heads", "level_heads"] {
            file(
                &at(&format!("{folder}/{number:02}")),
                4,
                hours(100 - number),
            );
        }
    }
    file(&at(".pulsar/cache/derived/a.tmp"), 4, hours(2));
    file(
        &at(".pulsar/cache/derived/b.tmp"),
        4,
        Duration::from_secs(600),
    );
    file(&at(".pulsar/cache/derived/c"), 4, hours(2));
    file(&at("a.tmp"), 4, hours(2));
    sweep_project(temp.path());
    let left = names(&at(".pulsar/cache/level_heads"));
    assert_eq!(left.len(), 64, "{left:?}");
    assert_eq!(left.first().map(String::as_str), Some("06"));
    assert_eq!(names(&at(".pulsar/cache/derived")), ["b.tmp", "c"]);
    assert_eq!(names(&at("level_heads")).len(), 70);
    assert!(at("a.tmp").exists());
}

#[test]
fn every_rebuildable_location_is_declared_and_none_holds_user_data() {
    for root in [Root::Project, Root::User] {
        for (path, _) in root.rebuildable() {
            let policy = root
                .locations()
                .iter()
                .find(|location| location.path == *path)
                .map(|location| location.policy);
            assert!(
                matches!(policy, Some(Policy::Capped(_) | Policy::LimitedByOwner(_))),
                "{path}"
            );
            // Backups of what the user had.
            assert!(!path.starts_with("trash"), "{path}");
        }
    }
}

#[test]
fn clearing_keeps_the_file_index_and_what_was_just_written() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path();
    file(&base.join("cache/files.db"), 10, hours(48));
    file(&base.join("cache/derived/old"), 10, hours(2));
    file(&base.join("cache/derived/new"), 10, Duration::ZERO);
    let cleared = clear(Root::Project, base, "cache").unwrap();
    assert_eq!(
        cleared,
        Cleared {
            removed_bytes: 10,
            kept_bytes: 20
        }
    );
    assert!(!base.join("cache/derived/old").exists());

    file(&base.join("thumbnails/old"), 10, hours(2));
    file(&base.join("thumbnails/new"), 10, Duration::ZERO);
    clear(Root::Project, base, "thumbnails").unwrap();
    assert_eq!(names(&base.join("thumbnails")), ["new"]);
    // A location never made is empty already.
    let none = clear(Root::Project, base, "tab_previews").unwrap();
    assert_eq!(none, Cleared::default());
}

#[test]
fn user_data_and_backups_are_never_cleared() {
    let temp = tempfile::tempdir().unwrap();
    for path in [
        "saves",
        "trash",
        "trash/sync",
        "recovery",
        "chats",
        "..",
        "",
    ] {
        file(&temp.path().join("saves/slot"), 10, hours(48));
        assert!(clear(Root::Project, temp.path(), path).is_err(), "{path}");
        assert!(temp.path().join("saves/slot").exists());
    }
    assert!(clear(Root::User, temp.path(), "crash-reports").is_err());
}

#[cfg(unix)]
#[test]
fn a_linked_location_is_not_cleared() {
    let temp = tempfile::tempdir().unwrap();
    let outside = temp.path().join("outside");
    file(&outside.join("kept"), 10, hours(48));
    std::os::unix::fs::symlink(&outside, temp.path().join("thumbnails")).unwrap();
    assert!(clear(Root::Project, temp.path(), "thumbnails").is_err());
    assert!(outside.join("kept").exists());
}

#[test]
fn a_chosen_limit_is_kept_and_only_a_rebuildable_cache_takes_one() {
    let temp = tempfile::tempdir().unwrap();
    let declared = budget_of("tab_previews");
    // Changes the process's limits: no other test reads this location's.
    set_limit(temp.path(), Root::Project, "tab_previews", Some(1)).unwrap();
    assert_eq!(budget_of("tab_previews"), MIN_LIMIT);
    load_limits(temp.path());
    assert_eq!(budget_of("tab_previews"), MIN_LIMIT);
    set_limit(temp.path(), Root::Project, "tab_previews", None).unwrap();
    assert_eq!(budget_of("tab_previews"), declared);
    for path in ["saves", "trash/sync", "cache", "crash-reports"] {
        assert!(set_limit(temp.path(), Root::Project, path, Some(MIN_LIMIT)).is_err());
    }
}

fn budget_of(path: &str) -> u64 {
    super::budget(Root::Project, path).unwrap().max_bytes
}

#[test]
fn usage_counts_a_nested_location_once() {
    let temp = tempfile::tempdir().unwrap();
    file(&temp.path().join("trash/sync/run/a"), 10, hours(1));
    file(&temp.path().join("trash/b"), 5, hours(1));
    let found = usage(Root::Project, temp.path());
    assert_eq!(total_bytes(&found), 15);
}
