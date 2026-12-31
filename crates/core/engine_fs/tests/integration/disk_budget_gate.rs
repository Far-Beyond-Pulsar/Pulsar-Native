//! The disk gate: engine, editor and plugin code cannot start growing a new
//! file or folder without saying what bounds it. See `docs/public/docs/engine-dev/foundations/disk-usage.md`.
//!
//! It reads the source, so it checks what is written out as text: a folder
//! name held in a constant and joined elsewhere is not seen. It catches the
//! ordinary way of adding one, and review covers the rest.

// Reads the source tree itself, outside any project, like the other gates.
#![allow(clippy::disallowed_methods)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use engine_fs::disk_budget::{Location, PROJECT_LOCATIONS, USER_LOCATIONS};

const ROOTS: &[&str] = &[
    "crates/core",
    "crates/editor",
    "crates/subsystems",
    "plugins/vendor",
];

const APPEND_ALLOW_LIST: &str = "architecture/unbounded-appends-allowed.txt";

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .expect("workspace root")
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            if !matches!(
                name.as_str(),
                "target" | "tests" | "examples" | "benches" | ".git" | "node_modules"
            ) {
                walk(&path, out);
            }
        } else if name.ends_with(".rs")
            && name != "build.rs"
            && name != "tests.rs"
            && !name.ends_with("_tests.rs")
        {
            out.push(path);
        }
    }
}

/// What follows the attribute on `line`, when it compiles its item only in a
/// test build: `#[cfg(test)]` or `#[cfg(all(test, ...))]`.
fn test_only(line: &str) -> Option<&str> {
    line.strip_prefix("#[cfg(test)]").or_else(|| {
        let condition = line.strip_prefix("#[cfg(all(test,")?;
        condition.split_once(")]").map(|(_, rest)| rest)
    })
}

/// `text` without comment lines and without test-only items: each such
/// attribute and what it gates, to the end of the line that ends it with `;`
/// or to the brace closing the block it opens.
fn shipped_code(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut skipping = false;
    let mut depth = 0i32;
    let mut opened = false;
    for line in text.lines() {
        let mut line = line.trim_start();
        if line.starts_with("//") {
            continue;
        }
        if !skipping {
            let Some(rest) = test_only(line) else {
                kept.push_str(line);
                kept.push('\n');
                continue;
            };
            skipping = true;
            depth = 0;
            opened = false;
            line = rest;
        }
        for ch in line.chars() {
            match ch {
                '{' => {
                    depth += 1;
                    opened = true;
                }
                '}' => depth -= 1,
                _ => {}
            }
        }
        if (opened && depth <= 0) || (!opened && line.trim_end().ends_with(';')) {
            skipping = false;
        }
    }
    kept
}

/// The leading file-name characters of `text`.
fn name_at(text: &str) -> &str {
    let end = text
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')))
        .unwrap_or(text.len());
    // A sentence's full stop is not part of the name.
    text[..end].trim_end_matches('.')
}

/// What follows each `marker` in `code`.
fn after<'a>(code: &'a str, marker: &'a str) -> impl Iterator<Item = &'a str> {
    code.match_indices(marker)
        .map(move |(at, _)| &code[at + marker.len()..])
}

/// The names `code` puts directly below a project's `.pulsar/`.
fn project_folders(code: &str) -> BTreeSet<String> {
    let in_text = after(code, ".pulsar/").map(name_at);
    let joined = after(code, "join(\".pulsar\")")
        .filter_map(|rest| rest.trim_start().strip_prefix(".join(\""))
        .map(name_at);
    in_text
        .chain(joined)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The names `code` puts directly below the per-user app data folder.
fn user_folders(code: &str) -> BTreeSet<String> {
    ["appdata_dir().join(\"", "appdata_dir.join(\""]
        .into_iter()
        .flat_map(|marker| after(code, marker))
        .map(name_at)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

pub(super) fn sources() -> Vec<(String, String)> {
    let root = workspace_root();
    let mut files = Vec::new();
    for dir in ROOTS {
        walk(&root.join(dir), &mut files);
    }
    assert!(files.len() > 100, "the source tree was not found");
    files
        .into_iter()
        .filter_map(|file| {
            let text = std::fs::read_to_string(&file).ok()?;
            let relative = file.strip_prefix(&root).unwrap();
            Some((
                relative.to_string_lossy().replace('\\', "/"),
                shipped_code(&text),
            ))
        })
        .collect()
}

fn undeclared(
    sources: &[(String, String)],
    names: fn(&str) -> BTreeSet<String>,
    declared: &[Location],
) -> Vec<String> {
    let mut found = Vec::new();
    for (file, code) in sources {
        for name in names(code) {
            if !declared.iter().any(|location| location.path == name) {
                found.push(format!("{name}  (in {file})"));
            }
        }
    }
    found
}

#[test]
fn every_generated_folder_declares_what_bounds_it() {
    let sources = sources();
    let project = undeclared(&sources, project_folders, PROJECT_LOCATIONS);
    let user = undeclared(&sources, user_folders, USER_LOCATIONS);
    assert!(
        project.is_empty() && user.is_empty(),
        "declare each in crates/core/engine_fs/src/disk_budget/locations.rs with what bounds it \
         (docs/public/docs/engine-dev/foundations/disk-usage.md).\nBelow .pulsar/: {project:#?}\nBelow the app data: {user:#?}"
    );
}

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

/// The `path | reason` lines of an allow list.
pub(super) fn allow_list(file: &str) -> BTreeMap<String, String> {
    std::fs::read_to_string(workspace_root().join(file))
        .expect(file)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            let (path, reason) = line
                .split_once('|')
                .unwrap_or_else(|| panic!("`path | reason` expected: {line}"));
            (path.trim().to_owned(), reason.trim().to_owned())
        })
        .collect()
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

#[test]
fn folder_names_are_read_from_paths_and_joins_but_not_comments_or_tests() {
    let code = shipped_code(
        r#"
        // .pulsar/commented
        const A: &str = ".pulsar/declared/inner";
        let b = root.join(".pulsar")
            .join("joined");
        let c = appdata_dir().join("user-folder");
        #[cfg(test)]
        mod tests {
            const T: &str = ".pulsar/only-in-tests";
        }
        #[cfg(all(test, feature = "gpu"))]
        mod gpu_tests {
            const T: &str = ".pulsar/only-in-gpu-tests";
        }
        const D: &str = "kept in .pulsar/after.";
        "#,
    );
    let names: Vec<String> = project_folders(&code).into_iter().collect();
    assert_eq!(names, ["after", "declared", "joined"]);
    assert_eq!(
        user_folders(&code).into_iter().collect::<Vec<_>>(),
        ["user-folder"]
    );
}
