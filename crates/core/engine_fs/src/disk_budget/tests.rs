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
fn a_project_sweep_removes_what_a_killed_write_left_in_the_cache() {
    let temp = tempfile::tempdir().unwrap();
    let cache = temp.path().join(".pulsar/cache/derived");
    let saves = temp.path().join(".pulsar/saves");
    file(&cache.join(".abandoned.tmp"), 8, hours(2));
    file(&cache.join(".writing.tmp"), 8, Duration::ZERO);
    file(&saves.join(".slot.tmp"), 8, hours(2));
    sweep_project(temp.path());
    assert_eq!(names(&cache), [".writing.tmp"]);
    assert_eq!(names(&saves), [".slot.tmp"]);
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
