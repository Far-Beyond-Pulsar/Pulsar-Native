//! The disk gate, part two: nothing in the engine, the editor or a plugin grows
//! a file without bound. The folders they may use are checked by
//! `disk_locations/tests/declared_folders.rs`. See
//! `docs/public/docs/engine-dev/foundations/disk-usage.md`.

// Reads the source tree itself, outside any project, like the other gates.
#![allow(clippy::disallowed_methods)]

use std::collections::BTreeSet;

use super::source_walk::{allow_list, sources};

const APPEND_ALLOW_LIST: &str = "architecture/unbounded-appends-allowed.txt";

#[test]
fn every_write_ahead_log_is_capped() {
    let uncapped: Vec<String> = sources()
        .into_iter()
        .filter(|(_, code)| {
            let flat: String = code.to_ascii_lowercase().split_whitespace().collect();
            let uses_wal =
                flat.contains("\"journal_mode\",\"wal\"") || flat.contains("journal_mode=wal");
            uses_wal && !flat.contains("journal_size_limit")
        })
        .map(|(file, _)| file)
        .collect();
    assert!(
        uncapped.is_empty(),
        "SQLite never shrinks a write-ahead log by itself: set `journal_size_limit` beside \
         `journal_mode` in {uncapped:#?}"
    );
}

#[test]
fn appending_to_a_file_only_shrinks() {
    let allowed = allow_list(APPEND_ALLOW_LIST);
    let found: BTreeSet<String> = sources()
        .into_iter()
        .filter(|(_, code)| code.contains(".append(true)"))
        .map(|(file, _)| file)
        .collect();

    let new: Vec<&String> = found.iter().filter(|f| !allowed.contains_key(*f)).collect();
    let stale: Vec<&String> = allowed.keys().filter(|f| !found.contains(*f)).collect();
    assert!(
        new.is_empty(),
        "these files append to a file with nothing limiting it. Write logs through \
         engine_fs::disk_budget::CappedLog: {new:#?}"
    );
    assert!(
        stale.is_empty(),
        "remove these from {APPEND_ALLOW_LIST} (it only shrinks): {stale:#?}"
    );
}
